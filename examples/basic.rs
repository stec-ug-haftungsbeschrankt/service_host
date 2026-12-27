//! Run with `cargo run --example basic`, stop with Ctrl+C.

use std::time::Duration;

use service_host::{BoxError, CancellationToken, Service, ServiceHost};
use simple_logger::SimpleLogger;

struct Heartbeat {
    every: Duration,
}

impl Service for Heartbeat {
    async fn run(self, shutdown: CancellationToken) -> Result<(), BoxError> {
        let mut ticker = tokio::time::interval(self.every);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return Ok(()),
                _ = ticker.tick() => log::info!("alive"),
            }
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), BoxError> {
    SimpleLogger::new().init()?;

    ServiceHost::new()
        .shutdown_timeout(Duration::from_secs(10))
        .add_service(
            "heartbeat",
            Heartbeat {
                every: Duration::from_secs(1),
            },
        )
        .add_fn("startup-task", |_shutdown| async {
            log::info!("one-off work done");
            Ok(())
        })
        .run()
        .await?;
    Ok(())
}
