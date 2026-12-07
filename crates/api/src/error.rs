//! Error type of the API crate.

/// Everything that can go wrong talking to YouTube Music or yt-dlp.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// Transport-level failure (DNS, TLS, timeout, connection reset...).
    #[error("network error: {0}")]
    Http(String),
    /// The server answered with a non-success HTTP status.
    #[error("server returned HTTP {0}")]
    Status(u16),
    /// The response did not have the expected shape.
    #[error("could not parse response: {0}")]
    Parse(String),
    /// The call needs a signed-in cookie but none was configured.
    #[error("this action requires signing in")]
    NotAuthenticated,
    /// A cookie is configured but YouTube answered as if signed out: the
    /// session expired or was revoked, so the user must sign in again.
    #[error("session expired; sign in again")]
    SessionExpired,
    /// The server accepted the request but reported a failure (e.g. a playlist edit).
    #[error("request rejected: {0}")]
    Rejected(String),
    /// Invalid argument supplied by the caller.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// `yt-dlp` is not configured and not on `PATH`.
    #[error("yt-dlp was not found; install it or set its path")]
    YtDlpMissing,
    /// `yt-dlp` ran but failed or produced unusable output.
    #[error("yt-dlp failed: {0}")]
    YtDlp(String),
}

impl From<ureq::Error> for ApiError {
    fn from(e: ureq::Error) -> Self {
        match e {
            ureq::Error::StatusCode(c) => ApiError::Status(c),
            other => ApiError::Http(other.to_string()),
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        ApiError::Parse(e.to_string())
    }
}
