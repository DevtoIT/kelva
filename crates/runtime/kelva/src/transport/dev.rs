use std::env;
use std::sync::OnceLock;

use http::{HeaderMap, HeaderValue, Response, StatusCode, header};

use crate::transport::body::SsrStreamBody;
use crate::transport::response::apply_extra_headers;

static DEV_PROXY_ENABLED: OnceLock<bool> = OnceLock::new();

pub fn is_dev_props_request(headers: &HeaderMap) -> bool {
    let proxy_enabled = *DEV_PROXY_ENABLED.get_or_init(|| env::var_os("KELVA_DEV_PROXY").is_some());
    proxy_enabled
        && headers
            .get("x-kelva-dev-props")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim() == "1")
}

pub fn dev_props_json_response(
    json: String,
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
) -> Response<SsrStreamBody> {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store");
    if let Some(cookie) = set_cookie {
        builder = builder.header(header::SET_COOKIE, cookie);
    }
    let mut resp = builder
        .body(SsrStreamBody::from_bytes(json))
        .expect("valid dev props JSON response");
    apply_extra_headers(resp.headers_mut(), extra_headers);
    resp
}
