use std::fmt;

use crate::BoxError;

/// Why a service failed.
#[derive(Debug)]
pub enum FailureKind {
    /// The service returned an error.
    Error(BoxError),
    /// The service panicked. Contains the panic message.
    Panic(String),
}

/// A single failed service.
#[derive(Debug)]
pub struct ServiceFailure {
    /// Name under which the service was registered.
    pub service: String,
    /// What went wrong.
    pub kind: FailureKind,
}

impl fmt::Display for ServiceFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            FailureKind::Error(e) => write!(f, "service '{}' failed: {e}", self.service),
            FailureKind::Panic(m) => write!(f, "service '{}' panicked: {m}", self.service),
        }
    }
}

/// Returned by [`ServiceHost::run`](crate::ServiceHost::run) if the host did
/// not stop cleanly.
#[derive(Debug)]
pub struct HostError {
    /// Services that returned an error or panicked, in the order they stopped.
    pub failures: Vec<ServiceFailure>,
    /// Services that had to be aborted after the shutdown timeout, sorted by name.
    pub timed_out: Vec<String>,
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<String> = self.failures.iter().map(ToString::to_string).collect();
        if !self.timed_out.is_empty() {
            parts.push(format!(
                "shutdown timed out for: {}",
                self.timed_out.join(", ")
            ));
        }
        f.write_str(&parts.join("; "))
    }
}

impl std::error::Error for HostError {
    /// The error of the first service that returned one.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.failures
            .iter()
            .find_map(|failure| match &failure.kind {
                FailureKind::Error(e) => Some(e.as_ref() as &(dyn std::error::Error + 'static)),
                FailureKind::Panic(_) => None,
            })
    }
}
