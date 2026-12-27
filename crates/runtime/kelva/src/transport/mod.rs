mod body;
mod compression;
pub mod cookie;
mod dev;
mod dispatch;
mod manifest;
mod response;
mod response_cache;
mod rpc;
mod security;
mod static_files;

pub use crate::context::{
    PeerAddr, RequestMeta, RpcMutationEffect, current_incoming_extensions,
    current_incoming_peer_addr, with_incoming_peer_addr, with_incoming_request_scope,
    with_incoming_request_scope_shared,
};
pub use crate::route::match_route_path as match_route_path_ref;
pub use body::SsrStreamBody;
#[cfg(feature = "compression")]
pub use compression::compress_response;
pub use compression::{ContentEncoding, ensure_vary_accept_encoding, preferred_encodings};
pub use cookie::{
    CACHE_TTL_RESPONSE_HEADER, COOKIE_PAYLOAD_PREFIX, ClientIdResolution, Cookie, CookieBuilder,
    DEV_CLIENT_COOKIE_NAME, EVENTS_RESPONSE_HEADER, HEAD_RESPONSE_HEADER, LAYOUT_RESPONSE_HEADER,
    LAYOUTS_REQUEST_HEADER, SECURE_CLIENT_COOKIE_NAME, SKEW_RESPONSE_HEADER, STREAM_REQUEST_HEADER,
    SWAP_DEPTH_RESPONSE_HEADER, SameSite, TITLE_RESPONSE_HEADER, anonymous_client_id,
    client_cookie_name, compute_layout_lcp, extract_or_mint_signed_client_id,
    extract_signed_client_id, is_stream_request, parse_cookie, parse_layouts_header,
    resolve_client_id, resolve_swap_depth,
};
pub use dev::{dev_props_json_response, is_dev_props_request};
pub use dispatch::{
    CatchUnwindFuture, DocumentAssets, RouteMeta, catch_unwind_future, finalize_route_response,
    route_error_response, run_after_guard_route, run_after_guard_streaming_route,
    run_immediate_head_route, write_document_head,
};
#[cfg(any(debug_assertions, feature = "dev-json"))]
pub use dispatch::{DevPropsMeta, run_dev_props_route};
pub use manifest::AssetManifest;
pub use response::{
    CONTENT_TYPE_HTML, CONTENT_TYPE_KELVA_RPC, CONTENT_TYPE_KELVA_STREAM, CONTENT_TYPE_TEXT,
    DEFAULT_PUBLIC_CACHE_CONTROL, apply_extra_headers, html_stream_response, kelva_stream_response,
    redirect_response, rpc_stream_response, skew_response, status_response, status_text_response,
    stream_response, stream_response_with_cache, title_header_value,
};
pub use response_cache::{
    CacheServeResult, DEFAULT_RESPONSE_CACHE_MAX_ENTRIES, DEFAULT_RESPONSE_CACHE_MAX_ENTRY_BYTES,
    DEFAULT_RESPONSE_CACHE_MAX_TOTAL_BYTES, ResponseCacheConfig, ResponseCacheKey,
    StaticResponseCache,
};
pub use rpc::{
    CONTENT_TYPE_FORM_URLENCODED, DEFAULT_MAX_RPC_BODY_BYTES, DEFAULT_RPC_BODY_TIMEOUT_SECS,
    REDIRECT_RESPONSE_HEADER, REVALIDATED_PATH_RESPONSE_HEADER, REVALIDATED_RESPONSE_HEADER,
    ROUTE_REQUEST_HEADER, RpcConfig, RpcDispatchError, build_reval_stream_headers,
    consume_rpc_budget, dispatch_form_rpc, dispatch_rpc, dispatch_rpc_with_revalidate,
    encode_rpc_value_chunk, form_see_other_response, is_urlencoded_form_rpc, parse_rpc_id_query,
    parse_urlencoded_form, sanitize_revalidation_path, verify_form_csrf,
    verify_form_csrf_with_authority, verify_form_csrf_with_options,
};
pub use security::{CompiledSecurityHeaders, RouteCspHashes, SecurityHeaders};
pub use static_files::{
    StaticDir, serve_dir_for_method_async, serve_dir_for_method_with_headers_async, serve_embedded,
    serve_embedded_for_method, serve_embedded_root_with_headers, serve_embedded_with_headers,
};
