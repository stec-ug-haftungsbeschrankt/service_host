use std::error::Error;
use std::future::{pending, ready};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use service_host::{
    BoxError, CancellationToken, DEFAULT_SHUTDOWN_TIMEOUT, FailureKind, ServiceHost,
};
use simple_logger::SimpleLogger;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep};

/// Enables logging so that the log statements are exercised too.
fn init_log() {
    let _ = SimpleLogger::new().init();
}

async fn wait_for_shutdown(token: CancellationToken) -> Result<(), BoxError> {
    token.cancelled().await;
    Ok(())
}

struct Ticker {
    ticks: mpsc::UnboundedSender<()>,
    stopped: Arc<AtomicBool>,
}

impl service_host::Service for Ticker {
    async fn run(self, shutdown: CancellationToken) -> Result<(), BoxError> {
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = sleep(Duration::from_secs(1)) => { let _ = self.ticks.send(()); }
            }
        }
        self.stopped.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn services_really_run_and_stop() {
    init_log();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let stopped = Arc::new(AtomicBool::new(false));
    let ticker = Ticker {
        ticks: tx,
        stopped: stopped.clone(),
    };

    let result = ServiceHost::new()
        .add_service("ticker", ticker)
        .run_until(async move {
            for _ in 0..3 {
                rx.recv().await.expect("tick");
            }
        })
        .await;

    assert!(result.is_ok());
    assert!(stopped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn empty_host_returns_immediately() {
    assert!(ServiceHost::default().run_until(pending()).await.is_ok());
}

#[tokio::test]
async fn host_returns_when_all_services_are_done() {
    let result = ServiceHost::new()
        .add_fn("a", |_| async { Ok(()) })
        .add_fn("b", |_| async { Ok(()) })
        .run_until(pending())
        .await;
    assert!(result.is_ok());
}

#[tokio::test(start_paused = true)]
async fn finished_service_does_not_stop_the_others() {
    let start = Instant::now();
    let result = ServiceHost::new()
        .add_fn("short", |_| async { Ok(()) })
        .add_fn("long", wait_for_shutdown)
        .run_until(sleep(Duration::from_secs(5)))
        .await;
    assert!(result.is_ok());
    assert!(start.elapsed() >= Duration::from_secs(5));
}

#[tokio::test]
async fn shutdown_token_stops_the_host() {
    let host = ServiceHost::new().add_fn("waiter", wait_for_shutdown);
    host.shutdown_token().cancel();
    assert!(host.run_until(pending()).await.is_ok());
}

#[tokio::test]
async fn service_cannot_stop_the_host_via_its_own_token() {
    let (tx, rx) = oneshot::channel();
    let other_cancelled = Arc::new(AtomicBool::new(false));
    let seen = other_cancelled.clone();

    let result = ServiceHost::new()
        .add_fn("selfish", |token| async move {
            token.cancel();
            let _ = tx.send(());
            Ok(())
        })
        .add_fn("other", |token| async move {
            let _ = rx.await;
            seen.store(token.is_cancelled(), Ordering::SeqCst);
            Ok(())
        })
        .run_until(pending())
        .await;

    assert!(result.is_ok());
    assert!(!other_cancelled.load(Ordering::SeqCst));
}

#[tokio::test]
async fn error_shuts_down_other_services() {
    init_log();
    let err = ServiceHost::new()
        .add_fn("waiter", wait_for_shutdown)
        .add_fn("broken", |_| async { Err("boom".into()) })
        .run_until(pending())
        .await
        .unwrap_err();

    assert_eq!(err.to_string(), "service 'broken' failed: boom");
    assert_eq!(err.source().expect("source").to_string(), "boom");
    assert!(err.timed_out.is_empty());
}

#[tokio::test]
async fn panic_is_reported() {
    let err = ServiceHost::new()
        .add_fn("waiter", wait_for_shutdown)
        .add_fn("panicky", |_| async { panic!("kaputt {}", 7) })
        .run_until(pending())
        .await
        .unwrap_err();

    assert_eq!(err.failures.len(), 1);
    assert!(matches!(&err.failures[0].kind, FailureKind::Panic(m) if m == "kaputt 7"));
    assert_eq!(err.to_string(), "service 'panicky' panicked: kaputt 7");
    assert!(err.source().is_none());
}

#[tokio::test]
async fn all_failures_are_collected() {
    let err = ServiceHost::new()
        .add_fn("first", |_| async { Err("one".into()) })
        .add_fn("second", |token| async move {
            token.cancelled().await;
            Err("two".into())
        })
        .run_until(pending())
        .await
        .unwrap_err();

    assert_eq!(
        err.to_string(),
        "service 'first' failed: one; service 'second' failed: two"
    );
}

#[tokio::test(start_paused = true)]
async fn stuck_services_are_aborted_after_timeout() {
    init_log();
    struct Guard(Arc<AtomicUsize>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(AtomicUsize::new(0));
    let mut host = ServiceHost::new().shutdown_timeout(Duration::from_secs(2));
    for name in ["b", "a"] {
        let guard = Guard(dropped.clone());
        host = host.add_fn(name, |_| async move {
            let _guard = guard;
            pending().await
        });
    }

    let start = Instant::now();
    let err = host.run_until(ready(())).await.unwrap_err();

    assert!(start.elapsed() >= Duration::from_secs(2));
    assert_eq!(err.timed_out, ["a", "b"]);
    assert_eq!(err.to_string(), "shutdown timed out for: a, b");
    assert!(err.source().is_none());
    // The aborted services are gone by the time `run_until` returns.
    assert_eq!(dropped.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn default_timeout_applies() {
    let start = Instant::now();
    let result = ServiceHost::new()
        .add_fn("stuck", |_| pending())
        .run_until(ready(()))
        .await;
    assert!(result.is_err());
    assert!(start.elapsed() >= DEFAULT_SHUTDOWN_TIMEOUT);
}

#[tokio::test]
async fn dropping_the_host_future_aborts_services() {
    let (tx, mut rx) = mpsc::channel::<()>(1);
    let (started_tx, started_rx) = oneshot::channel();
    let host = ServiceHost::new().add_fn("holder", |_| async move {
        let _keep = tx;
        let _ = started_tx.send(());
        pending().await
    });

    tokio::select! {
        _ = host.run_until(pending()) => panic!("host must not finish"),
        _ = started_rx => {}
    }

    // The sender is dropped only if the task was aborted.
    assert!(rx.recv().await.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocking_service_does_not_hang_the_host() {
    let (started_tx, started_rx) = oneshot::channel();
    let start = std::time::Instant::now();
    let err = ServiceHost::new()
        .shutdown_timeout(Duration::from_millis(10))
        .add_fn("blocker", |_| async move {
            let _ = started_tx.send(());
            std::thread::sleep(Duration::from_secs(3));
            Ok(())
        })
        .run_until(async {
            let _ = started_rx.await;
        })
        .await
        .unwrap_err();

    assert_eq!(err.timed_out, ["blocker"]);
    assert!(start.elapsed() < Duration::from_millis(2500));
}

#[tokio::test(start_paused = true)]
async fn panic_while_being_aborted_is_reported() {
    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("drop failed");
        }
    }
    let err = ServiceHost::new()
        .add_fn("fragile", |_| async {
            let _guard = PanicOnDrop;
            pending().await
        })
        .run_until(ready(()))
        .await
        .unwrap_err();

    assert_eq!(err.to_string(), "service 'fragile' panicked: drop failed");
}
