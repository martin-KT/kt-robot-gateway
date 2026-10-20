use anyhow::{anyhow, Result};
use kt_sdk::{Process, Runtime};
use std::path::Path;

pub(crate) async fn run<P: Process>(
    package: &Path,
    runtime_path: &Path,
    source: P,
    run_for: Option<std::time::Duration>,
) -> Result<()> {
    // Native Runtime is thread-affine. Construct/run/drop it on one worker;
    // only the SDK's thread-safe CloseHandle crosses to the signal task.
    let package = package.to_owned();
    let runtime_path = runtime_path.to_owned();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let mut task = tokio::task::spawn_blocking(move || -> kt_sdk::Result<()> {
        let mut runtime = Runtime::new(package, runtime_path, source)?;
        let _ = ready_tx.send(runtime.close_handle()?);
        runtime.run()
    });
    let close = match ready_rx.await {
        Ok(close) => close,
        Err(_) => {
            task.await??;
            return Ok(());
        }
    };
    let bounded_close = async {
        match run_for {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        result = &mut task => result.map_err(|error| anyhow!("runtime task failed: {error}"))??,
        signal = shutdown_signal() => {
            signal?;
            close.request_close()?;
            task.await.map_err(|error| anyhow!("runtime task failed: {error}"))??;
        },
        () = bounded_close => {
            close.request_close()?;
            task.await.map_err(|error| anyhow!("runtime task failed: {error}"))??;
        }
    }
    Ok(())
}

async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! { result = tokio::signal::ctrl_c() => result?, _ = terminate.recv() => {} }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await?;
        Ok(())
    }
}
