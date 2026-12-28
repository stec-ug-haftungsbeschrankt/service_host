use std::future::Future;

use tokio_util::sync::CancellationToken;

/// Boxed error type returned by services.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// A long-running unit of work managed by a [`ServiceHost`](crate::ServiceHost).
///
/// ```
/// use std::time::Duration;
/// use service_host::{BoxError, CancellationToken, Service};
///
/// struct Heartbeat;
///
/// impl Service for Heartbeat {
///     async fn run(self, shutdown: CancellationToken) -> Result<(), BoxError> {
///         let mut ticker = tokio::time::interval(Duration::from_secs(1));
///         loop {
///             tokio::select! {
///                 _ = shutdown.cancelled() => return Ok(()),
///                 _ = ticker.tick() => println!("alive"),
///             }
///         }
///     }
/// }
/// ```
pub trait Service: Send + 'static {
    /// Runs the service until it is finished or `shutdown` is cancelled.
    ///
    /// Returning `Ok(())` ends only this service. Returning an error (or
    /// panicking) makes the host shut down all other services.
    ///
    /// The future must not block its thread: use `tokio::time::sleep` instead
    /// of `std::thread::sleep`, and `tokio::task::spawn_blocking` for blocking
    /// work.
    fn run(self, shutdown: CancellationToken) -> impl Future<Output = Result<(), BoxError>> + Send;
}
