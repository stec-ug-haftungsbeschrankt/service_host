use std::any::Any;
use std::collections::HashMap;
use std::future::{Future, pending};
use std::pin::Pin;
use std::time::Duration;

use log::{error, info};
use tokio::task::{Id, JoinError, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

use crate::{BoxError, FailureKind, HostError, Service, ServiceFailure};

/// Time services get to stop after shutdown has been requested.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

/// Time aborted services get to actually end. Only a service that blocks its
/// thread takes this long.
const ABORT_GRACE: Duration = Duration::from_secs(1);

type ServiceResult = Result<(Id, Result<(), BoxError>), JoinError>;
type ServiceFuture = Pin<Box<dyn Future<Output = Result<(), BoxError>> + Send>>;
type Starter = Box<dyn FnOnce(CancellationToken) -> ServiceFuture + Send>;

/// Runs several services concurrently and shuts them down together.
///
/// Services are started by [`run`](Self::run) or
/// [`run_until`](Self::run_until), not when they are added.
pub struct ServiceHost {
    services: Vec<(String, Starter)>,
    shutdown: CancellationToken,
    shutdown_timeout: Duration,
}

impl Default for ServiceHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ServiceHost {
    /// Creates an empty host.
    #[must_use]
    pub fn new() -> Self {
        Self {
            services: Vec::new(),
            shutdown: CancellationToken::new(),
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
        }
    }

    /// Sets how long services may take to stop before they are aborted.
    #[must_use]
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// Returns a token that shuts the host down when cancelled.
    #[must_use]
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// Registers a service. The name shows up in logs and errors.
    #[must_use]
    pub fn add_service<S: Service>(mut self, name: impl Into<String>, service: S) -> Self {
        let start: Starter = Box::new(move |token| Box::pin(service.run(token)));
        self.services.push((name.into(), start));
        self
    }

    /// Registers an async closure as a service.
    #[must_use]
    pub fn add_fn<F, Fut>(mut self, name: impl Into<String>, f: F) -> Self
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), BoxError>> + Send + 'static,
    {
        let start: Starter = Box::new(move |token| Box::pin(f(token)));
        self.services.push((name.into(), start));
        self
    }

    /// Runs all services until they have finished or the process receives
    /// Ctrl+C (SIGINT) or, on Unix, SIGTERM.
    ///
    /// Tokio keeps its signal handlers installed for the rest of the process,
    /// so these signals no longer terminate it by default afterwards.
    ///
    /// # Errors
    ///
    /// See [`run_until`](Self::run_until).
    ///
    /// # Panics
    ///
    /// Panics if the signal handlers cannot be installed, or if called outside
    /// a Tokio runtime with I/O and time enabled.
    pub async fn run(self) -> Result<(), HostError> {
        let signal = termination_signal();
        self.run_until(signal).await
    }

    /// Runs all services until they have finished or `stop` completes. Does
    /// not install any signal handlers.
    ///
    /// Shutdown is requested when `stop` completes, the
    /// [`shutdown_token`](Self::shutdown_token) is cancelled, or a service
    /// fails. Services still running after the shutdown timeout are aborted,
    /// and this method waits for them to end. Aborting only takes effect at the
    /// next `.await`, so a service that blocks its thread cannot be stopped:
    /// after one more second it is left behind and reported as timed out.
    ///
    /// Dropping the returned future aborts all services.
    ///
    /// # Errors
    ///
    /// Returns [`HostError`] if any service failed or did not stop in time.
    ///
    /// # Panics
    ///
    /// Panics if called outside a Tokio runtime with time enabled.
    #[allow(clippy::missing_panics_doc)] // the internal `expect` cannot fail
    pub async fn run_until(self, stop: impl Future<Output = ()>) -> Result<(), HostError> {
        let Self {
            services,
            shutdown,
            shutdown_timeout,
        } = self;

        let mut tasks = JoinSet::new();
        let mut names: HashMap<Id, String> = HashMap::new();
        for (name, start) in services {
            info!("Starting service '{name}'");
            let token = shutdown.child_token();
            let handle = tasks.spawn(async move { start(token).await });
            names.insert(handle.id(), name);
        }

        let mut failures = Vec::new();
        let mut timed_out = Vec::new();
        let mut deadline: Option<Instant> = None;
        tokio::pin!(stop);

        while !tasks.is_empty() {
            tokio::select! {
                () = &mut stop, if !shutdown.is_cancelled() => shutdown.cancel(),
                () = shutdown.cancelled(), if deadline.is_none() => {
                    info!("Shutting down");
                    deadline = Some(Instant::now() + shutdown_timeout);
                }
                () = wait_until(deadline) => {
                    timed_out = abort_remaining(&mut tasks, &mut names, &mut failures).await;
                    if !timed_out.is_empty() {
                        error!("Shutdown timed out for: {}", timed_out.join(", "));
                    }
                    break;
                }
                Some(joined) = tasks.join_next_with_id() => {
                    if record(joined, &mut names, &mut failures) {
                        shutdown.cancel();
                    }
                }
            }
        }

        if failures.is_empty() && timed_out.is_empty() {
            Ok(())
        } else {
            Err(HostError {
                failures,
                timed_out,
            })
        }
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => pending().await,
    }
}

/// Handles the end of one service. Returns `true` if it failed.
///
/// A cancelled task was aborted by the host: it is not a failure, and its name
/// stays in `names`.
fn record(
    joined: ServiceResult,
    names: &mut HashMap<Id, String>,
    failures: &mut Vec<ServiceFailure>,
) -> bool {
    let (id, result) = match joined {
        Ok((id, result)) => (id, result.map_err(FailureKind::Error)),
        Err(e) if e.is_cancelled() => return false,
        Err(e) => (e.id(), Err(panic_kind(e))),
    };
    let service = names.remove(&id).expect("every task has a name");
    match result {
        Ok(()) => {
            info!("Service '{service}' stopped");
            false
        }
        Err(kind) => {
            let failure = ServiceFailure { service, kind };
            error!("{failure}");
            failures.push(failure);
            true
        }
    }
}

/// Aborts all tasks and waits for them to end. Services that had already
/// finished keep their result. Returns the sorted names of those that had to be
/// aborted or did not end within [`ABORT_GRACE`].
async fn abort_remaining(
    tasks: &mut JoinSet<Result<(), BoxError>>,
    names: &mut HashMap<Id, String>,
    failures: &mut Vec<ServiceFailure>,
) -> Vec<String> {
    tasks.abort_all();
    let drain = async {
        while let Some(joined) = tasks.join_next_with_id().await {
            record(joined, names, failures);
        }
    };
    if timeout(ABORT_GRACE, drain).await.is_err() {
        error!("Some services could not be aborted");
    }
    let mut remaining: Vec<String> = names.drain().map(|(_, name)| name).collect();
    remaining.sort();
    remaining
}

fn panic_kind(error: JoinError) -> FailureKind {
    FailureKind::Panic(panic_message(error.into_panic()))
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => payload
            .downcast_ref::<&str>()
            .map_or_else(|| "unknown panic".to_owned(), |m| (*m).to_owned()),
    }
}

/// Installs the handlers immediately, so that no signal is lost between the
/// start of the services and the first poll of the returned future.
#[cfg(unix)]
fn termination_signal() -> impl Future<Output = ()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt()).expect("cannot install SIGINT handler");
    let mut terminate = signal(SignalKind::terminate()).expect("cannot install SIGTERM handler");
    async move {
        tokio::select! {
            _ = interrupt.recv() => info!("Received SIGINT"),
            _ = terminate.recv() => info!("Received SIGTERM"),
        }
    }
}

#[cfg(windows)]
fn termination_signal() -> impl Future<Output = ()> {
    let mut ctrl_c = tokio::signal::windows::ctrl_c().expect("cannot install Ctrl+C handler");
    async move {
        ctrl_c.recv().await;
        info!("Received Ctrl+C");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_messages_of_all_payload_types() {
        assert_eq!(panic_message(Box::new(String::from("owned"))), "owned");
        assert_eq!(panic_message(Box::new("static")), "static");
        assert_eq!(panic_message(Box::new(42_u8)), "unknown panic");
    }

    /// The situation in which services finish just as the timeout expires:
    /// they are done, but the host has not collected their results yet.
    #[tokio::test]
    async fn results_of_finished_services_survive_the_abort() {
        let mut tasks = JoinSet::new();
        let mut names = HashMap::new();
        let failed = tasks.spawn(async { Err("late".into()) });
        let succeeded = tasks.spawn(async { Ok(()) });
        let stuck = tasks.spawn(pending());
        names.insert(failed.id(), "failed".to_owned());
        names.insert(succeeded.id(), "succeeded".to_owned());
        names.insert(stuck.id(), "stuck".to_owned());
        while !(failed.is_finished() && succeeded.is_finished()) {
            tokio::task::yield_now().await;
        }

        let mut failures = Vec::new();
        let timed_out = abort_remaining(&mut tasks, &mut names, &mut failures).await;

        assert_eq!(timed_out, ["stuck"]);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].to_string(), "service 'failed' failed: late");
    }
}
