use std::fmt;

use http::{HeaderMap, HeaderValue, header};
use kelva_kbp::{ACTOR_HASH_LEN, HandleCodec, client_actor_hash, derive_key, encode_hex};

use crate::error::{Error, Result};
use crate::handle::{HandlePayload, now_unix};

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
pub const COOKIE_PAYLOAD_PREFIX: &[u8; 9] = b"KLVA-CK1\0";

const ENCRYPTED_COOKIE_AAD_CTX: &str = "kelva v1 encrypted-cookie-aad";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SameSite {
    Lax,
    Strict,
    None,
}

impl SameSite {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lax => "Lax",
            Self::Strict => "Strict",
            Self::None => "None",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    name: String,
    value: String,
    path: Option<String>,
    domain: Option<String>,
    max_age: Option<i64>,
    http_only: bool,
    secure: bool,
    same_site: Option<SameSite>,
}

pub type CookieBuilder = Cookie;

impl Cookie {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            path: Some("/".to_owned()),
            domain: None,
            max_age: None,
            http_only: true,
            secure: true,
            same_site: Some(SameSite::Lax),
        }
    }

    pub fn named(name: impl Into<String>) -> Self {
        Self::new(name, String::new())
    }

    pub fn removal(name: impl Into<String>) -> Self {
        let name = name.into();
        let needs_secure = name.starts_with("__Host-") || name.starts_with("__Secure-");
        Self {
            name,
            value: String::new(),
            path: Some("/".to_owned()),
            domain: None,
            max_age: Some(0),
            http_only: true,
            secure: needs_secure,
            same_site: Some(SameSite::Lax),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn get_path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn get_domain(&self) -> Option<&str> {
        self.domain.as_deref()
    }

    pub const fn get_max_age(&self) -> Option<i64> {
        self.max_age
    }

    pub const fn is_http_only(&self) -> bool {
        self.http_only
    }

    pub const fn is_secure(&self) -> bool {
        self.secure
    }

    pub const fn get_same_site(&self) -> Option<SameSite> {
        self.same_site
    }

    #[must_use]
    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.value = value.into();
        self
    }

    #[must_use]
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    #[must_use]
    pub fn without_path(mut self) -> Self {
        self.path = None;
        self
    }

    #[must_use]
    pub fn domain(mut self, domain: impl Into<String>) -> Self {
        self.domain = Some(domain.into());
        self
    }

    #[must_use]
    pub const fn max_age(mut self, secs: i64) -> Self {
        self.max_age = Some(secs);
        self
    }

    #[must_use]
    pub const fn http_only(mut self, http_only: bool) -> Self {
        self.http_only = http_only;
        self
    }

    #[must_use]
    pub const fn secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    #[must_use]
    pub const fn same_site(mut self, same_site: SameSite) -> Self {
        self.same_site = Some(same_site);
        self
    }

    #[must_use]
    pub const fn without_same_site(mut self) -> Self {
        self.same_site = None;
        self
    }

    pub fn to_header_value(&self) -> Result<HeaderValue> {
        if !is_valid_cookie_name(&self.name) || !is_valid_cookie_value(&self.value) {
            return Err(Error::internal("invalid Set-Cookie name or value"));
        }
        if let Some(path) = &self.path
            && !is_valid_cookie_attr(path)
        {
            return Err(Error::internal("invalid Set-Cookie Path attribute"));
        }
        if let Some(domain) = &self.domain
            && !is_valid_cookie_attr(domain)
        {
            return Err(Error::internal("invalid Set-Cookie Domain attribute"));
        }
        HeaderValue::from_str(&self.to_string())
            .map_err(|_| Error::internal("invalid Set-Cookie header value"))
    }
}

impl fmt::Display for Cookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={}", self.name, self.value)?;
        if let Some(path) = &self.path {
            write!(f, "; Path={path}")?;
        }
        if let Some(domain) = &self.domain {
            write!(f, "; Domain={domain}")?;
        }
        if let Some(max_age) = self.max_age {
            write!(f, "; Max-Age={max_age}")?;
        }
        if self.http_only {
            f.write_str("; HttpOnly")?;
        }
        if let Some(same_site) = self.same_site {
            write!(f, "; SameSite={}", same_site.as_str())?;
        }
        if self.secure {
            f.write_str("; Secure")?;
        }
        Ok(())
    }
}

impl TryFrom<Cookie> for HeaderValue {
    type Error = Error;

    fn try_from(cookie: Cookie) -> Result<Self> {
        cookie.to_header_value()
    }
}

fn is_valid_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b > 0x20
                && b < 0x7f
                && !matches!(
                    b,
                    b'(' | b')'
                        | b'<'
                        | b'>'
                        | b'@'
                        | b','
                        | b';'
                        | b':'
                        | b'\\'
                        | b'"'
                        | b'/'
                        | b'['
                        | b']'
                        | b'?'
                        | b'='
                        | b'{'
                        | b'}'
                )
        })
}

fn is_valid_cookie_value(val: &str) -> bool {
    val.bytes()
        .all(|b| (0x21..0x7f).contains(&b) && !matches!(b, b'"' | b',' | b';' | b'\\'))
}

fn is_valid_cookie_attr(val: &str) -> bool {
    !val.is_empty() && val.bytes().all(|b| (0x20..0x7f).contains(&b) && b != b';')
}

fn iter_cookie_values<'a, 'b>(
    headers: &'a HeaderMap,
    name: &'b str,
) -> impl Iterator<Item = &'a str> + use<'a, 'b> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(move |pair| {
            let (k, v) = pair.trim().split_once('=')?;
            (k.trim() == name).then(|| v.trim())
        })
}

fn unquote_cookie(val: &str) -> &str {
    val.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(val)
}

pub fn parse_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    iter_cookie_values(headers, name).next().map(unquote_cookie)
}

fn cookie_domain_actor_hash(name: &str) -> [u8; ACTOR_HASH_LEN] {
    derive_key(ENCRYPTED_COOKIE_AAD_CTX, name.as_bytes())
}

pub(crate) fn seal_cookie_token<T: HandlePayload>(
    codec: &HandleCodec,
    name: &str,
    value: &T,
    ttl_secs: i64,
) -> Result<String> {
    if name.is_empty() {
        return Err(Error::internal("cookie name cannot be empty"));
    }
    let encoded = value.encode_handle();
    let mut plaintext = Vec::with_capacity(COOKIE_PAYLOAD_PREFIX.len() + encoded.len());
    plaintext.extend_from_slice(COOKIE_PAYLOAD_PREFIX);
    plaintext.extend_from_slice(&encoded);

    let expires_unix = now_unix().saturating_add(ttl_secs);
    let aad_hash = cookie_domain_actor_hash(name);
    let ciphertext = codec.seal_stateless(T::SCHEMA_ID, 0, expires_unix, &aad_hash, &plaintext)?;
    Ok(base64url_encode(&ciphertext))
}

fn open_single_cookie_token<T: HandlePayload>(
    codec: &HandleCodec,
    raw: &str,
    aad_hash: &[u8; ACTOR_HASH_LEN],
    now: i64,
) -> Result<T> {
    let bytes =
        base64url_decode(raw).ok_or_else(|| Error::unauthorized("invalid cookie encoding"))?;
    let opened = codec.open_stateless(&bytes, T::SCHEMA_ID, now, aad_hash)?;
    let Some(payload) = opened.plaintext.strip_prefix(COOKIE_PAYLOAD_PREFIX) else {
        return Err(Error::unauthorized("invalid encrypted cookie domain"));
    };
    T::decode_handle(payload)
        .ok_or_else(|| Error::bad_request("failed to decode encrypted cookie payload"))
}

pub(crate) fn open_cookie_token<T: HandlePayload>(
    codec: &HandleCodec,
    headers: &HeaderMap,
    name: &str,
) -> Result<Option<T>> {
    let aad_hash = cookie_domain_actor_hash(name);
    let now = now_unix();
    let mut last_err: Option<Error> = None;
    for raw in iter_cookie_values(headers, name)
        .map(unquote_cookie)
        .filter(|s| !s.is_empty())
    {
        match open_single_cookie_token(codec, raw, &aad_hash, now) {
            Ok(decoded) => return Ok(Some(decoded)),
            Err(err) => last_err = Some(err),
        }
    }
    match last_err {
        Some(err) => Err(err),
        None => Ok(None),
    }
}

fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        }
    }
    out
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let raw = input.trim_end_matches('=').as_bytes();
    if raw.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() * 3 / 4);
    let decode_val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    };

    let (chunks, rem) = raw.as_chunks::<4>();
    for chunk in chunks {
        let v0 = decode_val(chunk[0])?;
        let v1 = decode_val(chunk[1])?;
        let v2 = decode_val(chunk[2])?;
        let v3 = decode_val(chunk[3])?;
        let packed = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((packed >> 16) & 0xff) as u8);
        out.push(((packed >> 8) & 0xff) as u8);
        out.push((packed & 0xff) as u8);
    }
    match rem.len() {
        2 => {
            let a = decode_val(rem[0])?;
            let b = decode_val(rem[1])?;
            if (b & 0x0f) != 0 {
                return None;
            }
            let n = (a << 18) | (b << 12);
            out.push(((n >> 16) & 0xff) as u8);
        }
        3 => {
            let a = decode_val(rem[0])?;
            let b = decode_val(rem[1])?;
            let c = decode_val(rem[2])?;
            if (c & 0x03) != 0 {
                return None;
            }
            let n = (a << 18) | (b << 12) | (c << 6);
            out.push(((n >> 16) & 0xff) as u8);
            out.push(((n >> 8) & 0xff) as u8);
        }
        0 => {}
        _ => return None,
    }
    Some(out)
}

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
    iter_cookie_values(headers, client_cookie_name(secure))
        .find_map(|value| codec.verify_client_id(value))
        .map(str::to_owned)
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
