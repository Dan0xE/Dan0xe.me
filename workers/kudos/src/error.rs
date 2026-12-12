use thiserror::Error;
use worker::{console_error, Response, Result};

pub type ApiResult<T> = std::result::Result<T, ApiError>;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("invalid post id")]
    InvalidPostId,

    #[error("forbidden origin")]
    ForbiddenOrigin,

    #[error("unknown post")]
    UnknownPost,

    #[error(transparent)]
    Worker(#[from] worker::Error),
}

impl ApiError {
    pub fn into_response(self) -> Result<Response> {
        let (status, msg) = match &self {
            Self::InvalidPostId => (400, self.to_string()),
            Self::ForbiddenOrigin => (403, self.to_string()),
            Self::UnknownPost => (404, self.to_string()),
            Self::Worker(err) => {
                console_error!("kudos worker error: {err}");
                (500, "internal error".to_string())
            }
        };

        let body = serde_json::json!({ "error": msg });
        Ok(Response::from_json(&body)?.with_status(status))
    }
}
