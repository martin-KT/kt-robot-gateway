//! A transport-neutral SDK process: validate, aggregate and relay channel bytes.
mod command;
mod generated_routes;
mod relay;
mod route;
mod sdk_runtime;
mod stats;

use anyhow::{bail, Context, Result};
use kt_sdk::{Context as SdkContext, NextStep, Process, ReadMode};
use relay::Relay;
use route::DeliveryClass;
use std::{env, path::PathBuf};

impl Process for Relay {
    fn setup(&mut self, ctx: &mut SdkContext<'_>) -> kt_sdk::Result<NextStep> {
        match ctx.configuration_json() {
            Ok(config) => {
                *self = Relay::from_config(&config).map_err(|e| {
                    kt_sdk::Error::new(kt_sdk::ErrorCategory::InvalidArgument, format!("{e:#}"))
                })?;
            }
            Err(_) => {
                // No configuration document / ABI: keep default route table.
            }
        }
        Ok(NextStep::Continue)
    }

    fn step(&mut self, ctx: &mut SdkContext<'_>) -> kt_sdk::Result<NextStep> {
        self.tick(ctx).map_err(|e| {
            kt_sdk::Error::new(kt_sdk::ErrorCategory::PayloadDecode, format!("{e:#}"))
        })?;
        Ok(NextStep::Continue)
    }
}

impl Relay {
    fn tick(&mut self, ctx: &mut SdkContext<'_>) -> Result<()> {
        let started = self.begin_step();
        // Clone route descriptors for this step so we can mutate lane state
        // without fighting the borrow on `self.routes`.
        let routes = self.routes.clone();
        for route in &routes {
            // Route membership belongs to the live runtime, not a startup JSON
            // snapshot. The SDK validates declared names before reaching libkt.
            if route.class == DeliveryClass::Command {
                // Fixed-rate command lane: drain to empty every step, even when
                // no samples arrive, so the stale-timeout zero can fire.
                let messages =
                    optional_route(ctx.read_raw(&route.input, ReadMode::AllAvailable, 0))?
                        .unwrap_or_default();
                let mut accepted_any = false;
                for message in messages {
                    let source = message.source_id().unwrap_or("default").to_owned();
                    let payload = message.into_payload();
                    if self.accept_command(route, &source, &payload)? {
                        accepted_any = true;
                    }
                }
                if self.finish_command_step(accepted_any) {
                    let payload = self.output(route)?;
                    for output in &route.outputs {
                        if optional_route(ctx.write_raw(output, &payload))?.is_some() {
                            self.stats.record_write(payload.len());
                        }
                    }
                }
                continue;
            }

            let Some(messages) =
                optional_route(ctx.read_raw(&route.input, ReadMode::AllAvailable, 0))?
            else {
                continue;
            };
            if messages.is_empty() {
                continue;
            }
            self.begin_batch(route);
            for message in messages {
                let source = message.source_id().unwrap_or("default").to_owned();
                let remote = message.remote_time_ns();
                let payload = message.into_payload();
                self.accept(route, &source, payload, remote)?;
            }
            if route.uses_write_raw_from() {
                // Logical []T outputs are source-aware SDK channels; libkt owns
                // collection framing. Stream: every frame this step, in order.
                // Snapshot: changed sources only.
                match route.class {
                    DeliveryClass::Stream => {
                        let frames = self.take_stream_frames(&route.input);
                        for (source, payload) in frames {
                            for output in &route.outputs {
                                if optional_route(ctx.write_raw_from(
                                    output,
                                    &source,
                                    payload.as_ref(),
                                ))?
                                .is_some()
                                {
                                    self.stats.record_write(payload.len());
                                }
                            }
                        }
                    }
                    DeliveryClass::Snapshot => {
                        let changed = self.snapshot_changed(route);
                        for (source, payload) in changed {
                            for output in &route.outputs {
                                if optional_route(ctx.write_raw_from(
                                    output,
                                    &source,
                                    payload.as_ref(),
                                ))?
                                .is_some()
                                {
                                    self.stats.record_write(payload.len());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            } else if route.class == DeliveryClass::Snapshot {
                if !self.snapshot_changed(route).is_empty() {
                    let payload = self.output(route)?;
                    for output in &route.outputs {
                        if optional_route(ctx.write_raw(output, &payload))?.is_some() {
                            self.stats.record_write(payload.len());
                        }
                    }
                }
            } else if route.class == DeliveryClass::Collect {
                if self.collect_is_dirty(&route.input) {
                    let payload = self.output(route)?;
                    self.stats.collect_rebuilds = self.stats.collect_rebuilds.saturating_add(1);
                    for output in &route.outputs {
                        if optional_route(ctx.write_raw(output, &payload))?.is_some() {
                            self.stats.record_write(payload.len());
                        }
                    }
                    self.clear_collect_dirty(&route.input);
                }
            } else if route.class == DeliveryClass::Merge {
                if self.merge_is_dirty(&route.input) {
                    let payload = self.output(route)?;
                    for output in &route.outputs {
                        if optional_route(ctx.write_raw(output, &payload))?.is_some() {
                            self.stats.record_write(payload.len());
                        }
                    }
                    self.clear_merge_dirty(&route.input);
                }
            } else {
                let payload = self.output(route)?;
                for output in &route.outputs {
                    if optional_route(ctx.write_raw(output, &payload))?.is_some() {
                        self.stats.record_write(payload.len());
                    }
                }
            }
        }
        if self.status_should_write() {
            let payload = self.status()?;
            if optional_route(ctx.write_raw("status", &payload))?.is_some() {
                self.stats.record_write(payload.len());
            }
            self.mark_status_written();
        }
        self.end_step(started);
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
