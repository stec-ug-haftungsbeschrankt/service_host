# `service_host`

Host multiple independent services within a single binary, similar to the
.NET hosting model. Built on [Tokio](https://tokio.rs).

- Services run concurrently and stop together
- Graceful shutdown on Ctrl+C / SIGINT and SIGTERM
- A failing or panicking service shuts down the others and is reported
- Services that do not stop in time are aborted
- No `unsafe` code

## Installation

```toml
[dependencies]
service_host = { git = "https://github.com/stec-ug-haftungsbeschrankt/service_host" }
tokio = { version = "1", features = ["macros", "rt-multi-thread", "time"] }
```

Requires Rust 1.85 or newer.

## Usage

```rust,no_run
use std::time::Duration;
use service_host::{BoxError, CancellationToken, Service, ServiceHost};

struct Heartbeat;

impl Service for Heartbeat {
    async fn run(self, shutdown: CancellationToken) -> Result<(), BoxError> {
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return Ok(()),
                _ = ticker.tick() => println!("alive"),
            }
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), BoxError> {
    ServiceHost::new()
        .add_service("heartbeat", Heartbeat)
        .add_fn("worker", |shutdown| async move {
            shutdown.cancelled().await;
            Ok(())
        })
        .run()
        .await?;
    Ok(())
}
```

A complete program with logging is in `examples/basic.rs`.

## Lifecycle

| Event | Effect |
|---|---|
| Service returns `Ok(())` | Only that service ends |
| Service returns `Err` or panics | All others are asked to stop; `run` returns `HostError` |
| Ctrl+C, SIGTERM (`run` only) | All services are asked to stop |
| `shutdown_token().cancel()` | All services are asked to stop |
| Shutdown timeout expires (default 30 s) | Remaining services are aborted and listed in `HostError::timed_out`; `run` waits up to 1 s for them to end |
| All services have ended | `run` returns |

Use `run_until(future)` instead of `run()` to control shutdown yourself
without installing signal handlers.

## Writing well-behaved services

- Never block the thread. Use `tokio::time::sleep`, not `std::thread::sleep`;
  move blocking work to `tokio::task::spawn_blocking`. A blocking service
  cannot be aborted and is left running, and work started with `spawn_blocking` keeps running
  after an abort.
- Watch the `CancellationToken` in every long-running loop.
- Tasks you spawn yourself are not tracked by the host.
- With `panic = "abort"`, a panic ends the process and cannot be reported.
- This is not suited for hard real-time loops.

## Logging

The crate logs through the [`log`](https://docs.rs/log) facade. Pick any
logger implementation in your binary.

## Migrating from 0.2

| 0.2 | 0.3 |
|---|---|
| `WorkerService` + `#[async_trait]` | `Service` |
| `init_lifecycle`, `handle_lifecycle_events` | `CancellationToken` passed to `run` |
| `add_worker(Box::new(w))` | `add_service("name", w)` |
| `run()` then `wait_for_worker_exit().await` | `run().await?` |
| `trigger_lifecycle_event(&Cancel)` | `shutdown_token().cancel()` |

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo llvm-cov   # cargo install cargo-llvm-cov
```

## License

MIT
