//! Communication between compute providers and brokers.
//!
//! Applications depend on `ProviderTransport`; each adapter owns its
//! wire protocol.

pub mod connection;
pub mod error;
pub mod http_polling;
pub mod websocket;

pub use connection::{
    ProviderTransport, TransportInfo, TransportKind, connect,
};
pub use error::TransportError;
