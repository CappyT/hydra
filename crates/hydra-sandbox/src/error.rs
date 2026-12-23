use std::fmt;

/// Why a launch was refused or did not start. The text is for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxError {
    /// A protection cannot be set up. The program never ran, and no other
    /// runtime may be tried instead.
    Refused(String),
    /// The program itself could not be started.
    Start(String),
}

impl SandboxError {
    pub(crate) fn refused(message: impl Into<String>) -> Self {
        Self::Refused(message.into())
    }

    pub fn is_refusal(&self) -> bool {
        matches!(self, Self::Refused(_))
    }
}

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(message) | Self::Start(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for SandboxError {}

pub type Result<T> = std::result::Result<T, SandboxError>;
