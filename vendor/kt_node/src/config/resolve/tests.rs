use super::*;
use crate::config::{
    package::{PackageDataflow, PackageMetadata, PACKAGE_SCHEMA_VERSION},
    runtime::{
        RuntimeBufferTreatment, RuntimeChannelPolicy, RuntimeChannelPolicyRule,
        RuntimeChannelSelector, RuntimeCodecPolicy, RuntimeCommunicationMode, RuntimeConfig,
        RuntimeRouteWire, RuntimeTransportBind, RuntimeTransportRoute, RuntimeTransportRuntime,
        RUNTIME_SCHEMA_VERSION,
    },
};
use serde_json::json;

fn package() -> PackageDefinition {
    PackageDefinition {
        schema_version: PACKAGE_SCHEMA_VERSION.to_string(),
        metadata: PackageMetadata {
            name: "test-node".to_string(),
        },
        dataflow: PackageDataflow {
            inputs: vec![PackageInput {
                name: "in".to_string(),
                datatype: "kt/common/int64_value".to_string(),
                description: None,
                required: true,
            }],
            outputs: vec![PackageOutput {
                name: "out".to_string(),
                datatype: "kt/common/int64_value".to_string(),
                description: None,
            }],
        },
    }
}

fn http_route(path: &str, method: &str) -> RuntimeTransportRoute {
    RuntimeTransportRoute {
        mode: Some(RuntimeCommunicationMode::Server),
        path: Some(path.to_string()),
        method: Some(method.to_string()),
        addr: None,
        service: None,
        subscriber_buffer_size: None,
        max_sample_size: None,
        publish_duplicates: false,
        poll_interval_ms: None,
        discovery_interval_ms: None,
        wire: None,
        source: None,
    }
}

fn kt_shm_route(service: &str) -> RuntimeTransportRoute {
    RuntimeTransportRoute {
        mode: Some(RuntimeCommunicationMode::Publisher),
        path: None,
        method: None,
        addr: None,
        service: Some(service.to_string()),
        subscriber_buffer_size: Some(4),
        max_sample_size: Some(1024),
        publish_duplicates: false,
        poll_interval_ms: Some(2),
        discovery_interval_ms: None,
        wire: None,
        source: None,
    }
}

fn runtime_with_transport(
    transport: impl Into<String>,
    bind: Option<RuntimeTransportBind>,
    routes: BTreeMap<String, RuntimeTransportRoute>,
) -> RuntimeConfig {
    RuntimeConfig {
        schema_version: RUNTIME_SCHEMA_VERSION.to_string(),
        id: "test-node".to_string(),
        package: "package.ktm.json".to_string(),
        config: json!({}),
        execution: None,
        transport: BTreeMap::from([(transport.into(), RuntimeTransportRuntime { bind, routes })]),
        channel_defaults: Vec::new(),
        channel_overrides: BTreeMap::new(),
    }
}

fn http_runtime(routes: BTreeMap<String, RuntimeTransportRoute>, port: u16) -> RuntimeConfig {
    runtime_with_transport(
        "http",
        Some(RuntimeTransportBind {
            interface: "127.0.0.1".to_string(),
            port,
            tls: false,
        }),
        routes,
    )
}

fn kt_shm_runtime(routes: BTreeMap<String, RuntimeTransportRoute>) -> RuntimeConfig {
    runtime_with_transport("kt_shm", None, routes)
}

fn kt_lan_route(mode: RuntimeCommunicationMode, addr: Option<&str>) -> RuntimeTransportRoute {
    RuntimeTransportRoute {
        mode: Some(mode),
        path: None,
        method: None,
        addr: addr.map(str::to_string),
        service: None,
        subscriber_buffer_size: None,
        max_sample_size: None,
        publish_duplicates: false,
        poll_interval_ms: Some(10),
        discovery_interval_ms: None,
        wire: None,
        source: None,
    }
}

fn kt_lan_runtime(
    routes: BTreeMap<String, RuntimeTransportRoute>,
    bind: Option<RuntimeTransportBind>,
) -> RuntimeConfig {
    runtime_with_transport("kt_lan", bind, routes)
}

#[test]
fn unknown_datatype_defaults_to_direct_pipeline() {
    assert_eq!(
        resolve_channel_pipeline("vendor/custom/UnknownType", None, &CodecManager::setup())
            .unwrap(),
        ChannelPipeline::Direct
    );
}

#[test]
fn vision_image_sample_uses_ffmpeg_codec_pipeline() {
    for datatype in [
        "kt/vision/ImageSample",
        "kt/vision/imagesample",
        "kt/vision/image_sample",
        " KT/VISION/IMAGE_SAMPLE ",
    ] {
        assert_eq!(
            resolve_channel_pipeline(datatype, None, &CodecManager::setup()).unwrap(),
            ChannelPipeline::Codec {
                codec_id: "ffmpeg.image_sample".to_string()
            }
        );
    }
}

#[test]
fn audition_audio_sample_uses_ffmpeg_opus_codec_pipeline() {
    for datatype in [
        "kt/audition/AudioSample",
        "kt/audition/audiosample",
        "kt/audition/audio_sample",
        " KT/AUDITION/AUDIO_SAMPLE ",
    ] {
        assert_eq!(
            resolve_channel_pipeline(datatype, None, &CodecManager::setup()).unwrap(),
            ChannelPipeline::Codec {
                codec_id: "ffmpeg.opus_audio_sample".to_string()
            }
        );
    }
}

#[test]
fn passthrough_codec_policy_forces_direct_pipeline() {
    assert_eq!(
        resolve_channel_pipeline(
            "kt/vision/image_sample",
            Some(RuntimeCodecMode::Passthrough),
            &CodecManager::setup()
        )
        .unwrap(),
        ChannelPipeline::Direct
    );
}

#[test]
fn required_codec_policy_uses_registered_codec_or_errors() {
    assert_eq!(
        resolve_channel_pipeline(
            "[]kt/vision/image_sample",
            Some(RuntimeCodecMode::Required),
            &CodecManager::setup()
        )
        .unwrap(),
        ChannelPipeline::Codec {
            codec_id: "ffmpeg.image_sample".to_string()
        }
    );

    let err = resolve_channel_pipeline(
        "vendor/custom/UnknownType",
        Some(RuntimeCodecMode::Required),
        &CodecManager::setup(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("requires a codec"));
}

#[test]
fn resolve_rejects_runtime_id_mismatch() {
    let mut runtime = http_runtime(BTreeMap::new(), 8080);
    runtime.id = "wrong-node".to_string();

    let err = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package(),
        runtime,
        &CodecManager::setup(),
    )
    .unwrap_err();

    assert!(err.to_string().contains("must match package metadata.name"));
}

#[test]
fn resolve_rejects_runtime_route_missing_from_package() {
    let runtime = http_runtime(
        BTreeMap::from([("missing".to_string(), http_route("/missing", "POST"))]),
        8080,
    );

    let err = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package(),
        runtime,
        &CodecManager::setup(),
    )
    .unwrap_err();

    assert!(err.to_string().contains("does not exist in package"));
}

#[test]
fn resolve_keeps_forward_transport_names_but_rejects_unimplemented_groups() {
    let runtime = runtime_with_transport(
        "ros2",
        None,
        BTreeMap::from([(
            "in".to_string(),
            RuntimeTransportRoute {
                mode: None,
                path: None,
                method: None,
                addr: None,
                service: None,
                subscriber_buffer_size: None,
                max_sample_size: None,
                publish_duplicates: false,
                poll_interval_ms: None,
                discovery_interval_ms: None,
                wire: None,
                source: None,
            },
        )]),
    );

    let err = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package(),
        runtime,
        &CodecManager::setup(),
    )
    .unwrap_err();

    assert!(err.to_string().contains("not implemented"));
}

#[test]
fn resolve_accepts_kt_shm_transport_from_runtime_group() {
    let runtime = kt_shm_runtime(BTreeMap::from([(
        "in".to_string(),
        kt_shm_route("test/in"),
    )]));

    let resolved = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package(),
        runtime,
        &CodecManager::setup(),
    )
    .unwrap();

    assert!(resolved.http.is_none());
    assert_eq!(
        resolved.channels[&ChannelName::from("in")].transport,
        RuntimeTransportKind::KtShm
    );
    let kt_shm = resolved.kt_shm.unwrap();
    assert_eq!(kt_shm.routes[0].service, "test/in");
}

#[test]
fn resolve_rejects_kt_shm_glob_service_for_single_datatype() {
    let mut package = package();
    package.dataflow.inputs[0].datatype = "kt/vision/image_sample".to_string();
    let runtime = kt_shm_runtime(BTreeMap::from([(
        "in".to_string(),
        kt_shm_route("kt/video/*"),
    )]));

    let err = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package,
        runtime,
        &CodecManager::setup(),
    )
    .unwrap_err();

    let error_chain = format!("{err:#}");
    assert!(error_chain.contains("glob service"));
    assert!(error_chain.contains("single channel"));
}

#[test]
fn resolve_accepts_kt_shm_glob_service_for_array_datatype() {
    let mut package = package();
    package.dataflow.inputs[0].datatype = "[]kt/vision/image_sample".to_string();
    let runtime = kt_shm_runtime(BTreeMap::from([(
        "in".to_string(),
        kt_shm_route("kt/video/*"),
    )]));

    let resolved = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package,
        runtime,
        &CodecManager::setup(),
    )
    .unwrap();

    assert_eq!(
        resolved.channels[&ChannelName::from("in")].pipeline,
        ChannelPipeline::Codec {
            codec_id: "ffmpeg.image_sample".to_string()
        }
    );
    assert_eq!(resolved.kt_shm.unwrap().routes[0].service, "kt/video/*");
}

#[test]
fn resolve_accepts_kt_shm_single_service_for_array_datatype_as_one_source() {
    let mut package = package();
    package.dataflow.inputs[0].datatype = "[]kt/vision/image_sample".to_string();
    let runtime = kt_shm_runtime(BTreeMap::from([(
        "in".to_string(),
        kt_shm_route("kt/video/front_left"),
    )]));

    let resolved = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package,
        runtime,
        &CodecManager::setup(),
    )
    .unwrap();

    let kt_shm = resolved.kt_shm.unwrap();
    assert_eq!(kt_shm.routes[0].service, "kt/video/front_left");
    assert_eq!(kt_shm.routes[0].source_mapping, SourceMapping::Default);
}

#[test]
fn resolve_accepts_kt_lan_server_input_and_client_output_routes() {
    let mut runtime = kt_lan_runtime(
        BTreeMap::from([
            (
                "in".to_string(),
                kt_lan_route(RuntimeCommunicationMode::Responder, None),
            ),
            (
                "out".to_string(),
                kt_lan_route(RuntimeCommunicationMode::Client, Some("127.0.0.1:9100")),
            ),
        ]),
        Some(RuntimeTransportBind {
            interface: "127.0.0.1".to_string(),
            port: 9000,
            tls: false,
        }),
    );
    runtime
        .transport
        .get_mut("kt_lan")
        .unwrap()
        .routes
        .get_mut("out")
        .unwrap()
        .wire = Some(RuntimeRouteWire {
        shape: None,
        channel: Some("wire_out".to_string()),
    });

    let resolved = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package(),
        runtime,
        &CodecManager::setup(),
    )
    .unwrap();

    let kt_lan = resolved.kt_lan.unwrap();
    assert_eq!(kt_lan.bind.unwrap().port(), 9000);
    assert_eq!(kt_lan.routes.len(), 2);
    let input = kt_lan
        .routes
        .iter()
        .find(|route| route.channel == ChannelName::from("in"))
        .unwrap();
    assert_eq!(input.endpoint, KtLanRouteEndpoint::Server);
    assert_eq!(input.addr, None);

    let output = kt_lan
        .routes
        .iter()
        .find(|route| route.channel == ChannelName::from("out"))
        .unwrap();
    assert_eq!(output.endpoint, KtLanRouteEndpoint::Client);
    assert_eq!(output.wire_channel, ChannelName::from("wire_out"));
    assert_eq!(output.addr.unwrap().port(), 9100);
}

#[test]
fn resolve_rejects_kt_lan_client_route_without_addr() {
    let runtime = kt_lan_runtime(
        BTreeMap::from([(
            "out".to_string(),
            kt_lan_route(RuntimeCommunicationMode::Client, None),
        )]),
        None,
    );

    let err = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package(),
        runtime,
        &CodecManager::setup(),
    )
    .unwrap_err();

    assert!(err.to_string().contains("requires addr"));
}

#[test]
fn resolve_rejects_tls_http_until_implemented() {
    let runtime = http_runtime(
        BTreeMap::from([("in".to_string(), http_route("/in", "POST"))]),
        8080,
    );
    let mut runtime = runtime;
    runtime
        .transport
        .get_mut("http")
        .unwrap()
        .bind
        .as_mut()
        .unwrap()
        .tls = true;

    let err = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package(),
        runtime,
        &CodecManager::setup(),
    )
    .unwrap_err();

    assert!(err.to_string().contains("TLS is not implemented"));
}

#[test]
fn resolve_rejects_invalid_http_direction_methods() {
    let err =
        validate_http_direction_method("in", ChannelDirection::Input, &Method::GET).unwrap_err();
    assert!(err.to_string().contains("must use POST, PUT, or PATCH"));

    let err =
        validate_http_direction_method("out", ChannelDirection::Output, &Method::POST).unwrap_err();
    assert!(err.to_string().contains("must use GET"));
}

#[test]
fn resolve_accepts_grouped_http_transport_routes_and_port_policies() {
    let routes = BTreeMap::from([
        ("in".to_string(), http_route("/in", "POST")),
        ("out".to_string(), http_route("/out", "GET")),
    ]);

    let mut runtime = http_runtime(routes, 8080);
    runtime.channel_defaults = vec![RuntimeChannelPolicyRule {
        r#match: RuntimeChannelSelector {
            name: None,
            direction: Some("input".to_string()),
            transport: Some(RuntimeTransportKind::Http),
        },
        timing: None,
        buffer: Some(RuntimeBuffer {
            capacity: 8,
            treatment: RuntimeBufferTreatment::DropOld,
            freshness_ms: Some(50),
        }),
        codec: None,
    }];
    runtime.channel_overrides = BTreeMap::from([(
        "out".to_string(),
        RuntimeChannelPolicy {
            timing: None,
            buffer: Some(RuntimeBuffer {
                capacity: 1,
                treatment: RuntimeBufferTreatment::Latch,
                freshness_ms: None,
            }),
            codec: None,
        },
    )]);

    let resolved = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package(),
        runtime,
        &CodecManager::setup(),
    )
    .unwrap();

    assert_eq!(resolved.http.as_ref().unwrap().bind.port(), 8080);
    assert_eq!(
        resolved.channels[&ChannelName::from("in")].transport,
        RuntimeTransportKind::Http
    );
    assert_eq!(
        resolved.channels[&ChannelName::from("in")].buffer.capacity,
        8
    );
    assert_eq!(
        resolved.channels[&ChannelName::from("out")]
            .buffer
            .treatment,
        RuntimeBufferTreatment::Latch
    );
}

#[test]
fn resolve_validates_required_codec_policy_against_registry() {
    let mut package = package();
    package.dataflow.inputs[0].datatype = "vendor/custom/UnknownType".to_string();
    let mut runtime = http_runtime(
        BTreeMap::from([("in".to_string(), http_route("/in", "POST"))]),
        8080,
    );
    runtime.channel_overrides = BTreeMap::from([(
        "in".to_string(),
        RuntimeChannelPolicy {
            timing: None,
            buffer: None,
            codec: Some(RuntimeCodecPolicy {
                decode: Some(RuntimeCodecMode::Required),
                encode: None,
                options: None,
            }),
        },
    )]);

    let err = ResolvedNodeConfig::resolve(
        "package.ktm.json".into(),
        package,
        runtime,
        &CodecManager::setup(),
    )
    .unwrap_err();

    assert!(err.to_string().contains("requires a codec"));
}
