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
            if !self.channels.contains(input) {
                continue;
            }
            // Read owned SDK messages; payload/source metadata remain callback-independent.
            let messages = ctx.read_raw(input, ReadMode::AllAvailable, 0)?;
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
                        if self.channels.contains(*output) {
                            ctx.write_raw_from(output, source, payload)?;
                        }
                    }
                }
            } else {
                let payload = self.output(input)?;
                for output in outputs {
                    if self.channels.contains(*output) {
                        ctx.write_raw(output, &payload)?;
                    }
                }
            }
        }
        if self.channels.contains("status") {
            ctx.write_raw("status", &self.status()?)?;
        }
        Ok(())
    }
}

// The supplied runtime owns route selection. Optional package ports need not
// be routed; never invent transports just to satisfy an unused relay branch.
fn configured_relay(runtime: &std::path::Path) -> Result<Relay> {
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(runtime)?)?;
    let transports = doc["transport"]
        .as_object()
        .context("runtime transport must be an object")?;
    let mut relay = Relay::default();
    for transport in transports.values() {
        if let Some(routes) = transport.get("routes") {
            relay.channels.extend(
                routes
                    .as_object()
                    .context("runtime routes must be an object")?
                    .keys()
                    .cloned(),
            );
        }
    }
    // Canonical SDK/libkt still validates every route, direction and payload.
    Ok(relay)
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
    let relay = configured_relay(&runtime)?;
    sdk_runtime::run(&package, &runtime, relay, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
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
