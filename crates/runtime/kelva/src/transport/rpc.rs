use std::error::Error;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use http::{HeaderMap, Request, Response, StatusCode, header};
use http_body::Body;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use kelva_kbp::{HandleCodec, HandleError, KbpBuilder, RpcError, RpcRequest};

use crate::context::RequestContext;
use crate::transport::body::SsrStreamBody;
use crate::transport::cookie::extract_or_mint_signed_client_id;
use crate::transport::response::{
    CONTENT_TYPE_KELVA_RPC, apply_extra_headers, rpc_stream_response, skew_response,
    status_response, status_text_response,
};
use crate::vault::VaultError;

pub const DEFAULT_MAX_RPC_BODY_BYTES: usize = 1024 * 1024;
pub const DEFAULT_RPC_BODY_TIMEOUT_SECS: u64 = 15;

pub fn consume_rpc_budget(budget: &mut usize, cost: usize) -> Result<(), RpcDispatchError> {
    if *budget < cost {
        return Err(RpcDispatchError::BadRequest(
            "RPC decode budget exceeded".to_owned(),
        ));
    }
    *budget -= cost;
    Ok(())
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
    if !has_kelva_rpc_content_type(req.headers()) {
        return status_response(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    let client = extract_or_mint_signed_client_id(req.headers(), config.secure_cookie, &codec);
    let headers = req.headers().clone();
    let uri = req.uri().clone();

    let Ok(collect_res) = tokio::time::timeout(
        config.body_timeout,
        Limited::new(req.into_body(), config.max_body_bytes).collect(),
    )
    .await
    else {
        return status_response(StatusCode::REQUEST_TIMEOUT);
    };

    let collected = match collect_res {
        Ok(collected) => collected,
        Err(err) => {
            if err.is::<LengthLimitError>() {
                return status_response(StatusCode::PAYLOAD_TOO_LARGE);
            }
            return status_response(StatusCode::BAD_REQUEST);
        }
    };

    let body_bytes = collected.to_bytes();
    let Ok(rpc) = RpcRequest::parse(&body_bytes) else {
        return status_response(StatusCode::BAD_REQUEST);
    };

    if rpc.build_hash() != config.expected_build_hash {
        return skew_response();
    }

    let mut req_ctx = RequestContext::new(headers, uri, client.actor_hash, codec);
    match handler(rpc, &mut req_ctx).await {
        Ok(kbp) => {
            let frame = kbp.into_bytes();
            let mut resp = rpc_stream_response(&frame, client.set_cookie);
            apply_extra_headers(resp.headers_mut(), req_ctx.take_response_headers());
            resp
        }
        Err(err) => {
            let mut resp = error_to_response(&err);
            if let Some(cookie) = client.set_cookie {
                resp.headers_mut().append(header::SET_COOKIE, cookie);
            }
            apply_extra_headers(resp.headers_mut(), req_ctx.take_response_headers());
            resp
        }
    }
}

fn has_kelva_rpc_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|val| val.to_str().ok())
        .and_then(|val| val.split(';').next())
        .is_some_and(|media_type| {
            media_type
                .trim()
                .eq_ignore_ascii_case(CONTENT_TYPE_KELVA_RPC)
        })
}

fn error_to_response(err: &RpcDispatchError) -> Response<SsrStreamBody> {
    match err {
        RpcDispatchError::BadRequest(msg) => {
            if msg.is_empty() {
                status_response(StatusCode::BAD_REQUEST)
            } else {
                status_text_response(StatusCode::BAD_REQUEST, msg.clone())
            }
        }
        RpcDispatchError::Unauthorized => status_response(StatusCode::UNAUTHORIZED),
        RpcDispatchError::Forbidden => status_response(StatusCode::FORBIDDEN),
        RpcDispatchError::NotFound => status_response(StatusCode::NOT_FOUND),
        RpcDispatchError::Conflict(msg) => {
            if msg.is_empty() {
                status_response(StatusCode::CONFLICT)
            } else {
                status_text_response(StatusCode::CONFLICT, msg.clone())
            }
        }
        RpcDispatchError::Http { status, message } => {
            if status.is_server_error() || message.is_empty() {
                status_response(*status)
            } else {
                status_text_response(*status, message.clone())
            }
        }
        RpcDispatchError::Internal(_) => status_response(StatusCode::INTERNAL_SERVER_ERROR),
    }
}
