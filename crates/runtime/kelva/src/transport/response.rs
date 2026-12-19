use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use kelva_kbp::stream::encode_rpc_value_stream;

use crate::ssr::encode_uri_component;
use crate::transport::body::SsrStreamBody;
use crate::transport::cookie::SKEW_RESPONSE_HEADER;

pub const CONTENT_TYPE_HTML: &str = "text/html; charset=utf-8";
pub const CONTENT_TYPE_KELVA_STREAM: &str = "application/x-kelva-stream";
pub const CONTENT_TYPE_KELVA_RPC: &str = "application/x-kelva-rpc";
pub const CONTENT_TYPE_TEXT: &str = "text/plain; charset=utf-8";
pub const DEFAULT_PUBLIC_CACHE_CONTROL: &str = "public, max-age=0, must-revalidate";
const VARY_STREAM_AND_ENCODING: &str = "x-kelva-stream, x-kelva-layouts, Accept-Encoding";

pub fn html_stream_response(
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    no_store: bool,
) -> Response<SsrStreamBody> {
    build_stream_response(CONTENT_TYPE_HTML, body, set_cookie, no_store)
}

pub fn kelva_stream_response(
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    no_store: bool,
) -> Response<SsrStreamBody> {
    build_stream_response(CONTENT_TYPE_KELVA_STREAM, body, set_cookie, no_store)
}

pub fn stream_response(
    is_stream: bool,
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    no_store: bool,
) -> Response<SsrStreamBody> {
    stream_response_with_cache(is_stream, body, set_cookie, no_store, None)
}

pub fn stream_response_with_cache(
    is_stream: bool,
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    no_store: bool,
    cache_control: Option<&str>,
) -> Response<SsrStreamBody> {
    let content_type = if is_stream {
        CONTENT_TYPE_KELVA_STREAM
    } else {
        CONTENT_TYPE_HTML
    };
    build_stream_response_with_cache(content_type, body, set_cookie, no_store, cache_control)
}

pub fn rpc_stream_response(
    kbp_frame: &[u8],
    set_cookie: Option<HeaderValue>,
) -> Response<SsrStreamBody> {
    let payload = encode_rpc_value_stream(kbp_frame);
    build_stream_response(
        CONTENT_TYPE_KELVA_STREAM,
        SsrStreamBody::from_bytes(payload),
        set_cookie,
        true,
    )
}

pub fn status_text_response(status: StatusCode, body: impl Into<Bytes>) -> Response<SsrStreamBody> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, CONTENT_TYPE_TEXT)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .body(SsrStreamBody::from_bytes(body))
        .expect("valid HTTP text response")
}

pub fn status_response(status: StatusCode) -> Response<SsrStreamBody> {
    status_text_response(status, status.canonical_reason().unwrap_or("Error"))
}

pub fn skew_response() -> Response<SsrStreamBody> {
    let mut resp = status_text_response(StatusCode::CONFLICT, "Build Skew");
    resp.headers_mut()
        .insert(SKEW_RESPONSE_HEADER, HeaderValue::from_static("1"));
    resp
}

pub fn redirect_response(
    status: StatusCode,
    location: &str,
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
) -> Response<SsrStreamBody> {
    let Ok(loc_val) = HeaderValue::from_str(location) else {
        return status_response(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut builder = Response::builder()
        .status(status)
        .header(header::LOCATION, loc_val)
        .header(header::CACHE_CONTROL, "no-store");
    if let Some(cookie) = set_cookie {
        builder = builder.header(header::SET_COOKIE, cookie);
    }
    let mut resp = builder
        .body(SsrStreamBody::empty())
        .expect("valid HTTP redirect response");
    apply_extra_headers(resp.headers_mut(), extra_headers);
    resp
}

pub fn title_header_value(title: &str) -> Option<HeaderValue> {
    HeaderValue::from_str(&encode_uri_component(title)).ok()
}

pub fn apply_extra_headers(target: &mut HeaderMap, extra: HeaderMap) {
    let mut current_name = None;
    for (name, value) in extra {
        let is_new_key = name.is_some();
        if let Some(n) = name {
            current_name = Some(n);
        }
        if let Some(n) = &current_name {
            if !is_new_key || *n == header::SET_COOKIE {
                target.append(n.clone(), value);
            } else {
                target.insert(n.clone(), value);
            }
        }
    }
}

fn build_stream_response(
    content_type: &'static str,
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    no_store: bool,
) -> Response<SsrStreamBody> {
    build_stream_response_with_cache(content_type, body, set_cookie, no_store, None)
}

fn build_stream_response_with_cache(
    content_type: &'static str,
    body: SsrStreamBody,
    set_cookie: Option<HeaderValue>,
    no_store: bool,
    cache_control: Option<&str>,
) -> Response<SsrStreamBody> {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::VARY, VARY_STREAM_AND_ENCODING);

    if set_cookie.is_some() || no_store {
        builder = builder.header(header::CACHE_CONTROL, "no-store");
    } else if let Some(cc) = cache_control
        && let Ok(val) = HeaderValue::from_str(cc)
    {
        builder = builder.header(header::CACHE_CONTROL, val);
    } else {
        builder = builder.header(header::CACHE_CONTROL, DEFAULT_PUBLIC_CACHE_CONTROL);
    }
    if let Some(cookie) = set_cookie {
        builder = builder.header(header::SET_COOKIE, cookie);
    }

    builder.body(body).expect("valid HTTP stream response")
}
