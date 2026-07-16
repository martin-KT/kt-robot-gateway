use std::{collections::BTreeMap, net::SocketAddr, path::Path, time::Duration};

use anyhow::{bail, Context, Result};
use http::Method;
use kt_codecs::{CodecManager, CodecOptions, H264EncoderOptions};
use kt_common::{ChannelDirection, ChannelName};
use kt_transport::api::{ChannelShape, ServicePattern, SourceId, SourceMapping, WireShape};
use kt_transport::http::{HttpChannelRoute, HttpServerConfig};
use kt_transport::kt_lan::{KtLanChannelRoute, KtLanConfig, KtLanRouteEndpoint};
use kt_transport::kt_shm::{
    validate_routes as validate_kt_shm_routes, KtShmChannelRoute, KtShmConfig,
};
use serde_json::Value;

use super::{
    channel_policy::{policy_for_runtime_port, PackageChannelRuntimeView},
    package::{datatype_element, PackageDefinition, PackageInput, PackageOutput},
    runtime::{
        RuntimeBuffer, RuntimeCodecMode, RuntimeCodecOptions, RuntimeCommunicationMode,
        RuntimeConfig, RuntimeNodeExecution, RuntimeRouteSource, RuntimeSourceFrom, RuntimeTiming,
        RuntimeTransportBind, RuntimeTransportKind, RuntimeTransportRoute, RuntimeWireShape,
    },
};

#[derive(Clone, Debug)]
pub struct ResolvedNodeConfig {
    pub id: String,
    pub package_path: std::path::PathBuf,
    pub config: Value,
    pub execution: Option<RuntimeNodeExecution>,
    pub channels: BTreeMap<ChannelName, ResolvedChannelConfig>,
    pub http: Option<HttpServerConfig>,
    pub kt_lan: Option<KtLanConfig>,
    pub kt_shm: Option<KtShmConfig>,
}

#[derive(Clone, Debug)]
pub struct ResolvedChannelConfig {
    pub direction: ChannelDirection,
    pub transport: RuntimeTransportKind,
    pub datatype: String,
    pub element_datatype: String,
    pub shape: ChannelShape,
    pub pipeline: ChannelPipeline,
    pub codec_options: CodecOptions,
    pub timing: Option<RuntimeTiming>,
    pub buffer: RuntimeBuffer,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChannelPipeline {
    Direct,
    Codec { codec_id: String },
}

impl ResolvedNodeConfig {
    pub fn from_runtime_path(
        runtime_path: impl AsRef<Path>,
        codecs: &CodecManager,
    ) -> Result<Self> {
        let runtime_path = runtime_path.as_ref();
        let runtime = RuntimeConfig::from_path(runtime_path)
            .with_context(|| format!("failed to read runtime config {}", runtime_path.display()))?;
        let package_path = resolve_package_path(runtime_path, &runtime.package);
        let package = PackageDefinition::from_path(&package_path)
            .with_context(|| format!("failed to read package config {}", package_path.display()))?;
        Self::resolve(package_path, package, runtime, codecs)
    }

    pub fn from_package_and_runtime_path(
        package_path: impl AsRef<Path>,
        runtime_path: impl AsRef<Path>,
        codecs: &CodecManager,
    ) -> Result<Self> {
        let package_path = package_path.as_ref();
        let runtime_path = runtime_path.as_ref();
        let runtime = RuntimeConfig::from_path(runtime_path)
            .with_context(|| format!("failed to read runtime config {}", runtime_path.display()))?;
        let package = PackageDefinition::from_path(package_path)
            .with_context(|| format!("failed to read package config {}", package_path.display()))?;
        Self::resolve(package_path.to_path_buf(), package, runtime, codecs)
    }

    pub fn resolve(
        package_path: std::path::PathBuf,
        package: PackageDefinition,
        runtime: RuntimeConfig,
        codecs: &CodecManager,
    ) -> Result<Self> {
        if runtime.id != package.metadata.name {
            bail!(
                "runtime id '{}' must match package metadata.name '{}'",
                runtime.id,
                package.metadata.name
            );
        }
        package.validate()?;

        let input_channels: BTreeMap<String, PackageInput> = package
            .dataflow
            .inputs
            .into_iter()
            .map(|port| (port.name.clone(), port))
            .collect();
        let output_channels: BTreeMap<String, PackageOutput> = package
            .dataflow
            .outputs
            .into_iter()
            .map(|port| (port.name.clone(), port))
            .collect();

        let mut http_bind: Option<SocketAddr> = None;
        let mut http_routes = Vec::new();
        let mut kt_lan_bind: Option<SocketAddr> = None;
        let mut kt_lan_routes = Vec::new();
        let mut kt_lan_publish_interval: Option<Duration> = None;
        let mut kt_shm_routes = Vec::new();
        let mut kt_shm_poll_interval: Option<Duration> = None;
        let mut kt_shm_discovery_interval: Option<Duration> = None;
        let mut resolved_channels = BTreeMap::new();

        for (transport_name, group) in &runtime.transport {
            let transport = parse_transport_kind(transport_name)?;
            for (channel_name, route) in &group.routes {
                let Some(package_channel) =
                    lookup_package_channel(channel_name, &input_channels, &output_channels)
                else {
                    bail!(
                        "runtime route '{}' does not exist in package dataflow inputs or outputs",
                        channel_name
                    );
                };

                let shape = ChannelShape::from_datatype(&package_channel.datatype)?;
                let element_datatype = shape.element_datatype().as_str().to_string();
                let (timing, buffer, codec_mode, codec_options) =
                    policy_for_runtime_port(&runtime, channel_name, &package_channel, transport);
                let resolved_name = ChannelName::from(channel_name.clone());
                if resolved_channels.contains_key(&resolved_name) {
                    bail!(
                        "runtime route '{}' is configured by more than one transport group",
                        channel_name
                    );
                }

                resolved_channels.insert(
                    resolved_name.clone(),
                    ResolvedChannelConfig {
                        direction: package_channel.direction,
                        transport,
                        datatype: package_channel.datatype.clone(),
                        element_datatype: element_datatype.clone(),
                        shape: shape.clone(),
                        pipeline: resolve_channel_pipeline(&element_datatype, codec_mode, codecs)?,
                        codec_options: codec_options_from_runtime(codec_options),
                        timing,
                        buffer: buffer.unwrap_or_default(),
                    },
                );

                match transport {
                    RuntimeTransportKind::Http => {
                        let bind = parse_http_bind(channel_name, group.bind.as_ref())?;
                        if let Some(existing) = http_bind {
                            if existing != bind {
                                bail!(
                                    "runtime currently supports one HTTP listener per node; channel '{}' wants {}, earlier channel wanted {}",
                                    channel_name,
                                    bind,
                                    existing
                                );
                            }
                        } else {
                            http_bind = Some(bind);
                        }

                        let method_text = route
                            .method
                            .as_deref()
                            .with_context(|| format!("HTTP route '{}' missing method", channel_name))?;
                        let method = Method::from_bytes(method_text.as_bytes())
                            .with_context(|| format!("invalid HTTP method for channel '{}': {}", channel_name, method_text))?;
                        validate_http_direction_method(channel_name, package_channel.direction, &method)?;
                        let path = route
                            .path
                            .clone()
                            .with_context(|| format!("HTTP route '{}' missing path", channel_name))?;

                        http_routes.push(HttpChannelRoute {
                            channel: resolved_name,
                            direction: package_channel.direction,
                            method,
                            path,
                        });
                    }
                    RuntimeTransportKind::KtShm => {
                        let service = route
                            .service
                            .clone()
                            .with_context(|| format!("kt_shm route '{}' missing service", channel_name))?;
                        let (wire_shape, source_mapping) =
                            resolve_kt_shm_route_framing(channel_name, &service, route)?;
                        let poll_interval = Duration::from_millis(route.poll_interval_ms.unwrap_or(2));
                        let discovery_interval = Duration::from_millis(
                            route.discovery_interval_ms.unwrap_or(5_000),
                        );
                        if let Some(existing) = kt_shm_poll_interval {
                            if existing != poll_interval {
                                bail!(
                                    "runtime currently supports one kt_shm poll interval per node; channel '{}' wants {:?}, earlier channel wanted {:?}",
                                    channel_name,
                                    poll_interval,
                                    existing
                                );
                            }
                        } else {
                            kt_shm_poll_interval = Some(poll_interval);
                        }
                        if service.contains('*') {
                            if let Some(existing) = kt_shm_discovery_interval {
                                if existing != discovery_interval {
                                    bail!(
                                        "runtime currently supports one kt_shm discovery interval per node; channel '{}' wants {:?}, earlier glob channel wanted {:?}",
                                        channel_name,
                                        discovery_interval,
                                        existing
                                    );
                                }
                            } else {
                                kt_shm_discovery_interval = Some(discovery_interval);
                            }
                        }
                        kt_shm_routes.push(KtShmChannelRoute {
                            channel: resolved_name,
                            direction: package_channel.direction,
                            shape: shape.clone(),
                            wire_shape,
                            source_mapping,
                            service,
                            subscriber_buffer_size: route.subscriber_buffer_size.unwrap_or(4),
                            max_sample_size: route.max_sample_size.unwrap_or(4 * 1024 * 1024),
                            publish_duplicates: route.publish_duplicates,
                        });
                    }
                    RuntimeTransportKind::KtLan => {
                        let endpoint = kt_lan_endpoint(
                            channel_name,
                            package_channel.direction,
                            route,
                        )?;
                        if endpoint == KtLanRouteEndpoint::Server {
                            let bind = parse_http_bind(channel_name, group.bind.as_ref())?;
                            if let Some(existing) = kt_lan_bind {
                                if existing != bind {
                                    bail!(
                                        "runtime currently supports one kt_lan listener per node; channel '{}' wants {}, earlier channel wanted {}",
                                        channel_name,
                                        bind,
                                        existing
                                    );
                                }
                            } else {
                                kt_lan_bind = Some(bind);
                            }
                        }
                        let publish_interval = Duration::from_millis(route.poll_interval_ms.unwrap_or(33));
                        if let Some(existing) = kt_lan_publish_interval {
                            if existing != publish_interval {
                                bail!(
                                    "runtime currently supports one kt_lan publish interval per node; channel '{}' wants {:?}, earlier channel wanted {:?}",
                                    channel_name,
                                    publish_interval,
                                    existing
                                );
                            }
                        } else {
                            kt_lan_publish_interval = Some(publish_interval);
                        }
                        kt_lan_routes.push(KtLanChannelRoute {
                            channel: resolved_name,
                            wire_channel: route
                                .wire
                                .as_ref()
                                .and_then(|wire| wire.channel.as_ref())
                                .map(|channel| ChannelName::from(channel.clone()))
                                .unwrap_or_else(|| ChannelName::from(channel_name.clone())),
                            direction: package_channel.direction,
                            endpoint,
                            shape: shape.clone(),
                            wire_shape: if matches!(shape, ChannelShape::Multi { .. }) {
                                WireShape::Collection
                            } else {
                                WireShape::Element
                            },
                            addr: route
                                .addr
                                .as_ref()
                                .map(|addr| addr.parse().with_context(|| format!("invalid kt_lan addr for channel '{}'", channel_name)))
                                .transpose()?,
                        });
                    }
                    other => bail!(
                        "transport '{}' is recognized by schema but not implemented by kt_transport yet",
                        other.as_str()
                    ),
                }
            }
        }

        let http = http_bind.map(|bind| HttpServerConfig {
            bind,
            routes: http_routes,
        });
        let kt_lan = if kt_lan_routes.is_empty() {
            None
        } else {
            Some(KtLanConfig {
                bind: kt_lan_bind,
                routes: kt_lan_routes,
                publish_interval: kt_lan_publish_interval
                    .unwrap_or_else(|| Duration::from_millis(33)),
            })
        };
        if !kt_shm_routes.is_empty() {
            validate_kt_shm_routes(&kt_shm_routes)
                .context("invalid kt_shm transport routes resolved from runtime config")?;
        }

        let kt_shm = if kt_shm_routes.is_empty() {
            None
        } else {
            Some(KtShmConfig {
                routes: kt_shm_routes,
                poll_interval: kt_shm_poll_interval.unwrap_or_else(|| Duration::from_millis(2)),
                discovery_interval: kt_shm_discovery_interval
                    .unwrap_or_else(|| Duration::from_millis(5_000)),
            })
        };

        Ok(Self {
            id: runtime.id,
            package_path,
            config: runtime.config,
            execution: runtime.execution,
            channels: resolved_channels,
            http,
            kt_lan,
            kt_shm,
        })
    }
}

fn codec_options_from_runtime(runtime: Option<RuntimeCodecOptions>) -> CodecOptions {
    let Some(runtime) = runtime else {
        return CodecOptions::default();
    };
    CodecOptions {
        h264: H264EncoderOptions {
            bitrate_bps: runtime.h264_bitrate_bps,
            keyframe_interval_frames: runtime.h264_keyframe_interval_frames,
            fps: runtime.h264_fps,
            preset: runtime.h264_preset,
            tune: runtime.h264_tune,
        },
    }
}

fn resolve_package_path(runtime_path: &Path, package_ref: &str) -> std::path::PathBuf {
    let package_path = std::path::PathBuf::from(package_ref);
    if package_path.is_absolute() {
        package_path
    } else {
        runtime_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(package_path)
    }
}

fn resolve_channel_pipeline(
    datatype: &str,
    codec_mode: Option<RuntimeCodecMode>,
    codecs: &CodecManager,
) -> Result<ChannelPipeline> {
    let datatype = datatype_element(datatype);
    match codec_mode.unwrap_or(RuntimeCodecMode::Auto) {
        RuntimeCodecMode::Passthrough => Ok(ChannelPipeline::Direct),
        RuntimeCodecMode::Auto => Ok(codecs
            .codec_id_for_datatype(datatype)
            .map(|codec_id| ChannelPipeline::Codec {
                codec_id: codec_id.to_string(),
            })
            .unwrap_or(ChannelPipeline::Direct)),
        RuntimeCodecMode::Required => {
            let codec_id = codecs.codec_id_for_datatype(datatype).with_context(|| {
                format!(
                    "channel datatype '{datatype}' requires a codec, but no registered codec supports it"
                )
            })?;
            Ok(ChannelPipeline::Codec {
                codec_id: codec_id.to_string(),
            })
        }
    }
}

fn resolve_kt_shm_route_framing(
    channel_name: &str,
    service: &str,
    route: &RuntimeTransportRoute,
) -> Result<(WireShape, SourceMapping)> {
    let pattern = ServicePattern::parse(service)
        .with_context(|| format!("kt_shm route '{channel_name}' has invalid service pattern"))?;
    let wire_shape = route
        .wire
        .as_ref()
        .and_then(|wire| wire.shape)
        .map(|shape| match shape {
            RuntimeWireShape::Element => WireShape::Element,
            RuntimeWireShape::Collection => WireShape::Collection,
        })
        .unwrap_or(WireShape::Element);
    let source_mapping = resolve_source_mapping(channel_name, route.source.as_ref(), &pattern)?;

    Ok((wire_shape, source_mapping))
}

fn resolve_source_mapping(
    channel_name: &str,
    source: Option<&RuntimeRouteSource>,
    pattern: &ServicePattern,
) -> Result<SourceMapping> {
    let Some(source) = source else {
        return Ok(match pattern {
            ServicePattern::Exact(_) => SourceMapping::Default,
            ServicePattern::Glob { .. } => SourceMapping::GlobCapture,
        });
    };

    if let Some(value) = &source.value {
        if source.from.is_none() || source.from == Some(RuntimeSourceFrom::Fixed) {
            return Ok(SourceMapping::Fixed(
                SourceId::new(value.clone()).with_context(|| {
                    format!("kt_shm route '{channel_name}' has invalid fixed source value")
                })?,
            ));
        }
    }

    match source.from.unwrap_or(RuntimeSourceFrom::Default) {
        RuntimeSourceFrom::Default => Ok(SourceMapping::Default),
        RuntimeSourceFrom::Fixed => {
            let value = source.value.as_ref().with_context(|| {
                format!("kt_shm route '{channel_name}' source.from=fixed requires source.value")
            })?;
            Ok(SourceMapping::Fixed(
                SourceId::new(value.clone()).with_context(|| {
                    format!("kt_shm route '{channel_name}' has invalid fixed source value")
                })?,
            ))
        }
        RuntimeSourceFrom::GlobCapture => Ok(SourceMapping::GlobCapture),
        RuntimeSourceFrom::Payload => Ok(SourceMapping::Payload),
    }
}

fn lookup_package_channel(
    channel_name: &str,
    inputs: &BTreeMap<String, PackageInput>,
    outputs: &BTreeMap<String, PackageOutput>,
) -> Option<PackageChannelRuntimeView> {
    if let Some(input) = inputs.get(channel_name) {
        return Some(PackageChannelRuntimeView {
            direction: ChannelDirection::Input,
            datatype: input.datatype.clone(),
        });
    }
    outputs
        .get(channel_name)
        .map(|output| PackageChannelRuntimeView {
            direction: ChannelDirection::Output,
            datatype: output.datatype.clone(),
        })
}

fn parse_transport_kind(name: &str) -> Result<RuntimeTransportKind> {
    Ok(match name {
        "http" => RuntimeTransportKind::Http,
        "webrtc" => RuntimeTransportKind::Webrtc,
        "ros1" => RuntimeTransportKind::Ros1,
        "ros2" => RuntimeTransportKind::Ros2,
        "dds" => RuntimeTransportKind::Dds,
        "kt_shm" => RuntimeTransportKind::KtShm,
        "kt_lan" => RuntimeTransportKind::KtLan,
        "kt_wan" => RuntimeTransportKind::KtWan,
        other => bail!("unknown runtime transport group '{other}'"),
    })
}

fn parse_http_bind(channel_name: &str, bind: Option<&RuntimeTransportBind>) -> Result<SocketAddr> {
    let bind =
        bind.with_context(|| format!("HTTP route '{}' missing transport.http.bind", channel_name))?;
    if bind.tls {
        bail!(
            "runtime channel '{}' sets http.tls=true, but TLS is not implemented yet",
            channel_name
        );
    }
    format!("{}:{}", bind.interface, bind.port)
        .parse()
        .with_context(|| {
            format!(
                "invalid HTTP bind interface/port for channel '{}'",
                channel_name
            )
        })
}

fn validate_http_direction_method(
    channel_name: &str,
    direction: ChannelDirection,
    method: &Method,
) -> Result<()> {
    match direction {
        ChannelDirection::Input => {
            if !matches!(*method, Method::POST | Method::PUT | Method::PATCH) {
                bail!(
                    "input channel '{}' must use POST, PUT, or PATCH for HTTP, got {}",
                    channel_name,
                    method
                );
            }
        }
        ChannelDirection::Output => {
            if *method != Method::GET {
                bail!(
                    "output channel '{}' must use GET for HTTP, got {}",
                    channel_name,
                    method
                );
            }
        }
    }
    Ok(())
}

fn kt_lan_endpoint(
    channel_name: &str,
    direction: ChannelDirection,
    route: &RuntimeTransportRoute,
) -> Result<KtLanRouteEndpoint> {
    match direction {
        ChannelDirection::Output => match route.mode {
            Some(RuntimeCommunicationMode::Server)
            | Some(RuntimeCommunicationMode::Publisher)
            | Some(RuntimeCommunicationMode::Publish)
            | None => Ok(KtLanRouteEndpoint::Server),
            Some(RuntimeCommunicationMode::Client) => {
                if route.addr.is_none() {
                    bail!("kt_lan output client route '{}' requires addr", channel_name);
                }
                Ok(KtLanRouteEndpoint::Client)
            }
            Some(other) => bail!(
                "kt_lan output route '{}' supports server/publisher or client mode only; got mode '{}'",
                channel_name,
                other.as_str()
            ),
        },
        ChannelDirection::Input => match route.mode {
            Some(RuntimeCommunicationMode::Server)
            | Some(RuntimeCommunicationMode::Responder)
            | None => Ok(KtLanRouteEndpoint::Server),
            Some(RuntimeCommunicationMode::Client)
            | Some(RuntimeCommunicationMode::Subscriber)
            | Some(RuntimeCommunicationMode::Subscribe) => {
                if route.addr.is_none() {
                    bail!("kt_lan input route '{}' requires addr", channel_name);
                }
                Ok(KtLanRouteEndpoint::Client)
            }
            Some(other) => bail!(
                "kt_lan input route '{}' supports server/responder or client/subscriber mode only; got mode '{}'",
                channel_name,
                other.as_str()
            ),
        },
    }
}

#[cfg(test)]
mod tests;
