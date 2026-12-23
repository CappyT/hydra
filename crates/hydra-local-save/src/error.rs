use std::{fmt, io};

use hydra_sandbox::SandboxError;

#[derive(Debug)]
pub enum Error {
    /// A completed scan found no save file, so there is nothing to back up.
    NoSaves,
    /// The backup, its metadata or a path in it is not acceptable.
    Refused(String),
    /// rclone ended with a failure. `code` is `None` when a signal ended it.
    Rclone {
        code: Option<i32>,
        message: String,
    },
    Sandbox(SandboxError),
    Io(io::Error),
}

impl Error {
    pub(crate) fn refused(message: impl Into<String>) -> Self {
        Self::Refused(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSaves => f.write_str("No save files found"),
            Self::Refused(message) => f.write_str(message),
            Self::Rclone { message, .. } => write!(f, "rclone failed: {message}"),
            Self::Sandbox(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Io(error.into())
    }
}

impl From<SandboxError> for Error {
    fn from(error: SandboxError) -> Self {
        Self::Sandbox(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
