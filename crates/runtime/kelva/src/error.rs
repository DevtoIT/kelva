use std::fmt;
use std::io;

use http::StatusCode;
use kelva_kbp::HandleError;

use crate::ssr::SsrHandleError;
use crate::transport::RpcDispatchError;
use crate::vault::VaultError;

#[derive(Debug)]
pub struct Error {
    status: StatusCode,
    message: String,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn with_status(status: StatusCode, msg: impl Into<String>) -> Self {
        Self {
            status,
            message: msg.into(),
            source: None,
        }
    }

    pub fn with_source(
        status: StatusCode,
        msg: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self {
            status,
            message: msg.into(),
            source: Some(Box::new(source)),
        }
    }

    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::with_status(StatusCode::BAD_REQUEST, msg)
    }

    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::with_status(StatusCode::UNAUTHORIZED, msg)
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::with_status(StatusCode::FORBIDDEN, msg)
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::with_status(StatusCode::NOT_FOUND, msg)
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::with_status(StatusCode::INTERNAL_SERVER_ERROR, msg)
    }

    pub fn internal_with_source(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::with_source(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            source,
        )
    }

    pub const fn status(&self) -> StatusCode {
        self.status
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn public_message(&self) -> &str {
        if self.status.is_server_error() {
            self.status
                .canonical_reason()
                .unwrap_or("Internal Server Error")
        } else {
            &self.message
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.message.is_empty() {
            write!(f, "{}", self.status)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|err| err as &(dyn std::error::Error + 'static))
    }
}

impl From<StatusCode> for Error {
    fn from(status: StatusCode) -> Self {
        Self::with_status(status, status.canonical_reason().unwrap_or("Error"))
    }
}

impl From<HandleError> for Error {
    fn from(err: HandleError) -> Self {
        match err {
            HandleError::UnknownKeyId(_)
            | HandleError::Expired { .. }
            | HandleError::AuthenticationFailed => {
                Self::with_source(StatusCode::UNAUTHORIZED, "Unauthorized", err)
            }
            HandleError::InvalidLength
            | HandleError::InvalidFormat
            | HandleError::SchemaMismatch { .. } => {
                Self::with_source(StatusCode::BAD_REQUEST, "Bad Request", err)
            }
            HandleError::RngFailed => Self::internal_with_source(err),
        }
    }
}

impl From<SsrHandleError> for Error {
    fn from(err: SsrHandleError) -> Self {
        match err {
            SsrHandleError::MissingCodec => Self::internal_with_source(err),
            SsrHandleError::Codec(h) => Self::from(h),
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::internal_with_source(err)
    }
}

impl From<VaultError> for Error {
    fn from(err: VaultError) -> Self {
        match err {
            VaultError::Handle(h) => Self::from(h),
            VaultError::MissingCodec | VaultError::LockPoisoned => Self::internal_with_source(err),
            VaultError::WrongNode { .. } => {
                Self::with_source(StatusCode::CONFLICT, "Conflict", err)
            }
            VaultError::NotFound => Self::with_source(StatusCode::NOT_FOUND, "Not Found", err),
            VaultError::Expired { .. } => {
                Self::with_source(StatusCode::UNAUTHORIZED, "Unauthorized", err)
            }
            VaultError::CapacityExceeded => {
                Self::with_source(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable", err)
            }
        }
    }
}

impl From<RpcDispatchError> for Error {
    fn from(err: RpcDispatchError) -> Self {
        match err {
            RpcDispatchError::BadRequest(msg) => Self::bad_request(msg),
            RpcDispatchError::Unauthorized => Self::unauthorized("Unauthorized"),
            RpcDispatchError::Forbidden => Self::forbidden("Forbidden"),
            RpcDispatchError::NotFound => Self::not_found("Not Found"),
            RpcDispatchError::Conflict(msg) => Self::with_status(StatusCode::CONFLICT, msg),
            RpcDispatchError::Http { status, message } => Self::with_status(status, message),
            RpcDispatchError::Internal(msg) => Self::internal(msg),
        }
    }
}

impl From<Error> for RpcDispatchError {
    fn from(err: Error) -> Self {
        match err.status {
            StatusCode::BAD_REQUEST => Self::BadRequest(err.message),
            StatusCode::UNAUTHORIZED => Self::Unauthorized,
            StatusCode::FORBIDDEN => Self::Forbidden,
            StatusCode::NOT_FOUND => Self::NotFound,
            StatusCode::CONFLICT => Self::Conflict(err.message),
            StatusCode::INTERNAL_SERVER_ERROR => Self::Internal(err.message),
            status => Self::Http {
                status,
                message: err.message,
            },
        }
    }
}
