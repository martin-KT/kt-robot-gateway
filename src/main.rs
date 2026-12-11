//! A transport-neutral SDK process: validate, aggregate and relay channel bytes.
mod relay;
mod sdk_runtime;

use anyhow::{bail, Context, Result};
use kt_sdk::{Context as SdkContext, NextStep, Process, ReadMode};
use relay::Relay;
use std::{env, path::PathBuf};

impl Process for Relay {
    fn step(&mut self, ctx: &mut SdkContext<'_>) -> kt_sdk::Result<NextStep> {
        self.tick(ctx).map_err(|e| {
            kt_sdk::Error::new(kt_sdk::ErrorCategory::PayloadDecode, format!("{e:#}"))
        })?;
        Ok(NextStep::Continue)
    }
}

impl Relay {
    fn tick(&mut self, ctx: &mut SdkContext<'_>) -> Result<()> {
        for (input, outputs) in [
            ("vision", &["video", "video_lan"][..]),
            ("metrics_in", &["metrics", "metrics_lan"][..]),
            ("proprioception_in", &["proprioception"][..]),
            ("locomotion", &["locomotion_command", "motor_command"][..]),
        ] {
            // Route membership belongs to the live runtime, not a startup JSON
            // snapshot. The SDK validates declared names before reaching libkt.
            let Some(messages) = optional_route(ctx.read_raw(input, ReadMode::AllAvailable, 0))?
            else {
                continue;
            };
            if messages.is_empty() {
                continue;
            }
            self.begin_batch(input);
            for message in messages {
                self.accept(
                    input,
                    message.source_id().unwrap_or("default"),
                    message.payload(),
                )?;
            }
            if input == "vision" {
                // Logical []ImageSample outputs are source-aware SDK channels.
                // libkt owns collection framing for the selected transport.
                for (source, payload) in &self.video {
                    for output in outputs {
                        optional_route(ctx.write_raw_from(output, source, payload))?;
                    }
                }
            } else {
                let payload = self.output(input)?;
                for output in outputs {
                    optional_route(ctx.write_raw(output, &payload))?;
                }
            }
        }
        optional_route(ctx.write_raw("status", &self.status()?))?;
        Ok(())
    }
}

// KT_STATUS_NOT_FOUND is the existing libkt result for a declared but currently
// unrouted channel. Payload, shape, permission and lifecycle errors remain fatal.
fn optional_route<T>(result: kt_sdk::Result<T>) -> kt_sdk::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.native_status() == Some(6) => Ok(None),
        Err(error) => Err(error),
    }
}

fn paths(args: impl IntoIterator<Item = String>) -> Result<(PathBuf, PathBuf)> {
    let mut args = args.into_iter();
    let mut runtime = env::var_os("KT_RUNTIME")
        .map(PathBuf::from)
        .unwrap_or_else(|| "runtime.json".into());
    let mut package = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--runtime" | "--config" => {
                runtime = args.next().context("--runtime requires a path")?.into()
            }
            "--package" => {
                package = Some(PathBuf::from(
                    args.next().context("--package requires a path")?,
                ))
            }
            "--mode" => {
                let mode = args.next().context("--mode requires live")?;
                if mode != "live" {
                    bail!("only live mode is supported; legacy playback is preserved on legacy/pre-rust-sdk-20261020");
                }
            }
            _ => bail!("unknown argument: {arg}; use --package PATH --runtime PATH"),
        }
    }
    if let Ok(mode) = env::var("KT_GATEWAY_MODE") {
        if mode != "live" {
            bail!("KT_GATEWAY_MODE must be live; legacy playback is not supported");
        }
    }
    let package = package.unwrap_or_else(|| {
        runtime
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("package.ktm.json")
    });
    Ok((package, runtime))
}

#[tokio::main]
async fn main() -> Result<()> {
    let (package, runtime) = paths(env::args().skip(1))?;
    let relay = Relay::default();
    sdk_runtime::run(&package, &runtime, relay, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_route_ignores_only_runtime_unrouted_status() {
        use kt_sdk::{Error, ErrorCategory};
        assert_eq!(optional_route(Ok(41)).unwrap(), Some(41));
        assert_eq!(
            optional_route::<()>(Err(
                Error::new(ErrorCategory::Native, "unrouted").with_native(6, 6)
            ))
            .unwrap(),
            None
        );
        for status in [1, 2, 3, 4, 5, 7, 8, 9] {
            let error = Error::new(ErrorCategory::Native, "failure").with_native(status, status);
            assert_eq!(
                optional_route::<()>(Err(error))
                    .unwrap_err()
                    .native_status(),
                Some(status)
            );
        }
        assert!(
            optional_route::<()>(Err(Error::new(ErrorCategory::PayloadDecode, "bad payload")))
                .is_err()
        );
    }
    #[test]
    fn unsupported_legacy_modes_and_options_reject_before_runtime() {
        for args in [
            vec!["--mode", "playback"],
            vec!["--self-test"],
            vec!["--runtime"],
            vec!["--bad"],
        ] {
            assert!(paths(args.into_iter().map(String::from)).is_err());
        }
    }
}
