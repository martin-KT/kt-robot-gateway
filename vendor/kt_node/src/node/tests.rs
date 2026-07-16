use super::*;
use crate::{
    buffer::{BufferOptions, BufferTreatment, LossySampleBuffer},
    config::{
        resolve::ResolvedChannelConfig,
        runtime::{RuntimeBuffer, RuntimeBufferTreatment, RuntimeTransportKind},
    },
    node::{
        observability::{
            describe_pipeline, render_metrics_html, render_ports_table, render_startup_banner,
            render_terminal_topology, short_datatype, truncate_cell, MetricsHttpHandler,
            METRICS_HTML_PORT, METRICS_JSON_PORT,
        },
        pipeline::stale_for_queue,
        scheduler::fixed_rate_missed_ticks,
    },
};
use async_trait::async_trait;
use kt_messages::datatypes;
use kt_transport::{
    api::{SourceId, SourceMeta, SourceSample},
    http::{HttpChannelHandler, HttpChannelRoute, HttpServerConfig},
    kt_shm::KtShmChannelHandler,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn close_requested_for_tests() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

#[test]
fn context_set_rejects_unknown_output() {
    let mut ctx = AlgorithmContext::new(
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );
    let err = ctx
        .set(
            ChannelName::from("missing"),
            MessageFrame::new(Bytes::from_static(b"x")),
        )
        .unwrap_err();
    assert!(err.to_string().contains("unknown output"));
}

fn test_config() -> ResolvedNodeConfig {
    let mut channels = BTreeMap::new();
    channels.insert(
        ChannelName::from("in"),
        ResolvedChannelConfig {
            direction: ChannelDirection::Input,
            transport: RuntimeTransportKind::Http,
            datatype: kt_messages::scalar::int64_value::DATATYPE.to_string(),
            element_datatype: kt_messages::scalar::int64_value::DATATYPE.to_string(),
            shape: kt_transport::api::ChannelShape::from_datatype(
                kt_messages::scalar::int64_value::DATATYPE,
            )
            .unwrap(),
            pipeline: ChannelPipeline::Direct,
            codec_options: Default::default(),
            timing: None,
            buffer: RuntimeBuffer {
                capacity: 2,
                treatment: RuntimeBufferTreatment::DropOld,
                freshness_ms: Some(10),
            },
        },
    );
    channels.insert(
        ChannelName::from("out"),
        ResolvedChannelConfig {
            direction: ChannelDirection::Output,
            transport: RuntimeTransportKind::Http,
            datatype: kt_messages::scalar::int64_value::DATATYPE.to_string(),
            element_datatype: kt_messages::scalar::int64_value::DATATYPE.to_string(),
            shape: kt_transport::api::ChannelShape::from_datatype(
                kt_messages::scalar::int64_value::DATATYPE,
            )
            .unwrap(),
            pipeline: ChannelPipeline::Direct,
            codec_options: Default::default(),
            timing: None,
            buffer: RuntimeBuffer {
                capacity: 1,
                treatment: RuntimeBufferTreatment::Latch,
                freshness_ms: None,
            },
        },
    );
    ResolvedNodeConfig {
        id: "test-node".to_string(),
        package_path: "package.ktm.json".into(),
        config: json!({}),
        execution: None,
        channels,
        http: Some(HttpServerConfig {
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
            routes: Vec::new(),
        }),
        kt_lan: None,
        kt_shm: None,
    }
}

fn temp_dir(prefix: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "{prefix}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

struct NoopAlgorithm;

#[async_trait]
impl Algorithm for NoopAlgorithm {
    async fn step(&mut self, _ctx: &mut AlgorithmContext) -> Result<()> {
        Ok(())
    }
}

fn reserve_local_port() -> u16 {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

async fn wait_for_health(addr: SocketAddr) {
    for _ in 0..50 {
        let result = tokio::task::spawn_blocking(move || {
            std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(20))
        })
        .await
        .unwrap();
        if result.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("node did not start listening at {addr}");
}

async fn python_http(addr: SocketAddr, method: &str, path: &str, body: &str) -> String {
    let method = method.to_string();
    let path = path.to_string();
    let body = body.to_string();
    tokio::task::spawn_blocking(move || {
        let output = Command::new("python3")
            .arg("-c")
            .arg(
                r#"import http.client, sys
host = sys.argv[1]
port = int(sys.argv[2])
method = sys.argv[3]
path = sys.argv[4]
body = sys.argv[5].encode()
conn = http.client.HTTPConnection(host, port, timeout=2)
headers = {'Connection': 'close'}
if body:
    headers['Content-Length'] = str(len(body))
conn.request(method, path, body=body, headers=headers)
resp = conn.getresponse()
data = resp.read()
sys.stdout.buffer.write(f'{resp.status} {resp.reason}\n'.encode() + data)
"#,
            )
            .arg(addr.ip().to_string())
            .arg(addr.port().to_string())
            .arg(method)
            .arg(path)
            .arg(body)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "python http failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    })
    .await
    .unwrap()
}

#[test]
fn output_latch_publishes_and_replaces_bytes() {
    let latch = OutputLatch::default();
    let port = ChannelName::from("out");

    assert!(latch.get(&port).is_none());
    latch.publish(OutputFrame::default_source(
        port.clone(),
        MessageFrame::new(Bytes::from_static(b"first")),
    ));
    assert_eq!(latch.get(&port).unwrap(), Bytes::from_static(b"first"));
    latch.publish(OutputFrame::default_source(
        port.clone(),
        MessageFrame::new(Bytes::from_static(b"second")),
    ));
    assert_eq!(latch.get(&port).unwrap(), Bytes::from_static(b"second"));

    let source = SourceId::new("front_left").unwrap();
    latch.publish(OutputFrame {
        channel: port.clone(),
        source: source.clone(),
        value: MessageFrame::new(Bytes::from_static(b"front-left")),
    });
    assert_eq!(
        latch.get_from(&port, &source).unwrap(),
        Bytes::from_static(b"front-left")
    );
    assert_eq!(latch.get(&port).unwrap(), Bytes::from_static(b"second"));
}

#[test]
fn algorithm_execution_parses_defaults_and_fixed_rate_errors() {
    let config = test_config();
    assert!(matches!(
        AlgorithmExecution::from_config(&config, RunOptions::default()).unwrap(),
        AlgorithmExecution::EventDriven
    ));
    let fixed = AlgorithmExecution::from_config(
        &config,
        RunOptions {
            mode: Some(AlgorithmMode::FixedRate),
            frequency_hz: Some(50.0),
        },
    )
    .unwrap();
    assert_eq!(fixed.describe(), "fixed_rate @ 50 Hz");
    assert_eq!(fixed.metrics_snapshot().mode, "fixed_rate");
    assert_eq!(fixed.metrics_snapshot().frequency_hz, Some(50.0));

    assert!(AlgorithmExecution::from_config(
        &config,
        RunOptions {
            mode: Some(AlgorithmMode::FixedRate),
            frequency_hz: None,
        },
    )
    .unwrap_err()
    .to_string()
    .contains("requires frequencyHz"));
    assert!(AlgorithmExecution::from_config(
        &config,
        RunOptions {
            mode: Some(AlgorithmMode::FixedRate),
            frequency_hz: Some(0.0),
        },
    )
    .unwrap_err()
    .to_string()
    .contains("positive and finite"));
}

#[tokio::test]
async fn callback_algorithm_wrapper_executes_lifecycle_callbacks() {
    let sync_called = Arc::new(AtomicBool::new(false));
    let sync_closed = Arc::new(AtomicBool::new(false));
    let sync_called_for_callback = sync_called.clone();
    let sync_closed_for_callback = sync_closed.clone();
    let mut sync = CallbackAlgorithm::new(
        |_: &mut AlgorithmContext| Ok(41_u32),
        move |state: &mut u32, ctx: &mut AlgorithmContext| {
            *state += 1;
            ctx.record_step();
            sync_called_for_callback.store(true, Ordering::SeqCst);
            Ok(())
        },
        move |state: u32, _: &mut AlgorithmContext| {
            assert_eq!(state, 42);
            sync_closed_for_callback.store(true, Ordering::SeqCst);
            Ok(())
        },
    );
    let mut ctx = AlgorithmContext::new(
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );
    sync.setup(&mut ctx).await.unwrap();
    sync.step(&mut ctx).await.unwrap();
    sync.close(&mut ctx).await.unwrap();
    assert!(sync_called.load(Ordering::SeqCst));
    assert!(sync_closed.load(Ordering::SeqCst));
    assert_eq!(ctx.metrics().algorithm_steps, 1);
}

#[tokio::test]
async fn unode_run_errors_cleanly_without_implemented_transport() {
    let mut config = test_config();
    config.http = None;
    let transport_manager = TransportManager::setup(&config).unwrap();
    let node = UNode::new(
        config,
        transport_manager,
        NoopAlgorithm,
        CodecManager::setup(),
    );

    assert!(node
        .run()
        .await
        .unwrap_err()
        .to_string()
        .contains("no implemented transport"));
}

#[tokio::test]
async fn default_algorithm_setup_and_close_are_noops() {
    let mut algorithm = NoopAlgorithm;
    let mut ctx = AlgorithmContext::new(
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );

    algorithm.setup(&mut ctx).await.unwrap();
    algorithm.close(&mut ctx).await.unwrap();
}

#[tokio::test]
async fn unode_application_run_wrappers_reach_runtime_error_paths() {
    let mut config = test_config();
    config.http = None;

    let app = UNodeApplication {
        transport_manager: TransportManager::setup(&config).unwrap(),
        config: config.clone(),
        codecs: CodecManager::setup(),
    };
    assert!(app
        .run(
            |_: &mut AlgorithmContext| Ok(()),
            |_: &mut (), _: &mut AlgorithmContext| Ok(()),
            |_: (), _: &mut AlgorithmContext| Ok(()),
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("no implemented transport"));

    let transport_manager = TransportManager::setup(&config).unwrap();
    let app = UNodeApplication {
        config,
        transport_manager,
        codecs: CodecManager::setup(),
    };
    assert!(app
        .run_with_options(
            |_: &mut AlgorithmContext| Ok(()),
            |_: &mut (), _: &mut AlgorithmContext| Ok(()),
            |_: (), _: &mut AlgorithmContext| Ok(()),
            RunOptions::default(),
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("no implemented transport"));
}

#[tokio::test]
async fn application_setup_from_package_runtime_paths_and_run_error_path_work() {
    let dir = temp_dir("kt-node-setup-test");
    let package_path = dir.join("package.ktm.json");
    let runtime_path = dir.join("runtime.json");
    fs::write(
        &package_path,
        r#"{
          "schemaVersion": "4",
          "metadata": { "name": "node" },
          "dataflow": {
            "inputs": [{ "name": "in", "datatype": "kt/common/int64_value" }],
            "outputs": [{ "name": "out", "datatype": "kt/common/int64_value" }]
          }
        }"#,
    )
    .unwrap();
    fs::write(
        &runtime_path,
        r#"{
          "schemaVersion": "4",
          "id": "node",
          "package": "package.ktm.json",
          "transport": {
            "http": {
              "bind": { "interface": "127.0.0.1", "port": 8080 },
              "routes": {
                "in": { "mode": "server", "path": "/in", "method": "POST" },
                "out": { "mode": "server", "path": "/out", "method": "GET" }
              }
            }
          }
        }"#,
    )
    .unwrap();

    let app = setup(&package_path, &runtime_path).unwrap();
    assert_eq!(app.config.id, "node");

    let app_from_runtime = setup_from_runtime(&runtime_path).unwrap();
    assert_eq!(app_from_runtime.config.package_path, package_path);

    let bad_runtime = dir.join("bad_runtime.json");
    fs::write(
        &bad_runtime,
        r#"{ "schemaVersion": "4", "id": "node", "package": "missing.ktm.json", "transport": {} }"#,
    )
    .unwrap();
    let err = match setup_from_runtime(&bad_runtime) {
        Ok(_) => panic!("setup_from_runtime unexpectedly succeeded"),
        Err(err) => err,
    };
    assert!(err.to_string().contains("failed to read package"));

    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn live_event_driven_node_accepts_http_input_and_publishes_output() {
    let port = reserve_local_port();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut config = test_config();
    config.http = Some(HttpServerConfig {
        bind: addr,
        routes: vec![
            HttpChannelRoute {
                channel: ChannelName::from("in"),
                direction: ChannelDirection::Input,
                method: http::Method::POST,
                path: "/in".to_string(),
            },
            HttpChannelRoute {
                channel: ChannelName::from("out"),
                direction: ChannelDirection::Output,
                method: http::Method::GET,
                path: "/out".to_string(),
            },
        ],
    });

    let transport_manager = TransportManager::setup(&config).unwrap();
    let node = UNode::new(
        config,
        transport_manager,
        CallbackAlgorithm::new(
            |_: &mut AlgorithmContext| Ok(()),
            |_: &mut (), ctx: &mut AlgorithmContext| {
                if let Some(input) = ctx.get("in", GetMode::One)?.one()? {
                    ctx.set("out", input.value)?;
                }
                Ok(())
            },
            |_: (), _: &mut AlgorithmContext| Ok(()),
        ),
        CodecManager::setup(),
    );

    let task = tokio::spawn(async move { node.run().await });
    wait_for_health(addr).await;

    let post = python_http(addr, "POST", "/in", "ping").await;
    assert!(post.contains("202 Accepted"), "POST response: {post:?}");

    let mut output = String::new();
    for _ in 0..50 {
        output = python_http(addr, "GET", "/out", "").await;
        if output.contains("200 OK") && output.ends_with("ping") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.abort();
    assert!(
        output.contains("200 OK") && output.ends_with("ping"),
        "GET output response: {output:?}"
    );
}

#[test]
fn metrics_registry_snapshot_includes_execution_ports_buffers_and_ordered_stages() {
    let config = test_config();
    let execution = AlgorithmExecution::EventDriven;
    let metrics = MetricsRegistry::new(&config, &execution);
    metrics.set_observability_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 1234));
    metrics.record_step();
    metrics.record_output_set();
    metrics.record_skipped_ticks(3);
    metrics.record_stage_latency(
        "publish",
        Some(&ChannelName::from("out")),
        Duration::from_millis(3),
    );
    metrics.record_stage_latency(
        "receive",
        Some(&ChannelName::from("in")),
        Duration::from_millis(1),
    );
    metrics.record_stage_latency("algorithm", None, Duration::from_millis(2));

    let (tx, _rx) = lossy_sample_buffer::<TimedSample<MessageFrame>>(BufferOptions::new(
        2,
        BufferTreatment::DropOld,
    ));
    metrics.register_buffer(
        "in:raw",
        Some(&ChannelName::from("in")),
        "input",
        "receive",
        BufferOptions::new(2, BufferTreatment::DropOld),
        tx.stats_handle(),
    );
    tx.enqueue_with_size(
        TimedSample::now(MessageFrame::new(Bytes::from_static(b"abc"))),
        3,
    );

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.execution.mode, "event_driven");
    assert_eq!(snapshot.observability_addr.as_deref(), Some("0.0.0.0:1234"));
    assert_eq!(snapshot.metrics.algorithm_steps, 1);
    assert_eq!(snapshot.metrics.outputs_set, 1);
    assert_eq!(snapshot.metrics.skipped_ticks_total, 3);
    assert_eq!(snapshot.stage_latencies[0].stage, "receive");
    assert_eq!(snapshot.stage_latencies[1].stage, "algorithm");
    assert_eq!(snapshot.stage_latencies[2].stage, "publish");
    assert!(snapshot
        .channels
        .iter()
        .any(|port| port.name == "__kt_metrics"));
    assert_eq!(snapshot.buffers[0].name, "in:raw");
    assert_eq!(snapshot.buffers[0].accepted, 1);
}

#[test]
fn render_metrics_html_contains_live_dashboard_and_mode_controls() {
    let snapshot =
        MetricsRegistry::new(&test_config(), &AlgorithmExecution::EventDriven).snapshot();
    let html = render_metrics_html(&snapshot);

    assert!(html.contains("fetch('/metrics.json'"));
    assert!(html.contains("total path"));
    assert!(html.contains("execution-mode"));
    assert!(html.contains("fixed-only"));
    assert!(html.contains("table-wrap"));
}

#[test]
fn startup_banner_renders_compact_title_and_ports() {
    let config = test_config();
    let banner = render_startup_banner(&config, &AlgorithmExecution::EventDriven);

    assert!(banner.contains("KINEMATIC TREES"));
    assert!(banner.contains("event_driven"));
    assert!(banner.contains("channels"));
    assert!(banner.contains("runtime topology"));
    assert!(banner.contains("in"));
    assert!(banner.contains("out"));
}

#[test]
fn input_channel_latch_reads_are_non_consuming() {
    let (tx, rx) = lossy_sample_buffer(BufferOptions::new(1, BufferTreatment::Latch));
    let mut channel = InputChannel::new(rx, BufferTreatment::Latch, Some(Duration::from_millis(1)));
    tx.enqueue_with_size(
        TimedSample::now(NamedInput {
            channel: ChannelName::from("in"),
            value: MessageFrame::new(Bytes::from_static(b"x")),
        }),
        1,
    );

    assert_eq!(
        channel.pop_next_fresh().unwrap().value.value.bytes,
        Bytes::from_static(b"x")
    );
    assert_eq!(
        channel.pop_next_fresh().unwrap().value.value.bytes,
        Bytes::from_static(b"x")
    );
}

fn timed_input(port: &str, bytes: &'static [u8]) -> TimedSample<NamedInput<MessageFrame>> {
    TimedSample::now(NamedInput {
        channel: ChannelName::from(port),
        value: MessageFrame::new(Bytes::from_static(bytes)),
    })
}

fn timed_source_input(
    port: &str,
    bytes: &'static [u8],
    meta: SourceMeta,
) -> TimedSample<SourceInputFrame> {
    TimedSample::now(SourceInputFrame {
        input: NamedInput {
            channel: ChannelName::from(port),
            value: MessageFrame::new(Bytes::from_static(bytes)),
        },
        meta,
    })
}

fn context_with_input(
    port: &str,
    treatment: BufferTreatment,
    capacity: usize,
    freshness: Option<Duration>,
) -> (
    AlgorithmContext,
    Arc<LossySampleBuffer<TimedSample<NamedInput<MessageFrame>>>>,
) {
    let (tx, rx) = lossy_sample_buffer(BufferOptions::new(capacity, treatment));
    let mut inputs = HashMap::new();
    inputs.insert(
        ChannelName::from(port),
        InputChannel::new(rx, treatment, freshness),
    );
    let mut input_shapes = HashMap::new();
    input_shapes.insert(
        ChannelName::from(port),
        kt_transport::api::ChannelShape::from_datatype(kt_messages::scalar::int64_value::DATATYPE)
            .unwrap(),
    );
    (
        AlgorithmContext::new(
            inputs,
            HashMap::new(),
            input_shapes,
            HashMap::new(),
            Arc::new(Notify::new()),
            close_requested_for_tests(),
            MetricsRegistry::for_tests(),
        ),
        tx,
    )
}

#[test]
fn context_get_reads_fifo_and_errors_on_unknown_input() {
    let (mut ctx, input) = context_with_input("in", BufferTreatment::DropOld, 4, None);
    input.enqueue_with_size(timed_input("in", b"one"), 3);
    input.enqueue_with_size(timed_input("in", b"two"), 3);

    assert_eq!(
        ctx.get("in", GetMode::One)
            .unwrap()
            .one()
            .unwrap()
            .unwrap()
            .value
            .bytes,
        Bytes::from_static(b"one")
    );
    assert_eq!(
        ctx.get("in", GetMode::One)
            .unwrap()
            .one()
            .unwrap()
            .unwrap()
            .value
            .bytes,
        Bytes::from_static(b"two")
    );
    assert!(ctx
        .get("in", GetMode::One)
        .unwrap()
        .one()
        .unwrap()
        .is_none());
    assert!(ctx
        .get("missing", GetMode::One)
        .unwrap_err()
        .to_string()
        .contains("unknown input"));
}

#[test]
fn context_get_rejects_shape_mode_mismatches() {
    let (mut single_ctx, single_input) =
        context_with_input("single", BufferTreatment::DropOld, 4, None);
    single_input.enqueue_with_size(timed_input("single", b"one"), 3);
    assert!(single_ctx
        .get("single", GetMode::One)
        .unwrap()
        .one()
        .unwrap()
        .is_some());
    assert!(single_ctx
        .get("single", GetMode::One)
        .unwrap()
        .samples()
        .unwrap_err()
        .to_string()
        .contains("single-source"));

    let tx = Arc::new(MultiSourceBuffer::new(BufferOptions::new(
        4,
        BufferTreatment::DropOld,
    )));
    let mut inputs = HashMap::new();
    inputs.insert(
        ChannelName::from("multi"),
        InputChannel::new_multi(tx.clone(), BufferTreatment::DropOld, None),
    );
    let mut input_shapes = HashMap::new();
    input_shapes.insert(
        ChannelName::from("multi"),
        kt_transport::api::ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap(),
    );
    let mut multi_ctx = AlgorithmContext::new(
        inputs,
        HashMap::new(),
        input_shapes,
        HashMap::new(),
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );
    tx.enqueue_with_size(
        SourceId::new("default").unwrap(),
        timed_source_input("multi", b"frame", SourceMeta::default()),
        5,
    );
    assert!(multi_ctx
        .get("multi", GetMode::One)
        .unwrap_err()
        .to_string()
        .contains("only supports get(mode=all_available)"));
    let samples = multi_ctx
        .get("multi", GetMode::AllAvailable)
        .unwrap()
        .samples()
        .unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].meta, SourceMeta::default());
}

#[test]
fn context_get_returns_source_samples_for_multi_input() {
    let buffer = Arc::new(MultiSourceBuffer::new(BufferOptions::new(
        4,
        BufferTreatment::DropOld,
    )));
    buffer.enqueue_with_size(
        SourceId::new("front_left").unwrap(),
        timed_source_input("vision", b"left", SourceMeta::default()),
        4,
    );
    buffer.enqueue_with_size(
        SourceId::new("front_right").unwrap(),
        timed_source_input("vision", b"right", SourceMeta::default()),
        5,
    );

    let mut inputs = HashMap::new();
    inputs.insert(
        ChannelName::from("vision"),
        InputChannel::new_multi(buffer, BufferTreatment::DropOld, None),
    );
    let mut input_shapes = HashMap::new();
    input_shapes.insert(
        ChannelName::from("vision"),
        kt_transport::api::ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap(),
    );
    let mut ctx = AlgorithmContext::new(
        inputs,
        HashMap::new(),
        input_shapes,
        HashMap::new(),
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );

    let samples = ctx
        .get("vision", GetMode::AllAvailable)
        .unwrap()
        .samples()
        .unwrap();
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[0].source.as_str(), "front_left");
    assert_eq!(samples[0].value.bytes, Bytes::from_static(b"left"));
    assert_eq!(samples[1].source.as_str(), "front_right");
    assert_eq!(samples[1].value.bytes, Bytes::from_static(b"right"));
}

#[test]
fn context_get_preserves_multi_source_metadata() {
    let buffer = Arc::new(MultiSourceBuffer::new(BufferOptions::new(
        4,
        BufferTreatment::DropOld,
    )));
    buffer.enqueue_with_size(
        SourceId::new("front_left").unwrap(),
        timed_source_input(
            "vision",
            b"left",
            SourceMeta {
                label: Some("camera-left".to_string()),
                endpoint: Some("kt_lan:10.0.0.2:47889".to_string()),
                clock: None,
                received_unix_ns: Some(123_456),
            },
        ),
        4,
    );
    buffer.enqueue_with_size(
        SourceId::new("front_right").unwrap(),
        timed_source_input(
            "vision",
            b"right",
            SourceMeta {
                label: Some("camera-right".to_string()),
                endpoint: Some("kt_lan:10.0.0.3:47889".to_string()),
                clock: None,
                received_unix_ns: Some(654_321),
            },
        ),
        5,
    );

    let mut inputs = HashMap::new();
    inputs.insert(
        ChannelName::from("vision"),
        InputChannel::new_multi(buffer, BufferTreatment::DropOld, None),
    );
    let mut input_shapes = HashMap::new();
    input_shapes.insert(
        ChannelName::from("vision"),
        kt_transport::api::ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap(),
    );
    let mut ctx = AlgorithmContext::new(
        inputs,
        HashMap::new(),
        input_shapes,
        HashMap::new(),
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );

    let samples = ctx
        .get("vision", GetMode::AllAvailable)
        .unwrap()
        .samples()
        .unwrap();
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[0].source.as_str(), "front_left");
    assert_eq!(samples[0].observed_at, samples[0].observed_at);
    assert_eq!(samples[0].meta.label.as_deref(), Some("camera-left"));
    assert_eq!(samples[0].meta.received_unix_ns, Some(123_456));
    assert_eq!(samples[1].source.as_str(), "front_right");
    assert_eq!(
        samples[1].meta.endpoint.as_deref(),
        Some("kt_lan:10.0.0.3:47889")
    );
    assert_eq!(samples[1].meta.received_unix_ns, Some(654_321));
}

#[tokio::test]
async fn kt_shm_multi_source_metadata_has_no_network_clock_snapshot() {
    let buffer = Arc::new(MultiSourceBuffer::new(BufferOptions::new(
        4,
        BufferTreatment::DropOld,
    )));
    let handler = NodeTransportHandler {
        raw_inputs: Arc::new(HashMap::from([(
            ChannelName::from("vision"),
            InputIngress::Multi {
                decode_pool: None,
                buffer: buffer.clone(),
                treatment: BufferTreatment::DropOld,
                freshness: None,
                algorithm_wake: Arc::new(AlgorithmWake::default()),
            },
        )])),
        latch: OutputLatch::default(),
        metrics: MetricsRegistry::for_tests(),
    };

    <NodeTransportHandler as KtShmChannelHandler>::handle_input_from_with_meta(
        &handler,
        ChannelName::from("vision"),
        SourceId::new("local_camera").unwrap(),
        MessageFrame::new(Bytes::from_static(b"frame")),
        SourceMeta {
            label: Some("camera-service".to_string()),
            endpoint: Some("kt_shm:camera-service".to_string()),
            clock: None,
            received_unix_ns: Some(42),
        },
    )
    .await
    .unwrap();

    let mut inputs = HashMap::new();
    inputs.insert(
        ChannelName::from("vision"),
        InputChannel::new_multi(buffer, BufferTreatment::DropOld, None),
    );
    let mut input_shapes = HashMap::new();
    input_shapes.insert(
        ChannelName::from("vision"),
        kt_transport::api::ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap(),
    );
    let mut ctx = AlgorithmContext::new(
        inputs,
        HashMap::new(),
        input_shapes,
        HashMap::new(),
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );

    let samples = ctx
        .get("vision", GetMode::AllAvailable)
        .unwrap()
        .samples()
        .unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].source.as_str(), "local_camera");
    assert_eq!(
        samples[0].meta.endpoint.as_deref(),
        Some("kt_shm:camera-service")
    );
    assert_eq!(samples[0].meta.received_unix_ns, Some(42));
    assert!(
        samples[0].meta.clock.is_none(),
        "kt_shm must not synthesize network RTT/skew"
    );
}

#[test]
fn context_get_policies_count_and_all_available() {
    let (mut ctx, input) = context_with_input("in", BufferTreatment::DropOld, 4, None);
    for bytes in [b"a" as &'static [u8], b"b", b"c"] {
        input.enqueue_with_size(timed_input("in", bytes), bytes.len());
    }

    let first_two = ctx.get("in", GetMode::Count(2)).unwrap().singles().unwrap();
    assert_eq!(first_two.len(), 2);
    assert_eq!(first_two[0].value.bytes, Bytes::from_static(b"a"));
    assert_eq!(first_two[1].value.bytes, Bytes::from_static(b"b"));

    let rest = ctx
        .get("in", GetMode::AllAvailable)
        .unwrap()
        .singles()
        .unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].value.bytes, Bytes::from_static(b"c"));
}

#[test]
fn context_get_discards_stale_queue_samples_before_read() {
    let (mut ctx, input) = context_with_input(
        "in",
        BufferTreatment::DropOld,
        4,
        Some(Duration::from_nanos(0)),
    );
    input.enqueue_with_size(timed_input("in", b"stale"), 5);

    assert!(ctx
        .get("in", GetMode::One)
        .unwrap()
        .one()
        .unwrap()
        .is_none());
    assert_eq!(input.stats_handle().snapshot().dropped_stale, 1);
}

#[test]
fn context_set_writes_output_buffer_and_updates_metrics() {
    let (output, mut receiver) =
        lossy_sample_buffer(BufferOptions::new(2, BufferTreatment::DropOld));
    let mut outputs = HashMap::new();
    outputs.insert(ChannelName::from("out"), output);
    let mut output_shapes = HashMap::new();
    output_shapes.insert(
        ChannelName::from("out"),
        kt_transport::api::ChannelShape::from_datatype(kt_messages::scalar::int64_value::DATATYPE)
            .unwrap(),
    );
    let mut ctx = AlgorithmContext::new(
        HashMap::new(),
        outputs,
        HashMap::new(),
        output_shapes,
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );

    ctx.set("out", MessageFrame::new(Bytes::from_static(b"payload")))
        .unwrap();
    assert_eq!(ctx.metrics().outputs_set, 1);
    let sample = receiver.pop_next().unwrap();
    assert_eq!(sample.value.channel.as_str(), "out");
    assert_eq!(sample.value.source.as_str(), "default");
    assert_eq!(sample.value.value.bytes, Bytes::from_static(b"payload"));
}

#[test]
fn context_set_source_and_set_samples_write_multi_output_sources() {
    let (output, mut receiver) =
        lossy_sample_buffer(BufferOptions::new(4, BufferTreatment::DropOld));
    let mut outputs = HashMap::new();
    outputs.insert(ChannelName::from("out"), output);
    let mut output_shapes = HashMap::new();
    output_shapes.insert(
        ChannelName::from("out"),
        kt_transport::api::ChannelShape::from_datatype("[]kt/common/blob_sample").unwrap(),
    );
    let mut ctx = AlgorithmContext::new(
        HashMap::new(),
        outputs,
        HashMap::new(),
        output_shapes,
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );

    let err = ctx
        .set("out", MessageFrame::new(Bytes::from_static(b"wrong")))
        .unwrap_err();
    assert!(err.to_string().contains("set_source()"));

    ctx.set_source(
        "out",
        "front_left",
        MessageFrame::new(Bytes::from_static(b"left")),
    )
    .unwrap();
    ctx.set_samples(
        "out",
        vec![SourceSample::new(
            SourceId::new("front_right").unwrap(),
            MessageFrame::new(Bytes::from_static(b"right")),
        )],
    )
    .unwrap();

    let left = receiver.pop_next().unwrap().value;
    let right = receiver.pop_next().unwrap().value;
    assert_eq!(left.source.as_str(), "front_left");
    assert_eq!(left.value.bytes, Bytes::from_static(b"left"));
    assert_eq!(right.source.as_str(), "front_right");
    assert_eq!(right.value.bytes, Bytes::from_static(b"right"));
    assert_eq!(ctx.metrics().outputs_set, 2);
}

#[test]
fn context_close_status_and_internal_metrics_recording_work() {
    let mut ctx = AlgorithmContext::new(
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        Arc::new(Notify::new()),
        close_requested_for_tests(),
        MetricsRegistry::for_tests(),
    );
    assert!(!ctx.status().closing);
    assert!(!ctx.is_closing());
    ctx.record_step();
    ctx.record_skipped_ticks(4);
    ctx.record_stage_latency("algorithm", None, Duration::from_millis(7));
    ctx.close();

    let snapshot = ctx.metrics_snapshot();
    assert!(ctx.status().closing);
    assert!(ctx.is_closing());
    assert_eq!(snapshot.metrics.algorithm_steps, 1);
    assert_eq!(snapshot.metrics.skipped_ticks_total, 4);
    assert_eq!(snapshot.stage_latencies[0].average_ms, 7.0);
}

#[test]
fn algorithm_wake_coalesces_pending_and_running_triggers() {
    let wake = AlgorithmWake::default();
    wake.trigger();
    wake.trigger();
    assert_eq!(wake.drain_skipped(), 1);
    wake.start_step();
    wake.trigger();
    wake.end_step();
    assert_eq!(wake.drain_skipped(), 1);
    assert_eq!(wake.drain_skipped(), 0);
}

#[test]
fn fixed_rate_missed_tick_calculation_skips_overruns_only() {
    let scheduled = tokio::time::Instant::now();
    let period = Duration::from_millis(10);

    assert_eq!(fixed_rate_missed_ticks(scheduled, scheduled, period), 0);
    assert_eq!(
        fixed_rate_missed_ticks(scheduled + Duration::from_millis(9), scheduled, period),
        0
    );
    assert_eq!(
        fixed_rate_missed_ticks(scheduled + period, scheduled, period),
        0
    );
    assert_eq!(
        fixed_rate_missed_ticks(scheduled + Duration::from_millis(21), scheduled, period),
        2
    );
    assert_eq!(
        fixed_rate_missed_ticks(scheduled + Duration::from_millis(39), scheduled, period),
        3
    );
}

#[test]
fn open_decode_codec_session_honors_resolved_codec_id() {
    let codecs = CodecManager::setup();
    let channel = ChannelName::from("vision");
    assert!(open_decode_codec_session(
        &codecs,
        &channel,
        datatypes::VISION_IMAGE_SAMPLE,
        "ffmpeg.image_sample",
        kt_codecs::CodecOptions::default(),
    )
    .is_ok());

    let err = match open_decode_codec_session(
        &codecs,
        &channel,
        datatypes::VISION_IMAGE_SAMPLE,
        "wrong.codec",
        kt_codecs::CodecOptions::default(),
    ) {
        Ok(_) => panic!("wrong codec id unexpectedly opened a codec session"),
        Err(err) => err,
    };
    assert!(err.to_string().contains(
        "no registered decoder 'wrong.codec' supports datatype 'kt/vision/image_sample'"
    ));
}

#[test]
fn rendering_helpers_cover_codec_and_truncation_paths() {
    let mut config = test_config();
    config.channels.insert(
        ChannelName::from("very_long_input_name_that_should_truncate"),
        ResolvedChannelConfig {
            direction: ChannelDirection::Input,
            transport: RuntimeTransportKind::Http,
            datatype: datatypes::VISION_IMAGE_SAMPLE.to_string(),
            element_datatype: datatypes::VISION_IMAGE_SAMPLE.to_string(),
            shape: kt_transport::api::ChannelShape::from_datatype(datatypes::VISION_IMAGE_SAMPLE)
                .unwrap(),
            pipeline: ChannelPipeline::Codec {
                codec_id: "ffmpeg.image_sample".to_string(),
            },
            codec_options: Default::default(),
            timing: None,
            buffer: RuntimeBuffer {
                capacity: 3,
                treatment: RuntimeBufferTreatment::DropNew,
                freshness_ms: None,
            },
        },
    );

    assert_eq!(short_datatype("kt/common/int64_value"), "int64_value");
    assert_eq!(short_datatype("plain"), "plain");
    assert!(truncate_cell("abcdef", 4).contains('…'));
    assert!(describe_pipeline(&ChannelPipeline::Codec {
        codec_id: "ffmpeg.image_sample".to_string(),
    })
    .contains("ffmpeg.image_sample"));
    let topology = render_terminal_topology(&config);
    assert!(topology.contains("ffmpeg.image_sample"));
    assert!(topology.contains("metrics channel"));
    let table = render_ports_table(&config);
    assert!(table.contains('…'));
}

#[test]
fn buffer_options_force_latch_capacity_to_one_and_convert_freshness() {
    let options = buffer_options(
        &ChannelName::from("latched"),
        &RuntimeBuffer {
            capacity: 99,
            treatment: RuntimeBufferTreatment::Latch,
            freshness_ms: Some(123),
        },
    )
    .unwrap();
    assert_eq!(options.capacity, 1);
    assert_eq!(options.treatment, BufferTreatment::Latch);
    assert_eq!(
        freshness_duration(&RuntimeBuffer {
            capacity: 1,
            treatment: RuntimeBufferTreatment::DropOld,
            freshness_ms: Some(123),
        })
        .unwrap(),
        Some(Duration::from_millis(123))
    );
}

#[test]
fn stale_for_queue_respects_treatment_and_freshness() {
    let sample = TimedSample {
        value: MessageFrame::new(Bytes::new()),
        observed_at: Instant::now() - Duration::from_millis(5),
    };
    assert!(stale_for_queue(
        &sample,
        BufferTreatment::DropOld,
        Some(Duration::from_millis(1))
    ));
    assert!(!stale_for_queue(&sample, BufferTreatment::DropOld, None));
    assert!(!stale_for_queue(
        &sample,
        BufferTreatment::Latch,
        Some(Duration::from_millis(1))
    ));
}

#[tokio::test]
async fn node_transport_handler_accepts_direct_inputs_and_reports_missing_ports() {
    let (buffer, mut receiver) =
        lossy_sample_buffer(BufferOptions::new(2, BufferTreatment::DropOld));
    let wake = Arc::new(AlgorithmWake::default());
    let mut inputs = HashMap::new();
    inputs.insert(
        ChannelName::from("in"),
        InputIngress::Direct {
            buffer,
            treatment: BufferTreatment::DropOld,
            freshness: None,
            algorithm_wake: wake.clone(),
        },
    );
    let handler = NodeTransportHandler {
        raw_inputs: Arc::new(inputs),
        latch: OutputLatch::default(),
        metrics: MetricsRegistry::for_tests(),
    };

    assert!(HttpChannelHandler::handle_input(
        &handler,
        ChannelName::from("missing"),
        MessageFrame::new(Bytes::new())
    )
    .await
    .unwrap_err()
    .to_string()
    .contains("no raw input buffer"));
    assert!(HttpChannelHandler::handle_input(
        &handler,
        ChannelName::from("in"),
        MessageFrame::new(Bytes::from_static(b"abc"))
    )
    .await
    .unwrap()
    .is_none());
    let sample = receiver.pop_next().unwrap();
    assert_eq!(sample.value.channel.as_str(), "in");
    assert_eq!(sample.value.value.bytes, Bytes::from_static(b"abc"));
    assert_eq!(
        handler.metrics.snapshot().stage_latencies[0].stage,
        "receive"
    );
    assert_eq!(wake.drain_skipped(), 0);
}

#[tokio::test]
async fn node_transport_handler_accepts_codec_inputs_without_waking_algorithm() {
    let (buffer, mut receiver) =
        lossy_sample_buffer(BufferOptions::new(2, BufferTreatment::DropOld));
    let mut inputs = HashMap::new();
    inputs.insert(
        ChannelName::from("vision"),
        InputIngress::Codec {
            buffer,
            treatment: BufferTreatment::DropOld,
            freshness: None,
        },
    );
    let handler = NodeTransportHandler {
        raw_inputs: Arc::new(inputs),
        latch: OutputLatch::default(),
        metrics: MetricsRegistry::for_tests(),
    };

    HttpChannelHandler::handle_input(
        &handler,
        ChannelName::from("vision"),
        MessageFrame::new(Bytes::from_static(b"raw")),
    )
    .await
    .unwrap();
    assert_eq!(
        receiver.pop_next().unwrap().value.bytes,
        Bytes::from_static(b"raw")
    );
}

#[tokio::test]
async fn metrics_http_handler_serves_json_html_content_types_and_rejects_input() {
    let handler = MetricsHttpHandler {
        metrics: MetricsRegistry::new(&test_config(), &AlgorithmExecution::EventDriven),
    };

    assert!(handler
        .handle_input(
            ChannelName::from(METRICS_JSON_PORT),
            MessageFrame::new(Bytes::new())
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("does not accept input"));
    assert_eq!(
        handler.get_output_content_type(&ChannelName::from(METRICS_JSON_PORT)),
        "application/json"
    );
    assert_eq!(
        handler.get_output_content_type(&ChannelName::from(METRICS_HTML_PORT)),
        "text/html; charset=utf-8"
    );
    assert_eq!(
        handler.get_output_content_type(&ChannelName::from("other")),
        "application/octet-stream"
    );
    let json = handler
        .get_output(&ChannelName::from(METRICS_JSON_PORT))
        .unwrap();
    assert!(std::str::from_utf8(&json)
        .unwrap()
        .contains("kt/observability/node_metrics"));
    let html = handler
        .get_output(&ChannelName::from(METRICS_HTML_PORT))
        .unwrap();
    assert!(std::str::from_utf8(&html)
        .unwrap()
        .contains("KINEMATIC TREES"));
    assert!(handler.get_output(&ChannelName::from("other")).is_none());
}
