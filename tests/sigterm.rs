//! Signals affect the whole process, so each one has its own test binary.
#![cfg(unix)]

use std::process::Command;

use service_host::ServiceHost;

#[tokio::test]
async fn sigterm_shuts_the_host_down() {
    let _ = simple_logger::SimpleLogger::new().init();
    let result = ServiceHost::new()
        .add_fn("signaller", |token| async move {
            let pid = std::process::id().to_string();
            let status = Command::new("kill").args(["-s", "TERM", &pid]).status()?;
            assert!(status.success());
            token.cancelled().await;
            Ok(())
        })
        .run()
        .await;
    assert!(result.is_ok());
}
