#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod error;
mod host;
mod service;

pub use error::{FailureKind, HostError, ServiceFailure};
pub use host::{DEFAULT_SHUTDOWN_TIMEOUT, ServiceHost};
pub use service::{BoxError, Service};
pub use tokio_util::sync::CancellationToken;
