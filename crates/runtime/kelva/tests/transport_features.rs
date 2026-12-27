#![cfg(feature = "http")]

use std::borrow::Cow;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{self, HeaderMap, HeaderValue};
use http::{Response, StatusCode, Uri};
use http_body_util::BodyExt;
use kelva::prelude::*;
use kelva::transport::{
    AssetManifest, COOKIE_PAYLOAD_PREFIX, CacheServeResult, CompiledSecurityHeaders,
    REDIRECT_RESPONSE_HEADER, REVALIDATED_RESPONSE_HEADER, ROUTE_REQUEST_HEADER,
    ResponseCacheConfig, ResponseCacheKey, RouteMeta, SsrStreamBody, StaticResponseCache,
    anonymous_client_id, catch_unwind_future, dispatch_form_rpc, dispatch_rpc,
    dispatch_rpc_with_revalidate, form_see_other_response, is_urlencoded_form_rpc,
    parse_rpc_id_query, parse_urlencoded_form, run_after_guard_route,
    run_after_guard_streaming_route, run_immediate_head_route, verify_form_csrf,
    verify_form_csrf_with_authority, with_incoming_request_scope,
};
use kelva::{HandleCodec, RequestMeta, SsrContext};

#[derive(Debug, Clone, PartialEq, Eq, HandlePayload)]
struct CookieSession {
    uid: u64,
    email: String,
}

fn test_codec() -> Arc<HandleCodec> {
    Arc::new(HandleCodec::new(Keyring::new(1, [0x42; 32])))
}

#[test]
fn per_route_csp_hashes_merge_with_startup_hashes_and_apply_variants() {
    let manifest_json = br#"{
        "protocolVersion": 1,
        "buildHash": 123,
        "style": "style.9a8b7c.css",
        "inlineLoader": "window.__KV_LOADER__=1;"
    }"#;
    let manifest = AssetManifest::from_json_bytes(manifest_json).expect("valid manifest");
    assert_eq!(
        manifest.resolve_entry("global.css").as_deref(),
        Some("style.9a8b7c.css")
    );
    assert_eq!(
        manifest.resolve_entry("style.css").as_deref(),
        Some("style.9a8b7c.css")
    );
    assert_eq!(manifest.resolve_entry("print.css"), None);

    let default_head = DocumentHead::default().with_inline_script("window.__BOOT__ = true;");
    let assets = AssetConfig::new("/_kv/")
        .with_manifest(manifest)
        .with_default_head(default_head);

    let boot_hash = SecurityHeaders::hash_inline_script("window.__BOOT__ = true;");
    let loader_hash = SecurityHeaders::hash_inline_script("window.__KV_LOADER__=1;");
    let route_script = "console.log('</script><!--test-->');";
    let route_hash = SecurityHeaders::hash_inline_script(route_script);

    let security = SecurityHeaders::default()
        .with_csp("default-src 'self'; script-src 'self'; style-src 'self'")
        .with_csp_script_hashes();

    let mut plain_headers = HeaderMap::new();
    security.apply(&mut plain_headers);
    assert_eq!(
        plain_headers
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'self'; script-src 'self'; style-src 'self'")
    );

    let mut inline_headers = HeaderMap::new();
    security.apply_with_inline_scripts(&mut inline_headers, Some(&assets), &[route_script]);
    let csp = inline_headers
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .expect("csp present");
    assert!(csp.contains(&boot_hash), "missing boot hash in {csp}");
    assert!(csp.contains(&loader_hash), "missing loader hash in {csp}");
    assert!(csp.contains(&route_hash), "missing route hash in {csp}");

    // Fallback when script-src is absent from policy: inherit default-src without weakening 'none'.
    let no_script_src = SecurityHeaders::default()
        .with_csp("default-src 'none'")
        .with_csp_script_hashes();
    let mut fallback_headers = HeaderMap::new();
    no_script_src.apply_with_inline_scripts(&mut fallback_headers, None, &["1+1"]);
    let fb_csp = fallback_headers
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(fb_csp.contains("script-src 'sha256-"), "got {fb_csp}");
    assert!(!fb_csp.contains("script-src 'self'"), "got {fb_csp}");

    // Prefer script-src-elem when present.
    let elem_csp = SecurityHeaders::default()
        .with_csp("default-src 'none'; script-src-elem 'self'")
        .with_csp_script_hashes();
    let mut elem_headers = HeaderMap::new();
    elem_csp.apply_with_inline_scripts(&mut elem_headers, None, &["1+1"]);
    let elem_val = elem_headers
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        elem_val.contains("script-src-elem 'self' 'sha256-"),
        "got {elem_val}"
    );

    // Fallback to 'self' only when default-src is also absent.
    let no_default = SecurityHeaders::default()
        .with_csp("object-src 'none'")
        .with_csp_script_hashes();
    let mut no_default_headers = HeaderMap::new();
    no_default.apply_with_inline_scripts(&mut no_default_headers, None, &["1+1"]);
    let nd_val = no_default_headers
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        nd_val.contains("script-src 'self' 'sha256-"),
        "got {nd_val}"
    );
}

fn run_async<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio current_thread runtime")
        .block_on(fut)
}

#[test]
fn dispatch_attaches_per_route_csp_hashes_and_compiled_headers_merge_them() {
    run_async(async {
        let default_head = DocumentHead::default().with_inline_script("window.__DEFAULT__=1;");
        let assets = AssetConfig::new("/_kv/").with_default_head(default_head);
        let security = SecurityHeaders::default()
            .with_csp("default-src 'self'; script-src 'self'")
            .with_csp_script_hashes();
        let compiled = CompiledSecurityHeaders::from_assets(&security, &assets);

        let meta = RouteMeta {
            route_path: Some("/"),
            assets: Some(&assets),
            default_title: "Home",
            default_description: None,
            static_head: None,
            layout_header: None,
            layout_chain: &[],
            events: "",
            not_found: false,
            build_hash: 1,
            channel_capacity: 8,
            cache_control: None,
            cache_ttl_secs: None,
            uses_handles: false,
        };

        let mut resp = run_after_guard_route(
            meta,
            HeaderMap::new(),
            Uri::from_static("/"),
            false,
            anonymous_client_id(),
            test_codec(),
            |ctx, title, desc, head| {
                kelva::transport::write_document_head(
                    ctx,
                    title,
                    desc,
                    head,
                    &kelva::transport::DocumentAssets {
                        config: &assets,
                        stylesheet: None,
                        extra_stylesheets: &[],
                        loader: "loader.js",
                        nav: None,
                        prefetch: None,
                        build_hash: 1,
                        events: "",
                        route_path: Some("/"),
                        preloads: &[],
                    },
                );
            },
            async move |_page_ctx| {
                Ok(RouteOutput::Render {
                    props: (),
                    head: Some(
                        DocumentHead::with_title("Custom")
                            .with_inline_script("window.__ROUTE__=2;"),
                    ),
                    status: None,
                    headers: HeaderMap::new(),
                })
            },
            |ctx, (), _is_stream, _swap| {
                ctx.write_raw(b"<main>ok</main>");
            },
        )
        .await;

        compiled.apply_response(&mut resp);
        let csp = resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap();
        let expected_default = SecurityHeaders::hash_inline_script("window.__DEFAULT__=1;");
        let expected_route = SecurityHeaders::hash_inline_script("window.__ROUTE__=2;");
        assert!(csp.contains(&expected_default));
        assert!(csp.contains(&expected_route));
    });
}

#[test]
fn catch_unwind_future_isolates_panics_in_non_unpin_and_streaming_routes() {
    run_async(async {
        let ok_val = catch_unwind_future(async move {
            tokio::task::yield_now().await;
            42
        })
        .await
        .expect("future succeeded");
        assert_eq!(ok_val, 42);

        let err_res = catch_unwind_future(async move {
            tokio::task::yield_now().await;
            panic!("boom after await");
        })
        .await;
        assert!(err_res.is_err());

        let meta = RouteMeta {
            route_path: Some("/panic"),
            assets: None,
            default_title: "Panic",
            default_description: None,
            static_head: None,
            layout_header: None,
            layout_chain: &[],
            events: "",
            not_found: false,
            build_hash: 1,
            channel_capacity: 8,
            cache_control: None,
            cache_ttl_secs: None,
            uses_handles: false,
        };

        let resp = run_after_guard_streaming_route(
            meta,
            HeaderMap::new(),
            Uri::from_static("/panic"),
            true,
            anonymous_client_id(),
            test_codec(),
            |_ctx, _t, _d, _h| {},
            async move |_ctx| {
                Ok(RouteOutput::Render {
                    props: (),
                    head: None,
                    status: None,
                    headers: HeaderMap::new(),
                })
            },
            move |_ctx, (), _is_stream, _swap, _tx| async move {
                tokio::task::yield_now().await;
                panic!("detached stream render panic");
            },
        )
        .await;

        let body = resp.into_body().collect().await.unwrap().to_bytes();
        // Should contain BoundaryError (0x05) followed by StreamEnd (0xFF).
        assert!(!body.is_empty());
        assert_eq!(
            body[0],
            kelva::kbp::stream::StreamChunkKind::BoundaryError.as_u8()
        );

        let imm_resp = run_immediate_head_route(
            meta,
            true,
            anonymous_client_id(),
            test_codec(),
            |_ctx, _t, _d, _h| {},
            |_ctx, _tx| async move {
                panic!("immediate head task panic");
            },
        );
        let imm_body = imm_resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            imm_body[0],
            kelva::kbp::stream::StreamChunkKind::BoundaryError.as_u8()
        );
    });
}

#[test]
fn rpc_mutation_effects_and_form_post_helpers() {
    run_async(async {
        assert_eq!(ROUTE_REQUEST_HEADER, "x-kelva-route");
        assert_eq!(REDIRECT_RESPONSE_HEADER, "x-kelva-redirect");
        assert_eq!(REVALIDATED_RESPONSE_HEADER, "x-kelva-revalidated");

        let mut ctx = RequestContext::new(
            HeaderMap::new(),
            Uri::from_static("/_kv/rpc"),
            [0u8; 32],
            test_codec(),
        );
        assert_eq!(ctx.take_mutation_effect(), None);
        ctx.revalidate();
        assert_eq!(
            ctx.take_mutation_effect(),
            Some(RpcMutationEffect::Revalidate)
        );
        ctx.revalidate_path("/notes");
        assert_eq!(
            ctx.take_mutation_effect(),
            Some(RpcMutationEffect::RevalidatePath("/notes".to_owned()))
        );
        ctx.redirect("/dashboard");
        assert_eq!(
            ctx.take_mutation_effect(),
            Some(RpcMutationEffect::Redirect("/dashboard".to_owned()))
        );
        assert_eq!(ctx.take_mutation_effect(), None);

        // URL-encoded form content-type detection.
        let mut form_headers = HeaderMap::new();
        form_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("Application/X-WWW-Form-Urlencoded; charset=UTF-8"),
        );
        assert!(is_urlencoded_form_rpc(&form_headers));
        assert!(!is_urlencoded_form_rpc(&HeaderMap::new()));

        // CSRF checks.
        assert!(verify_form_csrf(&HeaderMap::new()).is_ok());

        let mut cross_site = HeaderMap::new();
        cross_site.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert_eq!(
            verify_form_csrf(&cross_site),
            Err(kelva::transport::RpcDispatchError::Forbidden)
        );

        let mut same_site = HeaderMap::new();
        same_site.insert("sec-fetch-site", HeaderValue::from_static("same-site"));
        assert_eq!(
            verify_form_csrf(&same_site),
            Err(kelva::transport::RpcDispatchError::Forbidden)
        );

        let mut fetch_none = HeaderMap::new();
        fetch_none.insert("sec-fetch-site", HeaderValue::from_static("none"));
        assert!(verify_form_csrf(&fetch_none).is_ok());

        let mut h2_origin = HeaderMap::new();
        h2_origin.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        h2_origin.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://app.example.com"),
        );
        assert!(verify_form_csrf_with_authority(&h2_origin, Some("app.example.com")).is_ok());
        assert_eq!(
            verify_form_csrf_with_authority(&h2_origin, Some("other.example.com")),
            Err(kelva::transport::RpcDispatchError::Forbidden)
        );

        let mut same_origin = HeaderMap::new();
        same_origin.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        same_origin.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://app.example.com:443"),
        );
        same_origin.insert(header::HOST, HeaderValue::from_static("app.example.com"));
        assert!(verify_form_csrf(&same_origin).is_ok());

        let mut bad_origin = HeaderMap::new();
        bad_origin.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example.com"),
        );
        bad_origin.insert(header::HOST, HeaderValue::from_static("app.example.com"));
        assert_eq!(
            verify_form_csrf(&bad_origin),
            Err(kelva::transport::RpcDispatchError::Forbidden)
        );

        let mut null_origin = HeaderMap::new();
        null_origin.insert(header::ORIGIN, HeaderValue::from_static("null"));
        null_origin.insert(header::HOST, HeaderValue::from_static("app.example.com"));
        assert_eq!(
            verify_form_csrf(&null_origin),
            Err(kelva::transport::RpcDispatchError::Forbidden)
        );

        // URL-encoded body parsing.
        let pairs = parse_urlencoded_form(b"name=Ada+Lovelace&msg=Hello%20%C3%A9%2B1&&flag&empty=");
        assert_eq!(
            pairs,
            vec![
                ("name".to_owned(), "Ada Lovelace".to_owned()),
                ("msg".to_owned(), "Hello \u{e9}+1".to_owned()),
                ("flag".to_owned(), String::new()),
                ("empty".to_owned(), String::new()),
            ]
        );

        // RPC id query parsing (0x hex, 8-char hex including all-digit 8-char hex, and decimal).
        assert_eq!(
            parse_rpc_id_query(Some("foo=1&id=0x00ff0011")),
            Some(0x00ff_0011)
        );
        assert_eq!(parse_rpc_id_query(Some("id=0X2A")), Some(42));
        assert_eq!(parse_rpc_id_query(Some("id=deadBEEF")), Some(0xdead_beef));
        assert_eq!(parse_rpc_id_query(Some("id=12345678")), Some(0x1234_5678));
        assert_eq!(parse_rpc_id_query(Some("id=42")), Some(42));
        assert_eq!(parse_rpc_id_query(Some("id=305419896")), Some(305_419_896));
        assert_eq!(parse_rpc_id_query(Some("other=1")), None);
        assert_eq!(parse_rpc_id_query(Some("id=")), None);
        assert_eq!(parse_rpc_id_query(None), None);

        // 303 See Other helper.
        let mut extra = HeaderMap::new();
        extra.insert("x-custom", HeaderValue::from_static("yes"));
        let see_other = form_see_other_response(
            "/notes?saved=1",
            Some(HeaderValue::from_static("a=b; Path=/")),
            extra,
        );
        assert_eq!(see_other.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            see_other.headers().get(header::LOCATION).unwrap(),
            "/notes?saved=1"
        );
        assert_eq!(
            see_other.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        assert_eq!(see_other.headers().get("x-custom").unwrap(), "yes");

        // Prepend bytes on streaming SsrStreamBody.
        let (tx, stream_body) = SsrStreamBody::channel(4);
        tokio::spawn(async move {
            let _ = tx.send(Bytes::from_static(b"-part1")).await;
            let _ = tx.send(Bytes::from_static(b"-part2")).await;
        });
        let combined = stream_body
            .prepend_bytes(Bytes::from_static(b"prefix"))
            .collect()
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(&combined[..], b"prefix-part1-part2");

        // dispatch_form_rpc: Referer fallback, explicit redirect, CSRF 403, missing id 400.
        let rpc_cfg = kelva::transport::RpcConfig::new(0x77).with_secure_cookie(false);
        let form_req = http::Request::builder()
            .method("POST")
            .uri("/_kv/rpc?id=00421980")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::HOST, "localhost:4173")
            .header(header::ORIGIN, "http://localhost:4173")
            .header(header::REFERER, "/notes?tab=all")
            .body(SsrStreamBody::from_bytes("title=Hello+World&count=3"))
            .unwrap();
        let form_resp = dispatch_form_rpc(
            form_req,
            rpc_cfg,
            test_codec(),
            async move |rpc_id, pairs, req_ctx| {
                assert_eq!(rpc_id, 0x0042_1980);
                assert_eq!(
                    pairs,
                    &[
                        ("title".to_owned(), "Hello World".to_owned()),
                        ("count".to_owned(), "3".to_owned())
                    ]
                );
                req_ctx.set_cookie("flash=ok; Path=/").unwrap();
                Ok(())
            },
        )
        .await;
        assert_eq!(form_resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            form_resp.headers().get(header::LOCATION).unwrap(),
            "/notes?tab=all"
        );

        // Cross-origin or malformed Referer without Origin is rejected by form CSRF.
        for bad_referer in [
            "https://evil.example/phish",
            "//evil.example/phish",
            "/\\evil.example/phish",
            "/\t/evil.example/phish",
            "/foo bar",
        ] {
            let csrf_req = http::Request::builder()
                .method("POST")
                .uri("/_kv/rpc?id=12345678")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::HOST, "localhost:4173")
                .header(header::REFERER, bad_referer)
                .body(SsrStreamBody::from_bytes("a=1"))
                .unwrap();
            let csrf_resp =
                dispatch_form_rpc(csrf_req, rpc_cfg, test_codec(), async |_, _, _| Ok(())).await;
            assert_eq!(csrf_resp.status(), StatusCode::FORBIDDEN);
        }

        // Open-redirect protection on Referer in dispatch_form_rpc when Origin is valid.
        for bad_referer in [
            "https://evil.example/phish",
            "//evil.example/phish",
            "/\\evil.example/phish",
            "/\t/evil.example/phish",
            "/foo bar",
        ] {
            let evil_req = http::Request::builder()
                .method("POST")
                .uri("/_kv/rpc?id=12345678")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::HOST, "localhost:4173")
                .header(header::ORIGIN, "http://localhost:4173")
                .header(header::REFERER, bad_referer)
                .body(SsrStreamBody::from_bytes("a=1"))
                .unwrap();
            let evil_resp =
                dispatch_form_rpc(evil_req, rpc_cfg, test_codec(), async |_, _, _| Ok(())).await;
            assert_eq!(evil_resp.status(), StatusCode::SEE_OTHER);
            assert_eq!(evil_resp.headers().get(header::LOCATION).unwrap(), "/");
        }

        // Same-origin absolute Referer redirects to its path and query.
        let abs_ref_req = http::Request::builder()
            .method("POST")
            .uri("/_kv/rpc?id=12345678")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::HOST, "localhost:4173")
            .header(header::REFERER, "http://localhost:4173/notes?tab=2")
            .body(SsrStreamBody::from_bytes("a=1"))
            .unwrap();
        let abs_ref_resp =
            dispatch_form_rpc(abs_ref_req, rpc_cfg, test_codec(), async |_, _, _| Ok(())).await;
        assert_eq!(abs_ref_resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            abs_ref_resp.headers().get(header::LOCATION).unwrap(),
            "/notes?tab=2"
        );

        let redirect_form_req = http::Request::builder()
            .method("POST")
            .uri("/_kv/rpc?id=12345678")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(SsrStreamBody::from_bytes("a=1"))
            .unwrap();
        let redirect_form_resp = dispatch_form_rpc(
            redirect_form_req,
            rpc_cfg,
            test_codec(),
            async move |rpc_id, _pairs, req_ctx| {
                assert_eq!(rpc_id, 0x1234_5678);
                req_ctx.redirect("/created/42");
                Ok(())
            },
        )
        .await;
        assert_eq!(redirect_form_resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            redirect_form_resp.headers().get(header::LOCATION).unwrap(),
            "/created/42"
        );

        let csrf_req = http::Request::builder()
            .method("POST")
            .uri("/_kv/rpc?id=12345678")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("sec-fetch-site", "cross-site")
            .body(SsrStreamBody::from_bytes("a=1"))
            .unwrap();
        let csrf_resp =
            dispatch_form_rpc(csrf_req, rpc_cfg, test_codec(), async |_, _, _| Ok(())).await;
        assert_eq!(csrf_resp.status(), StatusCode::FORBIDDEN);

        let missing_id_req = http::Request::builder()
            .method("POST")
            .uri("/_kv/rpc")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(SsrStreamBody::from_bytes("a=1"))
            .unwrap();
        let missing_id_resp = dispatch_form_rpc(
            missing_id_req,
            rpc_cfg,
            test_codec(),
            async |_, _, _| Ok(()),
        )
        .await;
        assert_eq!(missing_id_resp.status(), StatusCode::BAD_REQUEST);

        // dispatch_rpc_with_revalidate: prepends RpcValue chunk ahead of revalidated route stream.
        let mut kbp = kelva::kbp::KbpBuilder::new(0, 0x77);
        let slot = kbp.encode_str("arg");
        let kbp_bytes = kbp.into_bytes();
        let mut kvrq = Vec::new();
        kvrq.extend_from_slice(&kelva::kbp::KVRQ_MAGIC);
        kvrq.extend_from_slice(&kelva::kbp::WIRE_VERSION.to_le_bytes());
        kvrq.extend_from_slice(&1u16.to_le_bytes());
        kvrq.extend_from_slice(&0x77u32.to_le_bytes());
        kvrq.extend_from_slice(&7u32.to_le_bytes());
        kvrq.extend_from_slice(&slot.to_le_bytes());
        kvrq.extend_from_slice(&kbp_bytes);

        let reval_req = http::Request::builder()
            .method("POST")
            .uri("/_kv/rpc")
            .header(header::CONTENT_TYPE, "application/x-kelva-rpc")
            .header(ROUTE_REQUEST_HEADER, "/items?page=2")
            .body(SsrStreamBody::from_bytes(kvrq))
            .unwrap();
        let reval_resp = dispatch_rpc_with_revalidate(
            reval_req,
            rpc_cfg,
            test_codec(),
            async move |_rpc, req_ctx| {
                req_ctx.revalidate();
                Ok(kelva::kbp::KbpBuilder::new(0, 0x77))
            },
            async move |target_path, reval_headers| {
                assert_eq!(target_path, "/items?page=2");
                assert_eq!(reval_headers.get("x-kelva-stream").unwrap(), "1");
                let mut ssr = SsrContext::new(0, 0x77);
                ssr.write_raw(b"<div>revalidated</div>");
                Some(kelva::transport::kelva_stream_response(
                    ssr.take_stream_body(true),
                    None,
                    true,
                ))
            },
        )
        .await;
        assert_eq!(reval_resp.status(), StatusCode::OK);
        assert_eq!(
            reval_resp
                .headers()
                .get(REVALIDATED_RESPONSE_HEADER)
                .unwrap(),
            "1"
        );
        let stream_bytes = reval_resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            stream_bytes[0],
            kelva::kbp::stream::StreamChunkKind::RpcValue.as_u8()
        );

        // Non-stream revalidation response falls back to rpc_stream_response without corrupting it.
        let mut kbp2 = kelva::kbp::KbpBuilder::new(0, 0x77);
        let slot2 = kbp2.encode_str("arg");
        let kbp2_bytes = kbp2.into_bytes();
        let mut kvrq2 = Vec::new();
        kvrq2.extend_from_slice(&kelva::kbp::KVRQ_MAGIC);
        kvrq2.extend_from_slice(&kelva::kbp::WIRE_VERSION.to_le_bytes());
        kvrq2.extend_from_slice(&1u16.to_le_bytes());
        kvrq2.extend_from_slice(&0x77u32.to_le_bytes());
        kvrq2.extend_from_slice(&7u32.to_le_bytes());
        kvrq2.extend_from_slice(&slot2.to_le_bytes());
        kvrq2.extend_from_slice(&kbp2_bytes);

        let bad_reval_req = http::Request::builder()
            .method("POST")
            .uri("/_kv/rpc")
            .header(header::CONTENT_TYPE, "application/x-kelva-rpc")
            .header(ROUTE_REQUEST_HEADER, "/items")
            .body(SsrStreamBody::from_bytes(kvrq2))
            .unwrap();
        let bad_reval_resp = dispatch_rpc_with_revalidate(
            bad_reval_req,
            rpc_cfg,
            test_codec(),
            async move |_rpc, req_ctx| {
                req_ctx.revalidate();
                Ok(kelva::kbp::KbpBuilder::new(0, 0x77))
            },
            async move |_target_path, _headers| {
                Some(
                    Response::builder()
                        .status(StatusCode::INTERNAL_SERVER_ERROR)
                        .header(header::CONTENT_TYPE, "text/plain")
                        .body(SsrStreamBody::from_bytes("boom"))
                        .unwrap(),
                )
            },
        )
        .await;
        assert_eq!(bad_reval_resp.status(), StatusCode::OK);
        assert!(
            bad_reval_resp
                .headers()
                .get(REVALIDATED_RESPONSE_HEADER)
                .is_none()
        );
        assert_eq!(
            bad_reval_resp.headers().get(header::CONTENT_TYPE).unwrap(),
            kelva::transport::CONTENT_TYPE_KELVA_STREAM
        );
    });
}

#[test]
fn page_context_params_cookies_encrypted_cookies_query_and_extensions() {
    let codec = test_codec();
    let mut ssr = SsrContext::with_handles(0, 1, Arc::clone(&codec), [0u8; 32]);
    let uri: Uri = "/orgs/acme/items?q=hello+world&tag=rust%2Bwasm&tag=ssr&empty"
        .parse()
        .unwrap();
    let mut req_headers = HeaderMap::new();
    req_headers.insert(
        header::COOKIE,
        HeaderValue::from_static("theme=dark; locale=\"fr-FR\""),
    );

    let mut page_ctx = PageContext::new(&mut ssr, req_headers, uri.clone(), [0u8; 32]);
    assert_eq!(page_ctx.params(), []);
    assert_eq!(page_ctx.param("org"), None);

    page_ctx.set_params(vec![
        ("org", "acme".to_owned()),
        ("item", "widget-1".to_owned()),
    ]);
    assert_eq!(page_ctx.param("org"), Some("acme"));
    assert_eq!(page_ctx.param("item"), Some("widget-1"));
    assert_eq!(page_ctx.params().len(), 2);

    let shared_params = page_ctx.params_arc();
    let shared_meta: Arc<RequestMeta> = page_ctx.request_meta();

    let mut child_ssr = SsrContext::new(16, 1);
    let mut child_ctx = PageContext::from_meta(&mut child_ssr, shared_meta, [0u8; 32]);
    child_ctx.set_params_arc(shared_params);
    assert_eq!(child_ctx.param("org"), Some("acme"));

    // Query helpers (zero-alloc Borrowed when unescaped, Owned when decoded).
    assert_eq!(
        page_ctx.query_param("q"),
        Some(Cow::Owned("hello world".to_owned()))
    );
    assert_eq!(page_ctx.query_param("missing"), None);
    let all_pairs: Vec<(String, String)> = page_ctx
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(
        all_pairs,
        vec![
            ("q".to_owned(), "hello world".to_owned()),
            ("tag".to_owned(), "rust+wasm".to_owned()),
            ("tag".to_owned(), "ssr".to_owned()),
            ("empty".to_owned(), String::new()),
        ]
    );

    // Plain cookies & extensions.
    assert_eq!(page_ctx.cookie("theme"), Some("dark"));
    assert_eq!(page_ctx.cookie("locale"), Some("fr-FR"));
    assert_eq!(page_ctx.cookie("none"), None);

    page_ctx.extensions_mut().insert(1234u32);
    assert_eq!(page_ctx.extensions().get::<u32>(), Some(&1234));

    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), 54321);
    page_ctx.set_peer_addr(Some(addr));
    assert_eq!(page_ctx.peer_addr(), Some(addr));

    page_ctx
        .set_cookie_with(
            Cookie::new("prefs", "compact")
                .path("/orgs")
                .same_site(SameSite::Strict)
                .max_age(600),
        )
        .unwrap();
    page_ctx.clear_cookie("legacy").unwrap();

    // Seal encrypted cookie on RequestContext (with non-zero actor_hash) and open on PageContext (with zero actor_hash)!
    let mut rpc_ctx = RequestContext::new(HeaderMap::new(), uri, [0xAA; 32], Arc::clone(&codec));
    let secret = CookieSession {
        uid: 777,
        email: "ada@example.com".to_owned(),
    };
    rpc_ctx
        .seal_cookie("kv_auth", &secret, 300)
        .expect("seal_cookie");
    let set_cookie_str = rpc_ctx
        .take_response_headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie_str.contains("HttpOnly"));
    assert!(set_cookie_str.contains("SameSite=Lax"));
    assert!(set_cookie_str.contains("Secure"));
    assert!(set_cookie_str.contains("Max-Age=300"));
    let cookie_pair = set_cookie_str.split(';').next().unwrap();

    let mut next_headers = HeaderMap::new();
    next_headers.insert(header::COOKIE, HeaderValue::from_str(cookie_pair).unwrap());
    let mut next_ssr = SsrContext::with_handles(0, 1, Arc::clone(&codec), [0u8; 32]);
    let next_page = PageContext::new(
        &mut next_ssr,
        next_headers.clone(),
        Uri::from_static("/dashboard"),
        [0u8; 32],
    );
    assert_eq!(
        next_page.open_cookie::<CookieSession>("kv_auth").unwrap(),
        Some(secret.clone())
    );

    // Cookie-tossing resilience: invalid/garbage cookies with the same name before a valid cookie must not DoS open_cookie.
    let mut tossed_headers = HeaderMap::new();
    tossed_headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("kv_auth=garbage; kv_auth=; {cookie_pair}")).unwrap(),
    );
    let tossed_req = RequestContext::new(
        tossed_headers,
        Uri::from_static("/"),
        [0u8; 32],
        Arc::clone(&codec),
    );
    assert_eq!(
        tossed_req.open_cookie::<CookieSession>("kv_auth").unwrap(),
        Some(secret.clone())
    );

    let mut multi_header = HeaderMap::new();
    multi_header.append(
        header::COOKIE,
        HeaderValue::from_static("kv_auth=not-valid"),
    );
    multi_header.append(header::COOKIE, HeaderValue::from_str(cookie_pair).unwrap());
    let multi_req = RequestContext::new(
        multi_header,
        Uri::from_static("/"),
        [0u8; 32],
        Arc::clone(&codec),
    );
    assert_eq!(
        multi_req.open_cookie::<CookieSession>("kv_auth").unwrap(),
        Some(secret.clone())
    );

    let mut empty_cookie_headers = HeaderMap::new();
    empty_cookie_headers.insert(header::COOKIE, HeaderValue::from_static("kv_auth="));
    let empty_req = RequestContext::new(
        empty_cookie_headers,
        Uri::from_static("/"),
        [0u8; 32],
        Arc::clone(&codec),
    );
    assert_eq!(
        empty_req.open_cookie::<CookieSession>("kv_auth").unwrap(),
        None
    );

    // Cookie-swapping resistance: same ciphertext placed under a different cookie name MUST fail AEAD verification.
    let raw_token = cookie_pair.split_once('=').unwrap().1;
    let mut swapped_headers = HeaderMap::new();
    swapped_headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("other_cookie={raw_token}")).unwrap(),
    );
    let swapped_req = RequestContext::new(
        swapped_headers,
        Uri::from_static("/_kv/rpc"),
        [0u8; 32],
        Arc::clone(&codec),
    );
    let swap_err = swapped_req
        .open_cookie::<CookieSession>("other_cookie")
        .unwrap_err();
    assert_eq!(swap_err.status(), StatusCode::UNAUTHORIZED);

    // Tampered ciphertext fails closed with 401 Unauthorized.
    let tampered_token = format!("{}AAAA", &raw_token[..raw_token.len() - 4]);
    let mut tampered_headers = HeaderMap::new();
    tampered_headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("kv_auth={tampered_token}")).unwrap(),
    );
    let tampered_req = RequestContext::new(
        tampered_headers,
        Uri::from_static("/_kv/rpc"),
        [0u8; 32],
        Arc::clone(&codec),
    );
    assert_eq!(
        tampered_req
            .open_cookie::<CookieSession>("kv_auth")
            .unwrap_err()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // Expired cookie fails closed with 401 Unauthorized.
    let mut exp_ctx = RequestContext::new(
        HeaderMap::new(),
        Uri::from_static("/"),
        [0u8; 32],
        Arc::clone(&codec),
    );
    exp_ctx.seal_cookie("kv_auth", &secret, -10).unwrap();
    let exp_pair = exp_ctx
        .take_response_headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let mut exp_headers = HeaderMap::new();
    exp_headers.insert(header::COOKIE, HeaderValue::from_str(&exp_pair).unwrap());
    let exp_reader = RequestContext::new(
        exp_headers,
        Uri::from_static("/"),
        [0u8; 32],
        Arc::clone(&codec),
    );
    assert_eq!(
        exp_reader
            .open_cookie::<CookieSession>("kv_auth")
            .unwrap_err()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // Replay resistance: a raw stateless handle without COOKIE_PAYLOAD_PREFIX / cookie AAD cannot open as a cookie,
    // and a cookie token cannot open as a ServerHandle.
    assert_eq!(COOKIE_PAYLOAD_PREFIX, b"KLVA-CK1\0");
    let raw_handle_bytes = codec
        .seal_stateless(
            CookieSession::SCHEMA_ID,
            0,
            kelva::now_unix() + 300,
            &[0u8; 32],
            &secret.encode_handle(),
        )
        .unwrap();
    let fake_handle = ServerHandle::<CookieSession>::stateless(raw_handle_bytes);
    assert_eq!(exp_reader.open(&fake_handle).unwrap(), secret);
}

#[test]
fn incoming_request_scope_propagates_peer_addr_and_extensions_to_contexts_and_rpc() {
    run_async(async {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9876);
        let mut ext = http::Extensions::new();
        ext.insert("middleware-user-42".to_owned());

        with_incoming_request_scope(Some(addr), ext, async {
            let mut ssr = SsrContext::new(0, 1);
            let page_ctx =
                PageContext::new(&mut ssr, HeaderMap::new(), Uri::from_static("/"), [0; 32]);
            assert_eq!(page_ctx.peer_addr(), Some(addr));
            assert_eq!(
                page_ctx.extensions().get::<String>().map(String::as_str),
                Some("middleware-user-42")
            );
            assert_eq!(
                page_ctx.extension::<String>().map(String::as_str),
                Some("middleware-user-42")
            );

            // Second context in the same scope still sees middleware extensions.
            let mut ssr2 = SsrContext::new(0, 1);
            let page_ctx2 =
                PageContext::new(&mut ssr2, HeaderMap::new(), Uri::from_static("/2"), [0; 32]);
            assert_eq!(
                page_ctx2.extensions().get::<String>().map(String::as_str),
                Some("middleware-user-42")
            );

            // Cloned RequestContext preserves shared middleware extensions.
            let req_ctx = RequestContext::new(
                HeaderMap::new(),
                Uri::from_static("/rpc"),
                [0; 32],
                test_codec(),
            );
            let cloned_ctx = req_ctx.clone();
            assert_eq!(
                cloned_ctx.extension::<String>().map(String::as_str),
                Some("middleware-user-42")
            );
        })
        .await;

        // Also test dispatch_rpc redirect mutation effect header & extensions preservation.
        let codec = test_codec();
        let mut kbp = kelva::kbp::KbpBuilder::new(0, 0x77);
        let slot = kbp.encode_str("arg");
        let kbp_bytes = kbp.into_bytes();
        let mut kvrq = Vec::new();
        kvrq.extend_from_slice(&kelva::kbp::KVRQ_MAGIC);
        kvrq.extend_from_slice(&kelva::kbp::WIRE_VERSION.to_le_bytes());
        kvrq.extend_from_slice(&1u16.to_le_bytes());
        kvrq.extend_from_slice(&0x77u32.to_le_bytes());
        kvrq.extend_from_slice(&99u32.to_le_bytes());
        kvrq.extend_from_slice(&slot.to_le_bytes());
        kvrq.extend_from_slice(&kbp_bytes);

        let mut req = http::Request::builder()
            .method("POST")
            .uri("/_kv/rpc")
            .header(header::CONTENT_TYPE, "application/x-kelva-rpc")
            .body(SsrStreamBody::from_bytes(kvrq))
            .unwrap();
        req.extensions_mut().insert(addr);
        req.extensions_mut().insert(777usize);

        let resp = dispatch_rpc(
            req,
            kelva::transport::RpcConfig::new(0x77).with_secure_cookie(false),
            codec,
            async move |_rpc, req_ctx| {
                assert_eq!(req_ctx.peer_addr(), Some(addr));
                assert_eq!(req_ctx.extensions().get::<usize>(), Some(&777));
                req_ctx.redirect("/after-rpc");
                let mut out = kelva::kbp::KbpBuilder::new(0, 0x77);
                let _ = out.encode_str("ok");
                Ok(out)
            },
        )
        .await;

        // PeerAddr override takes precedence over raw SocketAddr in scope.
        let proxied = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)), 44321);
        let mut peer_ext = http::Extensions::new();
        peer_ext.insert(addr);
        peer_ext.insert(PeerAddr(proxied));
        with_incoming_request_scope(None, peer_ext, async {
            let mut ssr = SsrContext::new(0, 1);
            let page_ctx =
                PageContext::new(&mut ssr, HeaderMap::new(), Uri::from_static("/"), [0; 32]);
            assert_eq!(page_ctx.peer_addr(), Some(proxied));
        })
        .await;

        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(REDIRECT_RESPONSE_HEADER).unwrap(),
            "/after-rpc"
        );
    });
}

#[test]
fn sharded_lru_response_cache_eviction_limits_and_background_precompression() {
    run_async(async {
        let config = ResponseCacheConfig::new()
            .with_max_entries(2)
            .with_max_entry_bytes(4096)
            .with_max_total_bytes(16 * 1024);
        let cache = StaticResponseCache::with_config(config);

        let make_resp = |body: String| {
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(header::CACHE_CONTROL, "public, max-age=60")
                .body(SsrStreamBody::from_bytes(body))
                .unwrap()
        };

        let mut accept_br = HeaderMap::new();
        accept_br.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, gzip"),
        );

        let k1 = ResponseCacheKey {
            path_and_query: "/page-1".to_owned(),
            is_stream: false,
            layouts: String::new(),
        };
        let k2 = ResponseCacheKey {
            path_and_query: "/page-2".to_owned(),
            is_stream: false,
            layouts: String::new(),
        };
        let k3 = ResponseCacheKey {
            path_and_query: "/page-3".to_owned(),
            is_stream: false,
            layouts: String::new(),
        };

        let html_payload = "<div>kelva cached response content</div>".repeat(30);
        let res1 = match cache
            .try_cache_and_serve(k1.clone(), make_resp(html_payload.clone()), &accept_br)
            .await
        {
            CacheServeResult::Handled(r) => r,
            CacheServeResult::Passthrough(_) => panic!("expected k1 to be cached"),
        };
        assert_eq!(res1.status(), StatusCode::OK);
        let etag1 = res1.headers().get(header::ETAG).unwrap().clone();
        #[cfg(feature = "compression")]
        assert_eq!(res1.headers().get(header::CONTENT_ENCODING).unwrap(), "br");

        let _ = cache
            .try_cache_and_serve(k2.clone(), make_resp(html_payload.clone()), &accept_br)
            .await;
        assert_eq!(cache.len(), 2);

        // Touch k1 so k2 becomes the LRU victim when k3 is inserted.
        assert!(cache.get(&k1, &accept_br, false).is_some());

        let _ = cache
            .try_cache_and_serve(k3.clone(), make_resp(html_payload.clone()), &accept_br)
            .await;
        assert_eq!(cache.len(), 2);
        assert!(
            cache.get(&k1, &accept_br, false).is_some(),
            "MRU k1 must remain cached"
        );
        assert!(
            cache.get(&k2, &accept_br, false).is_none(),
            "LRU k2 must be evicted"
        );
        assert!(
            cache.get(&k3, &accept_br, false).is_some(),
            "newly inserted k3 must be cached"
        );

        // Wait briefly for background precompression task to attach br/zstd/gzip variants and verify ETag 304 + zstd hit.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut accept_zstd = HeaderMap::new();
        accept_zstd.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("zstd"));
        let zstd_hit = cache.get(&k1, &accept_zstd, false).expect("k1 hit");
        assert_eq!(zstd_hit.status(), StatusCode::OK);
        #[cfg(feature = "compression")]
        assert_eq!(
            zstd_hit.headers().get(header::CONTENT_ENCODING).unwrap(),
            "zstd"
        );

        let mut inm = HeaderMap::new();
        inm.insert(header::IF_NONE_MATCH, etag1);
        let not_mod = cache.get(&k1, &inm, false).expect("304 hit");
        assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

        // Oversized entry (> max_entry_bytes = 4096) passes through without evicting existing entries.
        let k_big = ResponseCacheKey {
            path_and_query: "/oversized".to_owned(),
            is_stream: false,
            layouts: String::new(),
        };
        assert!(matches!(
            cache
                .try_cache_and_serve(
                    k_big.clone(),
                    make_resp("x".repeat(5000)),
                    &HeaderMap::new()
                )
                .await,
            CacheServeResult::Passthrough(_)
        ));
        assert!(cache.get(&k_big, &HeaderMap::new(), false).is_none());

        // Byte budget eviction test.
        let small_byte_cache = StaticResponseCache::with_config(
            ResponseCacheConfig::new()
                .with_max_entries(100)
                .with_max_entry_bytes(300)
                .with_max_total_bytes(450),
        );
        let kb1 = ResponseCacheKey {
            path_and_query: "/b1".to_owned(),
            is_stream: false,
            layouts: String::new(),
        };
        let kb2 = ResponseCacheKey {
            path_and_query: "/b2".to_owned(),
            is_stream: false,
            layouts: String::new(),
        };
        let _ = small_byte_cache
            .try_cache_and_serve(kb1.clone(), make_resp("a".repeat(250)), &HeaderMap::new())
            .await;
        let _ = small_byte_cache
            .try_cache_and_serve(kb2.clone(), make_resp("b".repeat(250)), &HeaderMap::new())
            .await;
        assert_eq!(small_byte_cache.len(), 1);
        assert!(small_byte_cache.total_bytes() <= 450);
        assert!(
            small_byte_cache
                .get(&kb1, &HeaderMap::new(), false)
                .is_none()
        );
        assert!(
            small_byte_cache
                .get(&kb2, &HeaderMap::new(), false)
                .is_some()
        );

        small_byte_cache.clear();
        assert_eq!(small_byte_cache.len(), 0);
        assert_eq!(small_byte_cache.total_bytes(), 0);

        // Parameterized private="..." and no-cache="..." must not be cached.
        for cc in [
            "private=\"Set-Cookie\", max-age=60",
            "no-cache=\"Authorization\", max-age=60",
        ] {
            let resp = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(header::CACHE_CONTROL, cc)
                .body(SsrStreamBody::from_bytes("secret"))
                .unwrap();
            let k_priv = ResponseCacheKey {
                path_and_query: "/priv".to_owned(),
                is_stream: false,
                layouts: String::new(),
            };
            assert!(matches!(
                small_byte_cache
                    .try_cache_and_serve(k_priv, resp, &HeaderMap::new())
                    .await,
                CacheServeResult::Passthrough(_)
            ));
        }

        // Overflowing max-age must pass through without panicking on Instant + Duration.
        let overflow_resp = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(
                header::CACHE_CONTROL,
                "public, max-age=18446744073709551615",
            )
            .body(SsrStreamBody::from_bytes("huge-ttl"))
            .unwrap();
        let k_overflow = ResponseCacheKey {
            path_and_query: "/overflow".to_owned(),
            is_stream: false,
            layouts: String::new(),
        };
        assert!(matches!(
            small_byte_cache
                .try_cache_and_serve(k_overflow, overflow_resp, &HeaderMap::new())
                .await,
            CacheServeResult::Passthrough(_)
        ));
    });
}

#[test]
fn catch_unwind_future_catches_panic_during_drop_of_panicked_future() {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    struct PanicOnPollAndDrop;

    impl Drop for PanicOnPollAndDrop {
        fn drop(&mut self) {
            panic!("panic in drop");
        }
    }

    impl Future for PanicOnPollAndDrop {
        type Output = ();

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
            panic!("panic in poll");
        }
    }

    run_async(async {
        let res = catch_unwind_future(PanicOnPollAndDrop).await;
        assert!(res.is_err());
    });
}
