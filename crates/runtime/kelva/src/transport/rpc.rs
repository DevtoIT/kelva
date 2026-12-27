use std::error::Error;
use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode, Uri, header};
use http_body::Body;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use kelva_kbp::stream::{StreamChunkKind, encode_chunk};
use kelva_kbp::{HandleCodec, HandleError, KbpBuilder, RpcError, RpcRequest};

use crate::context::{PeerAddr, RequestContext, RpcMutationEffect, percent_decode_query_component};
use crate::handle::now_unix;
use crate::transport::body::SsrStreamBody;
use crate::transport::cookie::{
    ClientIdResolution, STREAM_REQUEST_HEADER, extract_or_mint_signed_client_id,
};
use crate::transport::response::{
    CONTENT_TYPE_KELVA_RPC, CONTENT_TYPE_KELVA_STREAM, apply_extra_headers, redirect_response,
    rpc_stream_response, skew_response, status_response, status_text_response,
};
use crate::vault::VaultError;

pub const DEFAULT_MAX_RPC_BODY_BYTES: usize = 1024 * 1024;
pub const DEFAULT_RPC_BODY_TIMEOUT_SECS: u64 = 15;
pub const ROUTE_REQUEST_HEADER: &str = "x-kelva-route";
pub const REDIRECT_RESPONSE_HEADER: &str = "x-kelva-redirect";
pub const REVALIDATED_RESPONSE_HEADER: &str = "x-kelva-revalidated";
pub const REVALIDATED_PATH_RESPONSE_HEADER: &str = "x-kelva-revalidated-path";
pub const CONTENT_TYPE_FORM_URLENCODED: &str = "application/x-www-form-urlencoded";

pub fn consume_rpc_budget(budget: &mut usize, cost: usize) -> Result<(), RpcDispatchError> {
    if *budget < cost {
        return Err(RpcDispatchError::BadRequest(
            "RPC decode budget exceeded".to_owned(),
        ));
    }
    *budget -= cost;
    Ok(())
}

fn has_content_type(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|val| val.to_str().ok())
        .and_then(|val| val.split(';').next())
        .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case(expected))
}

pub fn is_urlencoded_form_rpc(headers: &HeaderMap) -> bool {
    has_content_type(headers, CONTENT_TYPE_FORM_URLENCODED)
}

pub fn verify_form_csrf(headers: &HeaderMap) -> Result<(), RpcDispatchError> {
    verify_form_csrf_with_options(headers, None, false)
}

pub fn verify_form_csrf_with_authority(
    headers: &HeaderMap,
    authority: Option<&str>,
) -> Result<(), RpcDispatchError> {
    verify_form_csrf_with_options(headers, authority, false)
}

pub fn verify_form_csrf_with_options(
    headers: &HeaderMap,
    authority: Option<&str>,
    require_https_origin: bool,
) -> Result<(), RpcDispatchError> {
    let has_sfs = headers.get("sec-fetch-site").is_some();
    if let Some(sfs_val) = headers.get("sec-fetch-site") {
        let Ok(sfs) = sfs_val.to_str() else {
            return Err(RpcDispatchError::Forbidden);
        };
        let sfs_trimmed = sfs.trim();
        if !sfs_trimmed.eq_ignore_ascii_case("same-origin")
            && !sfs_trimmed.eq_ignore_ascii_case("none")
        {
            return Err(RpcDispatchError::Forbidden);
        }
    }

    if let Some(origin_val) = headers.get(header::ORIGIN) {
        let Ok(origin_raw) = origin_val.to_str() else {
            return Err(RpcDispatchError::Forbidden);
        };
        let origin_trimmed = origin_raw.trim();
        if origin_trimmed.is_empty() || origin_trimmed.eq_ignore_ascii_case("null") {
            return Err(RpcDispatchError::Forbidden);
        }

        let Some(host_raw) = request_authority(headers, authority) else {
            return Err(RpcDispatchError::Forbidden);
        };

        verify_same_origin_url(origin_trimmed, host_raw, require_https_origin)?;
    } else if let Some(referer_val) = headers.get(header::REFERER) {
        let Ok(referer_raw) = referer_val.to_str() else {
            return Err(RpcDispatchError::Forbidden);
        };
        let referer_trimmed = referer_raw.trim();
        if referer_trimmed.is_empty() {
            return Err(RpcDispatchError::Forbidden);
        }
        if sanitize_revalidation_path(referer_trimmed).is_none() {
            let Some(host_raw) = request_authority(headers, authority) else {
                return Err(RpcDispatchError::Forbidden);
            };
            verify_same_origin_url(referer_trimmed, host_raw, require_https_origin)?;
        }
    } else if !has_sfs && headers.contains_key(header::COOKIE) {
        return Err(RpcDispatchError::Forbidden);
    }

    Ok(())
}

fn verify_same_origin_url(
    raw: &str,
    host_raw: &str,
    require_https_origin: bool,
) -> Result<(), RpcDispatchError> {
    let uri = raw
        .parse::<Uri>()
        .map_err(|_| RpcDispatchError::Forbidden)?;
    let scheme = uri.scheme_str().ok_or(RpcDispatchError::Forbidden)?;
    let uri_authority = uri.authority().ok_or(RpcDispatchError::Forbidden)?;
    let auth = uri_authority.as_str();
    let valid_scheme = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    let blocked_http = require_https_origin
        && scheme.eq_ignore_ascii_case("http")
        && !is_loopback_host(uri_authority.host());
    if !valid_scheme
        || auth.contains('@')
        || blocked_http
        || !authorities_match(scheme, auth, host_raw)
    {
        return Err(RpcDispatchError::Forbidden);
    }
    Ok(())
}

#[must_use]
pub fn sanitize_revalidation_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('/')
        || trimmed.starts_with("//")
        || trimmed.starts_with("/\\")
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return None;
    }
    let uri = trimmed.parse::<Uri>().ok()?;
    if uri.scheme().is_some() || uri.authority().is_some() {
        return None;
    }
    Some(trimmed.to_owned())
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "[::1]"
        || host == "::1"
}

#[must_use]
pub fn build_reval_stream_headers(orig: &HeaderMap, rpc_resp_headers: &HeaderMap) -> HeaderMap {
    let mut out = orig.clone();
    for h in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::TRANSFER_ENCODING,
        header::COOKIE,
    ] {
        out.remove(h);
    }
    out.remove("x-kelva-rpc");
    let mut cookies: Vec<(String, String)> = Vec::new();
    let upsert = |cookies: &mut Vec<(String, String)>, name: &str, val: &str| {
        if let Some(slot) = cookies.iter_mut().find(|(ek, _)| ek == name) {
            val.clone_into(&mut slot.1);
        } else {
            cookies.push((name.to_owned(), val.to_owned()));
        }
    };
    for val in orig.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                let name = k.trim();
                if !name.is_empty() {
                    upsert(&mut cookies, name, v.trim());
                }
            }
        }
    }
    for sc in rpc_resp_headers.get_all(header::SET_COOKIE) {
        let Ok(raw) = sc.to_str() else {
            continue;
        };
        let mut segs = raw.split(';');
        let Some((k, v)) = segs.next().and_then(|f| f.trim().split_once('=')) else {
            continue;
        };
        let name = k.trim();
        if name.is_empty() {
            continue;
        }
        let removed = segs.any(|attr| {
            let Some((ak, av)) = attr.trim().split_once('=') else {
                return false;
            };
            let (ak, av) = (ak.trim(), av.trim());
            if ak.eq_ignore_ascii_case("max-age") {
                av.parse::<i64>().is_ok_and(|n| n <= 0)
            } else if ak.eq_ignore_ascii_case("expires") {
                is_http_date_expired(av)
            } else {
                false
            }
        });
        if removed {
            cookies.retain(|(ek, _)| ek != name);
        } else {
            upsert(&mut cookies, name, v.trim());
        }
    }
    if !cookies.is_empty() {
        let joined = cookies
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        if let Ok(hv) = HeaderValue::from_str(&joined) {
            out.insert(header::COOKIE, hv);
        }
    }
    out.insert(
        HeaderName::from_static(STREAM_REQUEST_HEADER),
        HeaderValue::from_static("1"),
    );
    out
}

fn is_http_date_expired(raw: &str) -> bool {
    parse_http_date_unix(raw).is_some_and(|expires_unix| expires_unix <= now_unix())
}

fn parse_http_date_unix(raw: &str) -> Option<i64> {
    let tokens: Vec<&str> = raw
        .split(|c: char| c.is_ascii_whitespace() || c == ',' || c == '-')
        .filter(|t| !t.is_empty())
        .collect();
    let mut day: Option<u32> = None;
    let mut month: Option<u32> = None;
    let mut year: Option<i64> = None;
    let mut hms: Option<(u32, u32, u32)> = None;

    for tok in tokens {
        if month.is_none()
            && let Some(m) = parse_month_abbr(tok)
        {
            month = Some(m);
            continue;
        }
        if hms.is_none() && tok.contains(':') {
            let mut parts = tok.split(':');
            if let (Some(h), Some(m), Some(s), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
                && let (Ok(hh), Ok(mm), Ok(ss)) =
                    (h.parse::<u32>(), m.parse::<u32>(), s.parse::<u32>())
                && hh <= 23
                && mm <= 59
                && ss <= 60
            {
                hms = Some((hh, mm, ss.min(59)));
                continue;
            }
        }
        if tok.bytes().all(|b| b.is_ascii_digit()) {
            if tok.len() == 4 && year.is_none() {
                year = tok.parse::<i64>().ok();
            } else if tok.len() <= 2 && day.is_none() {
                if let Ok(d) = tok.parse::<u32>()
                    && (1..=31).contains(&d)
                {
                    day = Some(d);
                }
            } else if tok.len() == 2
                && year.is_none()
                && day.is_some()
                && let Ok(y2) = tok.parse::<i64>()
            {
                year = Some(if y2 >= 70 { 1900 + y2 } else { 2000 + y2 });
            }
        }
    }

    let (y, m, d, (hh, mm, ss)) = (year?, month?, day?, hms?);
    let days = days_from_civil(y, m, d);
    Some(days * 86_400 + i64::from(hh) * 3_600 + i64::from(mm) * 60 + i64::from(ss))
}

fn parse_month_abbr(s: &str) -> Option<u32> {
    let prefix = s.get(..3)?;
    [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|&m| prefix.eq_ignore_ascii_case(m))
    .map(|i| (i + 1) as u32)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn request_authority<'a>(headers: &'a HeaderMap, fallback: Option<&'a str>) -> Option<&'a str> {
    headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .or_else(|| fallback.map(str::trim).filter(|h| !h.is_empty()))
}

fn sanitize_same_origin_referer(
    referer: &str,
    headers: &HeaderMap,
    req_uri: &Uri,
) -> Option<String> {
    let trimmed = referer.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    if trimmed.starts_with('/') {
        return sanitize_revalidation_path(trimmed);
    }

    let uri = Uri::from_str(trimmed).ok()?;
    let scheme = uri.scheme_str()?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let auth = uri.authority()?;
    if auth.as_str().contains('@') {
        return None;
    }
    let req_host = request_authority(
        headers,
        req_uri.authority().map(http::uri::Authority::as_str),
    )?;
    if !authorities_match(scheme, auth.as_str(), req_host) {
        return None;
    }
    let pq = uri
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str);
    sanitize_revalidation_path(pq)
}

fn authorities_match(scheme: &str, origin_auth: &str, host_auth: &str) -> bool {
    if origin_auth.eq_ignore_ascii_case(host_auth) {
        return true;
    }
    let default_port_suffix = if scheme.eq_ignore_ascii_case("https") {
        ":443"
    } else {
        ":80"
    };
    let norm_origin = origin_auth
        .strip_suffix(default_port_suffix)
        .unwrap_or(origin_auth);
    let norm_host = host_auth
        .strip_suffix(default_port_suffix)
        .unwrap_or(host_auth);
    norm_origin.eq_ignore_ascii_case(norm_host)
}

pub fn parse_urlencoded_form(body: &[u8]) -> Vec<(String, String)> {
    if body.is_empty() {
        return Vec::new();
    }
    let mut pairs = Vec::new();
    for segment in body.split(|&b| b == b'&') {
        if segment.is_empty() {
            continue;
        }
        let (raw_key, raw_val) = match segment.iter().position(|&b| b == b'=') {
            Some(eq_pos) => (&segment[..eq_pos], &segment[eq_pos + 1..]),
            None => (segment, &[][..]),
        };
        pairs.push((
            decode_urlencoded_bytes(raw_key),
            decode_urlencoded_bytes(raw_val),
        ));
    }
    pairs
}

fn decode_urlencoded_bytes(raw: &[u8]) -> String {
    if !raw.iter().any(|&b| b == b'+' || b == b'%')
        && let Ok(valid) = std::str::from_utf8(raw)
    {
        return valid.to_owned();
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        match raw[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < raw.len() => {
                let hi = (raw[i + 1] as char).to_digit(16);
                let lo = (raw[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses the `id` query parameter for progressive form RPC requests (`/_kv/rpc?id=...`).
///
/// Accepts `0x`-prefixed hex, unprefixed 8-character fixed-width hex (the format emitted by
/// generated `formPath` strings), or decimal `u32` values of other lengths.
pub fn parse_rpc_id_query(query: Option<&str>) -> Option<u32> {
    let query = query?;
    for segment in query.split('&') {
        if segment.is_empty() {
            continue;
        }
        let Some((raw_key, raw_val)) = segment.split_once('=') else {
            continue;
        };
        if percent_decode_query_component(raw_key) != "id" {
            continue;
        }
        let decoded = percent_decode_query_component(raw_val);
        let val = decoded.trim();
        if val.is_empty() {
            return None;
        }
        if let Some(hex) = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X")) {
            return (!hex.is_empty() && hex.len() <= 8)
                .then(|| u32::from_str_radix(hex, 16).ok())
                .flatten();
        }
        if val.len() == 8 && val.bytes().all(|b| b.is_ascii_hexdigit()) {
            return u32::from_str_radix(val, 16).ok();
        }
        return val.parse::<u32>().ok();
    }
    None
}

pub fn form_see_other_response(
    location: &str,
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
) -> Response<SsrStreamBody> {
    redirect_response(StatusCode::SEE_OTHER, location, set_cookie, extra_headers)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RpcConfig {
    pub expected_build_hash: u32,
    pub max_body_bytes: usize,
    pub secure_cookie: bool,
    pub body_timeout: Duration,
}

impl RpcConfig {
    pub const fn new(expected_build_hash: u32) -> Self {
        Self {
            expected_build_hash,
            max_body_bytes: DEFAULT_MAX_RPC_BODY_BYTES,
            secure_cookie: true,
            body_timeout: Duration::from_secs(DEFAULT_RPC_BODY_TIMEOUT_SECS),
        }
    }

    #[must_use]
    pub const fn with_max_body_bytes(mut self, max_body_bytes: usize) -> Self {
        self.max_body_bytes = max_body_bytes;
        self
    }

    #[must_use]
    pub const fn with_secure_cookie(mut self, secure_cookie: bool) -> Self {
        self.secure_cookie = secure_cookie;
        self
    }

    #[must_use]
    pub const fn with_body_timeout(mut self, body_timeout: Duration) -> Self {
        self.body_timeout = body_timeout;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcDispatchError {
    BadRequest(String),
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict(String),
    Http { status: StatusCode, message: String },
    Internal(String),
}

impl fmt::Display for RpcDispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadRequest(msg) => write!(f, "bad RPC request: {msg}"),
            Self::Unauthorized => f.write_str("unauthorized RPC request"),
            Self::Forbidden => f.write_str("forbidden RPC request"),
            Self::NotFound => f.write_str("RPC target not found"),
            Self::Conflict(msg) => write!(f, "RPC conflict: {msg}"),
            Self::Http { status, message } => write!(f, "RPC HTTP error ({status}): {message}"),
            Self::Internal(msg) => write!(f, "internal RPC error: {msg}"),
        }
    }
}

impl Error for RpcDispatchError {}

impl From<RpcError> for RpcDispatchError {
    fn from(err: RpcError) -> Self {
        Self::BadRequest(err.to_string())
    }
}

impl From<HandleError> for RpcDispatchError {
    fn from(err: HandleError) -> Self {
        match err {
            HandleError::UnknownKeyId(_)
            | HandleError::Expired { .. }
            | HandleError::AuthenticationFailed => Self::Unauthorized,
            HandleError::InvalidLength
            | HandleError::InvalidFormat
            | HandleError::SchemaMismatch { .. } => Self::BadRequest("Bad Request".to_owned()),
            HandleError::RngFailed => Self::Internal(err.to_string()),
        }
    }
}

impl From<VaultError> for RpcDispatchError {
    fn from(err: VaultError) -> Self {
        match err {
            VaultError::Handle(h) => Self::from(h),
            VaultError::WrongNode { .. } => Self::Conflict("Conflict".to_owned()),
            VaultError::NotFound => Self::NotFound,
            VaultError::Expired { .. } => Self::Unauthorized,
            VaultError::CapacityExceeded => Self::Http {
                status: StatusCode::SERVICE_UNAVAILABLE,
                message: "Service Unavailable".to_owned(),
            },
            VaultError::MissingCodec | VaultError::LockPoisoned => Self::Internal(err.to_string()),
        }
    }
}

pub fn encode_rpc_value_chunk(kbp_frame: &[u8]) -> Bytes {
    encode_chunk(StreamChunkKind::RpcValue, 0, 0, kbp_frame)
}

pub async fn dispatch_rpc<B, F>(
    req: Request<B>,
    config: RpcConfig,
    codec: Arc<HandleCodec>,
    handler: F,
) -> Response<SsrStreamBody>
where
    B: Body,
    B::Error: Into<Box<dyn Error + Send + Sync>>,
    F: AsyncFnOnce(RpcRequest<'_>, &mut RequestContext) -> Result<KbpBuilder, RpcDispatchError>,
{
    dispatch_rpc_with_revalidate(req, config, codec, handler, async |_, _| None).await
}

async fn prepare_rpc_request<B>(
    req: Request<B>,
    config: RpcConfig,
    codec: Arc<HandleCodec>,
) -> Result<(Bytes, ClientIdResolution, RequestContext), Response<SsrStreamBody>>
where
    B: Body,
    B::Error: Into<Box<dyn Error + Send + Sync>>,
{
    let (mut parts, body) = req.into_parts();
    let client = extract_or_mint_signed_client_id(&parts.headers, config.secure_cookie, &codec);
    let req_peer = parts
        .extensions
        .get::<PeerAddr>()
        .map(|p| p.0)
        .or_else(|| parts.extensions.get::<SocketAddr>().copied());

    let Ok(collect_res) = tokio::time::timeout(
        config.body_timeout,
        Limited::new(body, config.max_body_bytes).collect(),
    )
    .await
    else {
        return Err(status_response(StatusCode::REQUEST_TIMEOUT));
    };

    let collected = collect_res.map_err(|err| {
        if err.is::<LengthLimitError>() {
            status_response(StatusCode::PAYLOAD_TOO_LARGE)
        } else {
            status_response(StatusCode::BAD_REQUEST)
        }
    })?;

    let mut req_ctx = RequestContext::new(parts.headers, parts.uri, client.actor_hash, codec);
    if req_ctx.peer_addr().is_none() && req_peer.is_some() {
        req_ctx.set_peer_addr(req_peer);
    }
    if let Some(shared) = parts.extensions.remove::<Arc<http::Extensions>>() {
        req_ctx = req_ctx.with_shared_extensions(shared);
    }
    if !req_ctx.shared_extensions().is_empty() {
        if req_ctx.shared_extensions().get::<SocketAddr>().is_some() {
            let _ = parts.extensions.remove::<SocketAddr>();
        }
        if req_ctx.shared_extensions().get::<PeerAddr>().is_some() {
            let _ = parts.extensions.remove::<PeerAddr>();
        }
    }
    if !parts.extensions.is_empty() {
        req_ctx.extensions_mut().extend(parts.extensions);
    }
    Ok((collected.to_bytes(), client, req_ctx))
}

fn finish_rpc_stream(
    frame: &[u8],
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
) -> Response<SsrStreamBody> {
    let mut resp = rpc_stream_response(frame, set_cookie);
    apply_extra_headers(resp.headers_mut(), extra_headers);
    resp
}

fn rpc_error_response(
    err: &RpcDispatchError,
    set_cookie: Option<HeaderValue>,
    extra_headers: HeaderMap,
) -> Response<SsrStreamBody> {
    let mut resp = error_to_response(err);
    if let Some(cookie) = set_cookie {
        resp.headers_mut().append(header::SET_COOKIE, cookie);
    }
    apply_extra_headers(resp.headers_mut(), extra_headers);
    resp
}

pub async fn dispatch_rpc_with_revalidate<B, F, R>(
    req: Request<B>,
    config: RpcConfig,
    codec: Arc<HandleCodec>,
    handler: F,
    revalidate: R,
) -> Response<SsrStreamBody>
where
    B: Body,
    B::Error: Into<Box<dyn Error + Send + Sync>>,
    F: AsyncFnOnce(RpcRequest<'_>, &mut RequestContext) -> Result<KbpBuilder, RpcDispatchError>,
    R: AsyncFnOnce(String, HeaderMap) -> Option<Response<SsrStreamBody>>,
{
    if !has_content_type(req.headers(), CONTENT_TYPE_KELVA_RPC) {
        return status_response(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let (body_bytes, client, mut req_ctx) = match prepare_rpc_request(req, config, codec).await {
        Ok(prepared) => prepared,
        Err(resp) => return resp,
    };
    let Ok(rpc) = RpcRequest::parse(&body_bytes) else {
        return status_response(StatusCode::BAD_REQUEST);
    };
    if rpc.build_hash() != config.expected_build_hash {
        return skew_response();
    }

    let kbp = match handler(rpc, &mut req_ctx).await {
        Ok(kbp) => kbp,
        Err(err) => {
            return rpc_error_response(&err, client.set_cookie, req_ctx.take_response_headers());
        }
    };
    let frame = kbp.into_bytes();
    let effect = req_ctx.take_mutation_effect();
    let extra_headers = req_ctx.take_response_headers();

    match effect {
        Some(RpcMutationEffect::Redirect(loc)) => {
            let Ok(val) = HeaderValue::from_str(&loc) else {
                return status_response(StatusCode::INTERNAL_SERVER_ERROR);
            };
            let mut resp = finish_rpc_stream(&frame, client.set_cookie, extra_headers);
            resp.headers_mut()
                .insert(HeaderName::from_static(REDIRECT_RESPONSE_HEADER), val);
            return resp;
        }
        Some(RpcMutationEffect::Revalidate | RpcMutationEffect::RevalidatePath(_)) => {
            let target = match effect {
                Some(RpcMutationEffect::RevalidatePath(p)) => sanitize_revalidation_path(&p),
                Some(RpcMutationEffect::Revalidate) => req_ctx
                    .headers()
                    .get(ROUTE_REQUEST_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(sanitize_revalidation_path),
                _ => None,
            };
            if let Some(target_path) = target.filter(|s| !s.is_empty()) {
                let mut rpc_cookie_headers = extra_headers.clone();
                if let Some(cookie) = client.set_cookie.clone() {
                    rpc_cookie_headers.append(header::SET_COOKIE, cookie);
                }
                let reval_headers =
                    build_reval_stream_headers(req_ctx.headers(), &rpc_cookie_headers);
                if let Some(route_resp) = revalidate(target_path.clone(), reval_headers).await {
                    if route_resp.status().is_redirection()
                        && let Some(loc_val) = route_resp.headers().get(header::LOCATION).cloned()
                    {
                        let mut resp = finish_rpc_stream(&frame, client.set_cookie, extra_headers);
                        resp.headers_mut()
                            .insert(HeaderName::from_static(REDIRECT_RESPONSE_HEADER), loc_val);
                        for sc in route_resp.headers().get_all(header::SET_COOKIE) {
                            resp.headers_mut().append(header::SET_COOKIE, sc.clone());
                        }
                        return resp;
                    }
                    let is_plain_kelva_stream = route_resp.status().is_success()
                        && route_resp.headers().get(header::CONTENT_ENCODING).is_none()
                        && has_content_type(route_resp.headers(), CONTENT_TYPE_KELVA_STREAM);
                    if is_plain_kelva_stream {
                        let (mut rparts, rbody) = route_resp.into_parts();
                        rparts.headers.remove(header::CONTENT_LENGTH);
                        rparts.headers.insert(
                            HeaderName::from_static(REVALIDATED_RESPONSE_HEADER),
                            HeaderValue::from_static("1"),
                        );
                        if let Ok(path_hv) = HeaderValue::from_str(&target_path) {
                            rparts.headers.insert(
                                HeaderName::from_static(REVALIDATED_PATH_RESPONSE_HEADER),
                                path_hv,
                            );
                        }
                        rparts
                            .headers
                            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                        let route_cookies: Vec<HeaderValue> = rparts
                            .headers
                            .get_all(header::SET_COOKIE)
                            .iter()
                            .cloned()
                            .collect();
                        rparts.headers.remove(header::SET_COOKIE);
                        if let Some(cookie) = client.set_cookie {
                            rparts.headers.append(header::SET_COOKIE, cookie);
                        }
                        let mut filtered_extra = HeaderMap::new();
                        let mut current_name: Option<HeaderName> = None;
                        for (k, v) in extra_headers {
                            if let Some(name) = k {
                                current_name = Some(name);
                            }
                            if let Some(ref name) = current_name
                                && *name != header::CONTENT_TYPE
                                && *name != header::CONTENT_LENGTH
                                && *name != header::CACHE_CONTROL
                            {
                                filtered_extra.append(name.clone(), v);
                            }
                        }
                        apply_extra_headers(&mut rparts.headers, filtered_extra);
                        for cookie in route_cookies {
                            rparts.headers.append(header::SET_COOKIE, cookie);
                        }
                        let combined = rbody.prepend_bytes(encode_rpc_value_chunk(&frame));
                        return Response::from_parts(rparts, combined);
                    }
                }
            }
        }
        None => {}
    }
    finish_rpc_stream(&frame, client.set_cookie, extra_headers)
}

pub async fn dispatch_form_rpc<B, F>(
    req: Request<B>,
    config: RpcConfig,
    codec: Arc<HandleCodec>,
    handler: F,
) -> Response<SsrStreamBody>
where
    B: Body,
    B::Error: Into<Box<dyn Error + Send + Sync>>,
    F: AsyncFnOnce(u32, &[(String, String)], &mut RequestContext) -> Result<(), RpcDispatchError>,
{
    if let Err(err) = verify_form_csrf_with_options(
        req.headers(),
        req.uri().authority().map(http::uri::Authority::as_str),
        config.secure_cookie,
    ) {
        return error_to_response(&err);
    }
    let Some(rpc_id) = parse_rpc_id_query(req.uri().query()) else {
        return status_response(StatusCode::BAD_REQUEST);
    };
    let (body_bytes, client, mut req_ctx) = match prepare_rpc_request(req, config, codec).await {
        Ok(prepared) => prepared,
        Err(resp) => return resp,
    };
    let pairs = parse_urlencoded_form(&body_bytes);

    match handler(rpc_id, &pairs, &mut req_ctx).await {
        Ok(()) => {
            let loc = match req_ctx.take_mutation_effect() {
                Some(RpcMutationEffect::Redirect(l)) => l,
                _ => req_ctx
                    .headers()
                    .get(header::REFERER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|referer| {
                        sanitize_same_origin_referer(referer, req_ctx.headers(), req_ctx.uri())
                    })
                    .unwrap_or_else(|| "/".to_owned()),
            };
            form_see_other_response(&loc, client.set_cookie, req_ctx.take_response_headers())
        }
        Err(err) => rpc_error_response(&err, client.set_cookie, req_ctx.take_response_headers()),
    }
}

fn text_or_status(status: StatusCode, msg: &str) -> Response<SsrStreamBody> {
    if msg.is_empty() {
        status_response(status)
    } else {
        status_text_response(status, msg.to_owned())
    }
}

fn error_to_response(err: &RpcDispatchError) -> Response<SsrStreamBody> {
    match err {
        RpcDispatchError::BadRequest(msg) => text_or_status(StatusCode::BAD_REQUEST, msg),
        RpcDispatchError::Unauthorized => status_response(StatusCode::UNAUTHORIZED),
        RpcDispatchError::Forbidden => status_response(StatusCode::FORBIDDEN),
        RpcDispatchError::NotFound => status_response(StatusCode::NOT_FOUND),
        RpcDispatchError::Conflict(msg) => text_or_status(StatusCode::CONFLICT, msg),
        RpcDispatchError::Http { status, message } => {
            if status.is_server_error() {
                status_response(*status)
            } else {
                text_or_status(*status, message)
            }
        }
        RpcDispatchError::Internal(_) => status_response(StatusCode::INTERNAL_SERVER_ERROR),
    }
}
