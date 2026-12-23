use std::io;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Io(#[from] io::Error),

    /// The socket closed after the command was sent but before its reply
    /// arrived. The telescope may or may not have acted on it.
    #[error("connection lost while waiting for the reply to `{method}`: {reason}")]
    ConnectionLost { method: String, reason: String },

    /// [`crate::Seestar::close`] was called.
    #[error("the connection was closed")]
    Closed,

    #[error("no reply to `{0}` in time")]
    Timeout(String),

    /// The telescope answered with a non-zero code.
    #[error("telescope rejected `{method}`: {message} (code {code})")]
    Command { method: String, code: i64, message: String },

    /// Firmware 7.18+ wants a signed challenge and no key was configured.
    #[error("this firmware requires authentication, but no signing key was found (looked at SEESTAR_KEY_PATH, ./seestar.pem and ~/.seestarpy/seestar.pem)")]
    KeyRequired,

    #[error("authentication failed: {0}")]
    Auth(String),

    #[error("bad signing key: {0}")]
    Key(String),

    /// An encrypted record could not be opened (firmware 10.03+).
    #[error("secure channel error: {0}")]
    SecureChannel(String),

    #[error("unexpected data from the telescope: {0}")]
    Protocol(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("no image available: {0}")]
    NoImage(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("HTTP error: {0}")]
    Http(String),
}

impl Error {
    /// The firmware's error code, for [`Error::Command`].
    pub fn code(&self) -> Option<i64> {
        match self {
            Error::Command { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// True when the firmware does not know the method (code 103).
    pub fn is_unsupported(&self) -> bool {
        self.code() == Some(103)
    }
}

pub(crate) fn invalid(msg: impl Into<String>) -> Error {
    Error::InvalidArgument(msg.into())
}
