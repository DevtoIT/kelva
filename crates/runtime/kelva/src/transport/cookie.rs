use http::{HeaderMap, HeaderValue, header};
use kelva_kbp::{ACTOR_HASH_LEN, HandleCodec, client_actor_hash, encode_hex};

pub const SECURE_CLIENT_COOKIE_NAME: &str = "__Host-kv_cid";
pub const DEV_CLIENT_COOKIE_NAME: &str = "kv_cid";
pub const STREAM_REQUEST_HEADER: &str = "x-kelva-stream";
pub const LAYOUTS_REQUEST_HEADER: &str = "x-kelva-layouts";
pub const SKEW_RESPONSE_HEADER: &str = "x-kelva-skew";
pub const LAYOUT_RESPONSE_HEADER: &str = "x-kelva-layout";
pub const TITLE_RESPONSE_HEADER: &str = "x-kelva-title";
pub const EVENTS_RESPONSE_HEADER: &str = "x-kelva-events";
pub const SWAP_DEPTH_RESPONSE_HEADER: &str = "x-kelva-swap-depth";
pub const HEAD_RESPONSE_HEADER: &str = "x-kelva-head";
pub const CACHE_TTL_RESPONSE_HEADER: &str = "x-kelva-cache-ttl";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIdResolution {
    pub cid: String,
    pub set_cookie: Option<HeaderValue>,
    pub actor_hash: [u8; ACTOR_HASH_LEN],
}

pub const fn client_cookie_name(secure: bool) -> &'static str {
    if secure {
        SECURE_CLIENT_COOKIE_NAME
    } else {
        DEV_CLIENT_COOKIE_NAME
    }
}

pub fn extract_signed_client_id(
    headers: &HeaderMap,
    secure: bool,
    codec: &HandleCodec,
) -> Option<String> {
    let target = client_cookie_name(secure);
    for header_val in headers.get_all(header::COOKIE) {
        let Ok(cookie_str) = header_val.to_str() else {
            continue;
        };
        for pair in cookie_str.split(';') {
            let Some((name, value)) = pair.trim().split_once('=') else {
                continue;
            };
            if name.trim() == target
                && let Some(cid) = codec.verify_client_id(value.trim())
            {
                return Some(cid.to_owned());
            }
        }
    }
    None
}

pub fn extract_or_mint_signed_client_id(
    headers: &HeaderMap,
    secure: bool,
    codec: &HandleCodec,
) -> ClientIdResolution {
    if let Some(cid) = extract_signed_client_id(headers, secure, codec) {
        let actor_hash = client_actor_hash(cid.as_bytes());
        return ClientIdResolution {
            cid,
            set_cookie: None,
            actor_hash,
        };
    }

    let cid = mint_client_id_token();
    let cookie_val = codec.sign_client_id(&cid);
    let set_cookie = build_set_cookie(&cookie_val, secure);
    let actor_hash = client_actor_hash(cid.as_bytes());
    ClientIdResolution {
        cid,
        set_cookie: Some(set_cookie),
        actor_hash,
    }
}

pub fn anonymous_client_id() -> ClientIdResolution {
    ClientIdResolution {
        cid: String::new(),
        set_cookie: None,
        actor_hash: [0u8; ACTOR_HASH_LEN],
    }
}

pub fn resolve_client_id(
    headers: &HeaderMap,
    secure: bool,
    codec: &HandleCodec,
    uses_handles: bool,
) -> ClientIdResolution {
    if uses_handles {
        extract_or_mint_signed_client_id(headers, secure, codec)
    } else {
        anonymous_client_id()
    }
}

pub fn is_stream_request(headers: &HeaderMap) -> bool {
    headers
        .get(STREAM_REQUEST_HEADER)
        .and_then(|val| val.to_str().ok())
        .is_some_and(|val| val.trim() == "1")
}

pub fn parse_layouts_header(headers: &HeaderMap) -> Vec<&str> {
    let Some(raw) = headers
        .get(LAYOUTS_REQUEST_HEADER)
        .and_then(|val| val.to_str().ok())
    else {
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
        .filter(|seg| !seg.is_empty())
        .collect()
}

pub fn compute_layout_lcp(incoming: &[&str], route_layouts: &[&str]) -> usize {
    incoming
        .iter()
        .zip(route_layouts.iter())
        .take_while(|(a, b)| a == b)
        .count()
}

pub fn resolve_swap_depth(headers: &HeaderMap, layout_chain: &[&str]) -> usize {
    if !headers.contains_key(LAYOUTS_REQUEST_HEADER) {
        return layout_chain.len();
    }
    let incoming = parse_layouts_header(headers);
    compute_layout_lcp(&incoming, layout_chain)
}

fn mint_client_id_token() -> String {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).expect("OS CSPRNG unavailable");
    encode_hex(&raw)
}

fn build_set_cookie(cid: &str, secure: bool) -> HeaderValue {
    let value = if secure {
        format!("{SECURE_CLIENT_COOKIE_NAME}={cid}; Path=/; HttpOnly; SameSite=Lax; Secure")
    } else {
        format!("{DEV_CLIENT_COOKIE_NAME}={cid}; Path=/; HttpOnly; SameSite=Lax")
    };
    HeaderValue::from_str(&value).expect("generated Set-Cookie header is valid ASCII")
}
