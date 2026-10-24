use std::fmt;

#[derive(Debug)]
pub enum TransportError {
    Connection(String),
    Http { status: u16, details: String },
    Protocol(String),
    Configuration(String),
    Unsupported(String),
}

impl TransportError {
    pub fn is_conflict(&self) -> bool {
        matches!(self, Self::Http { status: 409, .. })
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Http { status: 404, .. })
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Connection(_) => true,
            Self::Http { status, .. } => {
                *status >= 500 || matches!(status, 408 | 429)
            }
            _ => false,
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection(message) => {
                write!(formatter, "connection failed: {message}")
            }
            Self::Http { status, details } => {
                write!(formatter, "HTTP {status}: {details}")
            }
            Self::Protocol(message) => {
                write!(formatter, "invalid broker response: {message}")
            }
            Self::Configuration(message) => {
                write!(formatter, "invalid transport configuration: {message}")
            }
            Self::Unsupported(message) => write!(formatter, "{message}"),
        }
    }
}

impl std::error::Error for TransportError {}
