use std::{
    env,
    fmt::Write as _,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, Result};
use async_trait::async_trait;
use bytes::Bytes;
use kt_common::{ChannelDirection, ChannelName, MessageFrame};
use kt_messages::{datatypes, observability::node_metrics};
use kt_transport::http::{HttpChannelHandler, HttpChannelRoute, HttpServerConfig, HttpTransport};
use kt_transport::{
    api::{ChannelShape, SourceMapping, WireShape},
    kt_shm::{KtShmChannelHandler, KtShmChannelRoute, KtShmConfig, KtShmTransport},
};
use tokio::sync::Notify;

use crate::config::{ChannelPipeline, ResolvedNodeConfig};

use super::{AlgorithmExecution, MetricsRegistry, NodeMetricsSnapshot};

pub(super) const METRICS_HTML_PORT: &str = "__kt_metrics_html";
pub(super) const METRICS_JSON_PORT: &str = "__kt_metrics_json";
const NODE_METRICS_SAMPLE_PORT: &str = "__kt_node_metrics_sample";

#[derive(Clone)]
pub(super) struct MetricsHttpHandler {
    pub(super) metrics: MetricsRegistry,
}

#[async_trait]
impl HttpChannelHandler for MetricsHttpHandler {
    async fn handle_input(
        &self,
        port: ChannelName,
        _frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        bail!("metrics channel does not accept input on channel '{port}'")
    }

    fn get_output(&self, port: &ChannelName) -> Option<Bytes> {
        if port.as_str() == METRICS_JSON_PORT {
            serde_json::to_vec_pretty(&self.metrics.snapshot())
                .ok()
                .map(Bytes::from)
        } else if port.as_str() == METRICS_HTML_PORT {
            Some(Bytes::from(render_metrics_html(&self.metrics.snapshot())))
        } else {
            None
        }
    }

    fn get_output_content_type(&self, port: &ChannelName) -> &'static str {
        if port.as_str() == METRICS_JSON_PORT {
            "application/json"
        } else if port.as_str() == METRICS_HTML_PORT {
            "text/html; charset=utf-8"
        } else {
            "application/octet-stream"
        }
    }
}

pub(super) fn spawn_metrics_channel(metrics: MetricsRegistry, close_notify: Arc<Notify>) {
    let metrics_node_id = advertised_node_id(&metrics.node_id());
    let config = HttpServerConfig {
        bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        routes: vec![
            HttpChannelRoute {
                channel: METRICS_HTML_PORT.into(),
                direction: ChannelDirection::Output,
                method: http::Method::GET,
                path: "/metrics".to_string(),
            },
            HttpChannelRoute {
                channel: METRICS_JSON_PORT.into(),
                direction: ChannelDirection::Output,
                method: http::Method::GET,
                path: "/metrics.json".to_string(),
            },
        ],
    };
    let handler = MetricsHttpHandler {
        metrics: metrics.clone(),
    };
    let shutdown_notify = close_notify.clone();
    let metrics_sample_notify = close_notify.clone();
    tokio::spawn(async move {
        if let Err(err) = HttpTransport::new(config, handler)
            .serve_until_after_bind(
                async move { shutdown_notify.notified().await },
                move |addr| {
                    metrics.set_observability_addr(addr);
                    spawn_node_metrics_publisher(metrics.clone(), metrics_sample_notify.clone());
                    println!(
                        "\nobservability ready\n───────────────────\nmetrics page: http://{addr}/metrics\nmetrics json: http://{addr}/metrics.json\nmetrics shm: kt/observability/{}/node_metrics\n",
                        sanitize_service_component(&metrics_node_id)
                    );
                    tracing::info!(addr = %addr, datatype = datatypes::NODE_METRICS, "kt metrics channel listening");
                },
            )
            .await
        {
            tracing::warn!(error = ?err, "metrics channel stopped with error");
        }
    });
}

#[derive(Clone)]
struct NodeMetricsSampleHandler {
    metrics: MetricsRegistry,
    advertised_node_id: String,
}

#[async_trait]
impl KtShmChannelHandler for NodeMetricsSampleHandler {
    async fn handle_input(
        &self,
        port: ChannelName,
        _frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        bail!("node metrics channel does not accept input on channel '{port}'")
    }

    fn get_output(&self, port: &ChannelName) -> Option<Bytes> {
        (port.as_str() == NODE_METRICS_SAMPLE_PORT)
            .then(|| build_node_metrics_payload(&self.metrics.snapshot(), &self.advertised_node_id))
    }
}

fn spawn_node_metrics_publisher(metrics: MetricsRegistry, close_notify: Arc<Notify>) {
    let node_id = advertised_node_id(&metrics.node_id());
    let service_node_id = sanitize_service_component(&node_id);
    let config = KtShmConfig {
        routes: vec![KtShmChannelRoute {
            channel: NODE_METRICS_SAMPLE_PORT.into(),
            direction: ChannelDirection::Output,
            shape: ChannelShape::from_datatype(node_metrics::DATATYPE)
                .expect("static node metrics datatype is valid"),
            wire_shape: WireShape::Element,
            source_mapping: SourceMapping::Default,
            service: format!("kt/observability/{service_node_id}/node_metrics"),
            subscriber_buffer_size: 4,
            max_sample_size: 256 * 1024,
            publish_duplicates: false,
        }],
        poll_interval: Duration::from_millis(250),
        discovery_interval: Duration::from_millis(5_000),
    };
    let handler = NodeMetricsSampleHandler {
        metrics,
        advertised_node_id: node_id,
    };
    tokio::spawn(async move {
        if let Err(err) = KtShmTransport::new(config, handler)
            .serve_until(async move { close_notify.notified().await })
            .await
        {
            tracing::warn!(error = ?err, "node metrics publisher stopped with error");
        }
    });
}

fn advertised_node_id(base_node_id: &str) -> String {
    match env::var("KT_STREAM_ID") {
        Ok(stream_id) if !stream_id.trim().is_empty() => {
            format!(
                "{base_node_id}_{}",
                sanitize_service_component(stream_id.trim())
            )
        }
        _ => base_node_id.to_string(),
    }
}

fn sanitize_service_component(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u128::from(u64::MAX)) as u64
}

fn build_node_metrics_payload(snapshot: &NodeMetricsSnapshot, node_id: &str) -> Bytes {
    let channels = snapshot
        .channels
        .iter()
        .map(|channel| node_metrics::ChannelMetricMeta {
            name: &channel.name,
            direction: &channel.direction,
            datatype: &channel.datatype,
            transport: &channel.transport,
            pipeline: &channel.pipeline,
            buffer_capacity: channel.buffer_capacity as u64,
            buffer_treatment: &channel.buffer_treatment,
        })
        .collect::<Vec<_>>();
    let buffers = snapshot
        .buffers
        .iter()
        .map(|buffer| node_metrics::BufferMetricMeta {
            name: &buffer.name,
            channel: buffer.channel.as_deref(),
            direction: &buffer.direction,
            stage: &buffer.stage,
            capacity: buffer.capacity as u64,
            treatment: &buffer.treatment,
            depth: buffer.depth as u64,
            accepted: buffer.accepted,
            accepted_bytes: buffer.accepted_bytes,
            consumed: buffer.consumed,
            consumed_bytes: buffer.consumed_bytes,
            dropped_total: buffer.dropped_total,
            dropped_bytes_total: buffer.dropped_bytes_total,
            dropped_old: buffer.dropped_old,
            dropped_new: buffer.dropped_new,
            dropped_stale: buffer.dropped_stale,
            replaced_latch: buffer.replaced_latch,
            dropped_bytes_old: buffer.dropped_bytes_old,
            dropped_bytes_new: buffer.dropped_bytes_new,
            dropped_bytes_stale: buffer.dropped_bytes_stale,
            replaced_latch_bytes: buffer.replaced_latch_bytes,
            latency_last_ms: buffer.latency_last_ms,
            latency_average_ms: buffer.latency_average_ms,
            latency_max_ms: buffer.latency_max_ms,
            ingress_samples_per_second_5s: buffer.ingress_samples_per_second_5s,
            ingress_mb_per_second_5s: buffer.ingress_mb_per_second_5s,
            egress_samples_per_second_5s: buffer.egress_samples_per_second_5s,
            egress_mb_per_second_5s: buffer.egress_mb_per_second_5s,
        })
        .collect::<Vec<_>>();
    let stage_latencies = snapshot
        .stage_latencies
        .iter()
        .map(|stage| node_metrics::StageLatencyMetricMeta {
            stage: &stage.stage,
            channel: stage.channel.as_deref(),
            count: stage.count,
            last_ms: stage.last_ms,
            average_ms: stage.average_ms,
            max_ms: stage.max_ms,
        })
        .collect::<Vec<_>>();
    node_metrics::build(&node_metrics::NodeMetricsSampleMeta {
        node_id,
        uptime_ms: snapshot.uptime_ms,
        captured_ns: now_ns(),
        execution: node_metrics::ExecutionMetricsMeta {
            mode: &snapshot.execution.mode,
            frequency_hz: snapshot.execution.frequency_hz,
        },
        algorithm_steps: snapshot.metrics.algorithm_steps,
        outputs_set: snapshot.metrics.outputs_set,
        skipped_ticks_total: snapshot.metrics.skipped_ticks_total,
        skipped_ticks_per_second_5s: snapshot.metrics.skipped_ticks_per_second_5s,
        channels: &channels,
        buffers: &buffers,
        stage_latencies: &stage_latencies,
    })
}

pub(super) fn render_metrics_html(snapshot: &NodeMetricsSnapshot) -> String {
    let initial_json = serde_json::to_string(snapshot)
        .unwrap_or_else(|_| "{}".to_string())
        .replace('<', "\\u003c");
    r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>KT Node Metrics</title>
  <style>
    :root {
      color-scheme: dark;
      --bg: #07110b;
      --panel: #0d1b12;
      --panel2: #102519;
      --line: #24462f;
      --text: #d9fbe3;
      --muted: #8db99a;
      --green: #30f26b;
      --blue: #4bb3fd;
      --warn: #ffcc66;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      padding: 22px;
      background: radial-gradient(circle at top left, #12351f, var(--bg) 42%);
      color: var(--text);
      font-family: ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    }
    header { display: flex; justify-content: space-between; align-items: baseline; gap: 16px; margin-bottom: 18px; flex-wrap: wrap; }
    h1 { margin: 0; color: var(--green); letter-spacing: .12em; font-size: 1.35rem; }
    .sub { color: var(--muted); font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
    .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 12px; margin: 16px 0 22px; }
    .card { background: linear-gradient(180deg, var(--panel2), var(--panel)); border: 1px solid var(--line); border-radius: 12px; padding: 13px 15px; box-shadow: 0 8px 24px #0008; }
    .label { color: var(--muted); font-size: .8rem; text-transform: uppercase; letter-spacing: .08em; }
    .value { font-size: 1.45rem; font-weight: 800; margin-top: 4px; font-variant-numeric: tabular-nums; }
    section { background: #07150dcc; border: 1px solid var(--line); border-radius: 14px; padding: 14px; margin-top: 14px; box-shadow: 0 8px 24px #0006; }
    h2 { margin: 0 0 10px; color: var(--green); font-size: 1rem; letter-spacing: .06em; text-align: center; }
    .table-wrap { overflow-x: auto; -webkit-overflow-scrolling: touch; }
    table { border-collapse: collapse; width: 100%; min-width: 760px; font-size: .92rem; }
    th, td { border-bottom: 1px solid #1b3925; padding: 8px 9px; text-align: center; }
    th { color: var(--muted); font-weight: 600; text-transform: uppercase; font-size: .72rem; letter-spacing: .08em; }
    td.num { text-align: center; font-variant-numeric: tabular-nums; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
    .bar-wrap { width: 160px; height: 10px; margin: 0 auto; background: #102418; border-radius: 999px; overflow: hidden; border: 1px solid #1d452a; }
    .bar { height: 100%; min-width: 2px; background: linear-gradient(90deg, var(--green), var(--blue)); border-radius: 999px; transition: width .25s ease; }
    .pill { display: inline-block; border: 1px solid var(--line); border-radius: 999px; padding: 2px 8px; color: var(--text); background: #0b2012; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
    .status { color: var(--green); }
    .stale { color: var(--warn); }
    .total-row td { background: #12351f; color: var(--text); font-weight: 800; border-top: 2px solid var(--green); }
    .total-note { color: var(--muted); font-size: .82rem; margin-top: -4px; margin-bottom: 8px; }
    a { color: var(--blue); }
    @media (max-width: 720px) {
      body { padding: 12px; }
      h1 { font-size: 1.05rem; letter-spacing: .08em; }
      header { align-items: flex-start; }
      .grid { grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px; }
      .card { padding: 10px; }
      .value { font-size: 1.05rem; }
      section { padding: 10px; border-radius: 10px; }
      table { min-width: 680px; font-size: .82rem; }
      th, td { padding: 6px; }
      .bar-wrap { width: 92px; }
      .pill { padding: 1px 6px; }
    }
  </style>
</head>
<body>
  <header>
    <div>
      <h1>KINEMATIC TREES</h1>
      <div class="sub"><span id="node-id">-</span> · <span id="datatype">-</span></div>
    </div>
    <div class="sub"><span id="status" class="status">live</span> · updated <span id="updated-at">never</span> · <a href="/metrics.json">json</a></div>
  </header>

  <div class="grid">
    <div class="card"><div class="label">uptime</div><div class="value" id="uptime">0 ms</div></div>
    <div class="card"><div class="label">execution</div><div class="value" id="execution-mode">event</div></div>
    <div class="card"><div class="label">algorithm steps</div><div class="value" id="steps">0</div></div>
    <div class="card"><div class="label">outputs set</div><div class="value" id="outputs">0</div></div>
    <div class="card fixed-only"><div class="label">frequency</div><div class="value" id="frequency">-</div></div>
    <div class="card fixed-only"><div class="label">skipped ticks</div><div class="value" id="skipped">0</div></div>
    <div class="card fixed-only"><div class="label">skipped/sec, 5s</div><div class="value" id="skipped-rate">0.00</div></div>
  </div>

  <section>
    <h2>Stage latency</h2>
    <div class="total-note">Total row = slowest average input path + algorithm average + slowest average output path.</div>
    <div class="table-wrap"><table>
      <thead><tr><th>Stage</th><th>Port</th><th>Count</th><th>Last ms</th><th>Avg ms</th><th>Max ms</th><th>Avg visual</th></tr></thead>
      <tbody id="stage-body"><tr><td colspan="7">No stage samples yet.</td></tr></tbody>
    </table></div>
  </section>

  <section>
    <h2>Buffers</h2>
    <div class="table-wrap"><table>
      <thead><tr><th>Buffer</th><th>Stage</th><th>Port</th><th>Depth</th><th>In samples/s</th><th>In MB/s</th><th>Out samples/s</th><th>Out MB/s</th><th>Latency avg/max ms</th><th>Dropped</th><th>Old</th><th>New</th><th>Freshness</th><th>Latch</th></tr></thead>
      <tbody id="buffer-body"><tr><td colspan="14">No buffers registered.</td></tr></tbody>
    </table></div>
  </section>

  <section>
    <h2>Channels</h2>
    <div class="table-wrap"><table>
      <thead><tr><th>Name</th><th>Direction</th><th>Datatype</th><th>Transport</th><th>Pipeline</th><th>Capacity</th><th>Treatment</th></tr></thead>
      <tbody id="channel-body"></tbody>
    </table></div>
  </section>

  <script>
    const initial = __INITIAL_JSON__;
    const $ = (id) => document.getElementById(id);
    const fmtInt = (n) => Number(n || 0).toLocaleString();
    const fmtMs = (n) => Number(n || 0).toFixed(3);
    const fmtRate = (n) => Number(n || 0).toFixed(2);
    const fmtMb = (n) => Number(n || 0).toFixed(3);
    const esc = (v) => String(v ?? '').replace(/[&<>"']/g, ch => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[ch]));
    const uptime = (ms) => {
      ms = Number(ms || 0);
      if (ms < 1000) return `${ms} ms`;
      const s = ms / 1000;
      if (s < 60) return `${s.toFixed(1)} s`;
      return `${Math.floor(s / 60)}m ${Math.floor(s % 60)}s`;
    };

    function render(data) {
      $('node-id').textContent = data.node_id || '-';
      $('datatype').textContent = data.datatype || '-';
      $('uptime').textContent = uptime(data.uptime_ms);
      const execution = data.execution || {};
      const isFixedRate = execution.mode === 'fixed_rate';
      $('execution-mode').textContent = isFixedRate ? 'fixed-rate' : 'event';
      $('frequency').textContent = execution.frequency_hz ? `${fmtRate(execution.frequency_hz)} Hz` : '-';
      document.querySelectorAll('.fixed-only').forEach(el => el.style.display = isFixedRate ? '' : 'none');
      $('steps').textContent = fmtInt(data.metrics?.algorithm_steps);
      $('outputs').textContent = fmtInt(data.metrics?.outputs_set);
      $('skipped').textContent = fmtInt(data.metrics?.skipped_ticks_total);
      $('skipped-rate').textContent = fmtRate(data.metrics?.skipped_ticks_per_second_5s);
      $('updated-at').textContent = new Date().toLocaleTimeString();
      $('status').textContent = 'live';
      $('status').className = 'status';

      const stages = data.stage_latencies || [];
      const total = totalLatency(stages);
      const totalRow = total ? `<tr class="total-row">
          <td><span class="pill">total path</span></td>
          <td>${esc(total.channel)}</td>
          <td class="num">-</td>
          <td class="num">-</td>
          <td class="num">${fmtMs(total.average_ms)}</td>
          <td class="num">-</td>
          <td><div class="bar-wrap"><div class="bar" style="width:${Math.max(2, Math.min(160, total.average_ms * 6))}px"></div></div></td>
        </tr>` : '';
      $('stage-body').innerHTML = stages.length ? totalRow + stages.map(stage => {
        const avg = Number(stage.average_ms || 0);
        const width = Math.max(2, Math.min(160, avg * 6));
        return `<tr>
          <td><span class="pill">${esc(stage.stage)}</span></td>
          <td>${esc(stage.channel || 'node')}</td>
          <td class="num">${fmtInt(stage.count)}</td>
          <td class="num">${fmtMs(stage.last_ms)}</td>
          <td class="num">${fmtMs(stage.average_ms)}</td>
          <td class="num">${fmtMs(stage.max_ms)}</td>
          <td><div class="bar-wrap"><div class="bar" style="width:${width}px"></div></div></td>
        </tr>`;
      }).join('') : '<tr><td colspan="7">No stage samples yet.</td></tr>';

      const buffers = data.buffers || [];
      $('buffer-body').innerHTML = buffers.length ? buffers.map(buffer => `<tr>
        <td><span class="pill">${esc(buffer.name)}</span></td>
        <td>${esc(buffer.stage)}</td>
        <td>${esc(buffer.channel || '-')}</td>
        <td class="num">${fmtInt(buffer.depth)} / ${fmtInt(buffer.capacity)}</td>
        <td class="num">${fmtRate(buffer.ingress_samples_per_second_5s)}</td>
        <td class="num">${fmtMb(buffer.ingress_mb_per_second_5s)}</td>
        <td class="num">${fmtRate(buffer.egress_samples_per_second_5s)}</td>
        <td class="num">${fmtMb(buffer.egress_mb_per_second_5s)}</td>
        <td class="num">${fmtMs(buffer.latency_average_ms)} / ${fmtMs(buffer.latency_max_ms)}</td>
        <td class="num">${fmtInt(buffer.dropped_total)}</td>
        <td class="num">${fmtInt(buffer.dropped_old)}</td>
        <td class="num">${fmtInt(buffer.dropped_new)}</td>
        <td class="num">${fmtInt(buffer.dropped_stale)}</td>
        <td class="num">${fmtInt(buffer.replaced_latch)}</td>
      </tr>`).join('') : '<tr><td colspan="14">No buffers registered.</td></tr>';

      $('channel-body').innerHTML = (data.channels || []).map(channel => `<tr>
        <td><span class="pill">${esc(channel.name)}</span></td>
        <td>${esc(channel.direction)}</td>
        <td>${esc(channel.datatype)}</td>
        <td>${esc(channel.transport)}</td>
        <td>${esc(channel.pipeline)}</td>
        <td class="num">${fmtInt(channel.buffer_capacity)}</td>
        <td>${esc(channel.buffer_treatment)}</td>
      </tr>`).join('');
    }

    function totalLatency(stages) {
      const avg = (stage) => Number(stage.average_ms || 0);
      const inputStages = stages.filter(stage => stage.stage === 'receive' || stage.stage === 'decode');
      const outputStages = stages.filter(stage => stage.stage === 'encode' || stage.stage === 'publish');
      const algorithm = stages.find(stage => stage.stage === 'algorithm');
      const inputByChannel = maxAverageByChannel(inputStages);
      const outputByChannel = maxAverageByChannel(outputStages);
      const input = maxEntry(inputByChannel);
      const output = maxEntry(outputByChannel);
      const total = (input?.value || 0) + (algorithm ? avg(algorithm) : 0) + (output?.value || 0);
      if (!total) return null;
      const path = `${input?.channel || 'input'} → algorithm → ${output?.channel || 'output'}`;
      return { average_ms: total, channel: path };
    }

    function maxAverageByChannel(stages) {
      const byChannel = new Map();
      for (const stage of stages) {
        const channel = stage.channel || 'node';
        byChannel.set(channel, (byChannel.get(channel) || 0) + Number(stage.average_ms || 0));
      }
      return byChannel;
    }

    function maxEntry(map) {
      let best = null;
      for (const [channel, value] of map.entries()) {
        if (!best || value > best.value) best = { channel, value };
      }
      return best;
    }

    async function tick() {
      try {
        const res = await fetch('/metrics.json', { cache: 'no-store' });
        if (!res.ok) throw new Error(`${res.status} ${res.statusText}`);
        render(await res.json());
      } catch (err) {
        $('status').textContent = `stale: ${err.message}`;
        $('status').className = 'stale';
      }
    }

    render(initial);
    setInterval(tick, 500);
    tick();
  </script>
</body>
</html>"#
    .replace("__INITIAL_JSON__", &initial_json)
}

pub(super) fn print_startup_banner(config: &ResolvedNodeConfig, execution: &AlgorithmExecution) {
    println!("{}", render_startup_banner(config, execution));
}

pub(super) fn render_startup_banner(
    config: &ResolvedNodeConfig,
    execution: &AlgorithmExecution,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out);
    let _ = writeln!(out, "{}", render_startup_title());
    let _ = writeln!(out);
    let _ = writeln!(out, "{}", render_settings_summary(config, execution));
    let _ = writeln!(out);
    let _ = writeln!(out, "channels");
    let _ = writeln!(out, "────────");
    let _ = writeln!(out, "{}", render_ports_table(config));
    let _ = writeln!(out, "runtime topology");
    let _ = writeln!(out, "────────────────");
    let _ = writeln!(out, "{}", render_terminal_topology(config));
    out
}

fn render_startup_title() -> String {
    const WIDTH: usize = 100;
    let text = format!("KINEMATIC TREES  v{}", env!("CARGO_PKG_VERSION"));
    let pad = WIDTH.saturating_sub(text.len()) / 2;
    format!("\x1b[1;38;5;46m{}{}\x1b[0m", " ".repeat(pad), text)
}

fn render_settings_summary(config: &ResolvedNodeConfig, execution: &AlgorithmExecution) -> String {
    let package = config.package_path.display().to_string();
    format!(
        "node      │ {node}\nalgorithm │ {algorithm}\npackage   │ {package}",
        node = config.id,
        algorithm = execution.describe(),
        package = package,
    )
}

pub(super) fn render_ports_table(config: &ResolvedNodeConfig) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<6} │ {:<14} │ {:<26} │ {:<9} │ {:<22} │ {:<14}",
        "dir", "channel", "datatype", "transport", "pipeline", "buffer"
    );
    let _ = writeln!(
        out,
        "───────┼────────────────┼────────────────────────────┼───────────┼────────────────────────┼────────────────"
    );
    for (name, port) in config.channels.iter() {
        let direction = match port.direction {
            ChannelDirection::Input => "input",
            ChannelDirection::Output => "output",
        };
        let _ = writeln!(
            out,
            "{:<6} │ {:<14} │ {:<26} │ {:<9} │ {:<22} │ {:>3} × {}",
            direction,
            truncate_cell(&name.to_string(), 14),
            truncate_cell(&port.datatype, 26),
            truncate_cell(port.transport.as_str(), 9),
            truncate_cell(&describe_pipeline(&port.pipeline), 22),
            port.buffer.capacity,
            port.buffer.treatment.as_str(),
        );
    }
    out
}

pub(super) fn truncate_cell(value: &str, width: usize) -> String {
    let mut chars = value.chars();
    let mut out = String::new();
    for _ in 0..width {
        let Some(ch) = chars.next() else {
            return format!("{value:<width$}");
        };
        out.push(ch);
    }
    if chars.next().is_some() && width > 1 {
        out.truncate(width - 1);
        out.push('…');
    }
    out
}

pub(super) fn describe_pipeline(pipeline: &ChannelPipeline) -> String {
    match pipeline {
        ChannelPipeline::Direct => "direct".to_string(),
        ChannelPipeline::Codec { codec_id } => format!("codec({codec_id})"),
    }
}

pub(super) fn render_terminal_topology(config: &ResolvedNodeConfig) -> String {
    let inputs: Vec<_> = config
        .channels
        .iter()
        .filter(|(_, port)| port.direction == ChannelDirection::Input)
        .collect();
    let outputs: Vec<_> = config
        .channels
        .iter()
        .filter(|(_, port)| port.direction == ChannelDirection::Output)
        .collect();
    let rows = inputs.len().max(outputs.len()).max(1);
    let mut out = String::new();
    let _ = writeln!(out, "                     ╭──────────────╮");
    let _ = writeln!(out, "                     │   CPU / alg  │");
    let _ = writeln!(out, "                     ╰──────────────╯");
    for idx in 0..rows {
        let left = inputs
            .get(idx)
            .map(|(name, port)| render_input_leg(name, port))
            .unwrap_or_default();
        let right = outputs
            .get(idx)
            .map(|(name, port)| render_output_leg(name, port))
            .unwrap_or_default();
        let _ = writeln!(out, "{left:<54}{right}");
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "metrics channel: kt/observability/node_metrics");
    let _ = writeln!(out, "metrics URL: waiting for free local port…");
    out
}

fn render_input_leg(
    name: &ChannelName,
    port: &crate::config::resolve::ResolvedChannelConfig,
) -> String {
    match &port.pipeline {
        ChannelPipeline::Direct => format!(
            "{} [{}] ── buf:{}x{} ──▶ CPU",
            name,
            short_datatype(&port.datatype),
            port.buffer.capacity,
            port.buffer.treatment.as_str()
        ),
        ChannelPipeline::Codec { codec_id } => format!(
            "{} [{}] ── raw:{}x{} ── {} ── decoded:{}x{} ─▶ CPU",
            name,
            short_datatype(&port.datatype),
            port.buffer.capacity,
            port.buffer.treatment.as_str(),
            codec_id,
            port.buffer.capacity,
            port.buffer.treatment.as_str()
        ),
    }
}

fn render_output_leg(
    name: &ChannelName,
    port: &crate::config::resolve::ResolvedChannelConfig,
) -> String {
    match &port.pipeline {
        ChannelPipeline::Direct => format!(
            "CPU ── buf:{}x{} ──▶ {} [{}]",
            port.buffer.capacity,
            port.buffer.treatment.as_str(),
            name,
            short_datatype(&port.datatype),
        ),
        ChannelPipeline::Codec { codec_id } => format!(
            "CPU ── raw:{}x{} ── {} ── encoded:{}x{} ─▶ {} [{}]",
            port.buffer.capacity,
            port.buffer.treatment.as_str(),
            codec_id,
            port.buffer.capacity,
            port.buffer.treatment.as_str(),
            name,
            short_datatype(&port.datatype),
        ),
    }
}

pub(super) fn short_datatype(datatype: &str) -> &str {
    datatype.rsplit('/').next().unwrap_or(datatype)
}
