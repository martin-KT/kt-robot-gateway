use std::{collections::BTreeMap, future::Future, net::SocketAddr, sync::Arc, time::Duration};

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use bytes::Bytes;
use kt_common::{ChannelDirection, ChannelName, MessageFrame};
use kt_messages::common::element_array;

use crate::{
    api::{ChannelShape, SourceId, SourceMeta, WireShape},
    time_sync::{
        decode_control_frame, encode_control_frame, unix_time_ns, ClockIdentity, ClockSyncRegistry,
        TimeSyncControlFrame, TimeSyncPing, TimeSyncPong,
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch, Mutex, Notify},
    time,
};

const MAGIC: &[u8; 4] = b"KTLN";
const VERSION: u16 = 1;
const TIME_SYNC_CONTROL_CHANNEL: &str = "__kt/control/time_sync";
const TIME_SYNC_PING_INTERVAL: Duration = Duration::from_secs(1);
const TIME_SYNC_SNAPSHOT_MAX_AGE: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct KtLanConfig {
    pub bind: Option<SocketAddr>,
    pub routes: Vec<KtLanChannelRoute>,
    pub publish_interval: Duration,
}

#[derive(Clone, Debug)]
pub struct KtLanChannelRoute {
    pub channel: ChannelName,
    pub wire_channel: ChannelName,
    pub direction: ChannelDirection,
    pub endpoint: KtLanRouteEndpoint,
    pub shape: ChannelShape,
    pub wire_shape: WireShape,
    pub addr: Option<SocketAddr>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KtLanRouteEndpoint {
    Server,
    Client,
}

#[async_trait]
pub trait KtLanChannelHandler: Clone + Send + Sync + 'static {
    async fn handle_lan_input(
        &self,
        port: ChannelName,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>>;

    async fn handle_lan_input_from(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        let _ = source;
        self.handle_lan_input(port, frame).await
    }

    async fn handle_lan_input_from_with_meta(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
        meta: SourceMeta,
    ) -> Result<Option<ChannelName>> {
        let _ = meta;
        self.handle_lan_input_from(port, source, frame).await
    }

    fn get_lan_output(&self, channel: &ChannelName) -> Option<Bytes>;

    fn lan_output_changed(&self) -> Arc<Notify> {
        Arc::new(Notify::new())
    }
}

pub struct KtLanTransport<H> {
    config: KtLanConfig,
    handler: H,
}

impl<H> KtLanTransport<H>
where
    H: KtLanChannelHandler,
{
    pub fn new(config: KtLanConfig, handler: H) -> Self {
        Self { config, handler }
    }

    pub async fn serve_until<S>(self, shutdown: S) -> Result<()>
    where
        S: Future<Output = ()> + Send + 'static,
    {
        validate_routes(&self.config.routes)?;
        let server_routes = server_routes(&self.config.routes);
        let client_route_groups = client_route_groups(&self.config.routes)?;
        let server_output_routes = Arc::new(output_routes(&server_routes));
        let server_input_routes = Arc::new(input_routes(&server_routes));

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let output_changed = self.handler.lan_output_changed();
        for (addr, routes) in client_route_groups {
            let handler = self.handler.clone();
            let rx = shutdown_rx.clone();
            let output_changed = output_changed.clone();
            let interval = self.config.publish_interval;
            tokio::spawn(async move {
                if let Err(err) =
                    run_client_group(addr, routes, handler, interval, output_changed, rx).await
                {
                    tracing::warn!(addr = %addr, error = ?err, "kt_lan client route group stopped");
                }
            });
        }

        let listener = if server_routes.is_empty() {
            None
        } else {
            let bind = self
                .config
                .bind
                .context("kt_lan server routes require transport.kt_lan.bind")?;
            let listener = TcpListener::bind(bind).await?;
            let local_addr = listener.local_addr()?;
            tracing::info!(addr = %local_addr, "kt_lan transport listening");
            Some(listener)
        };
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                _ = &mut shutdown => {
                    let _ = shutdown_tx.send(true);
                    break;
                }
                accepted = async {
                    match &listener {
                        Some(listener) => listener.accept().await.map(Some),
                        None => std::future::pending().await,
                    }
                } => {
                    let Some((stream, peer)) = accepted.context("kt_lan accept failed")? else { continue; };
                    tracing::info!(peer = %peer, "kt_lan client connected");
                    let handler = self.handler.clone();
                    let output_routes = server_output_routes.clone();
                    let input_routes = server_input_routes.clone();
                    let interval = self.config.publish_interval;
                    let rx = shutdown_rx.clone();
                    let output_changed = output_changed.clone();
                    tokio::spawn(async move {
                        if let Err(err) = serve_peer(stream, handler, output_routes, input_routes, interval, output_changed, rx).await {
                            tracing::warn!(peer = %peer, error = ?err, "kt_lan client disconnected");
                        }
                    });
                }
            }
        }
        Ok(())
    }
}

fn validate_routes(routes: &[KtLanChannelRoute]) -> Result<()> {
    if routes.is_empty() {
        bail!("kt_lan requires at least one route");
    }
    let mut peer_wire_channels = BTreeMap::new();
    for route in routes {
        match route.endpoint {
            KtLanRouteEndpoint::Server => {
                if route.addr.is_some() {
                    bail!(
                        "kt_lan server channel '{}' must not set route.addr",
                        route.channel
                    );
                }
            }
            KtLanRouteEndpoint::Client => {
                if route.addr.is_none() {
                    bail!(
                        "kt_lan client channel '{}' requires route.addr",
                        route.channel
                    );
                }
            }
        }

        let peer = route.addr.map(|addr| addr.to_string()).unwrap_or_default();
        let endpoint = match route.endpoint {
            KtLanRouteEndpoint::Server => "server",
            KtLanRouteEndpoint::Client => "client",
        };
        let direction = match route.direction {
            ChannelDirection::Input => "input",
            ChannelDirection::Output => "output",
        };
        let key = (
            endpoint.to_string(),
            peer,
            direction.to_string(),
            route.wire_channel.clone(),
        );
        if let Some(previous) = peer_wire_channels.insert(key, route.channel.clone()) {
            bail!(
                "kt_lan duplicate wire channel '{}' for {:?} {:?} routes: '{}' and '{}'",
                route.wire_channel,
                route.endpoint,
                route.direction,
                previous,
                route.channel
            );
        }
    }
    Ok(())
}

fn server_routes(routes: &[KtLanChannelRoute]) -> Vec<KtLanChannelRoute> {
    routes
        .iter()
        .filter(|route| route.endpoint == KtLanRouteEndpoint::Server)
        .cloned()
        .collect()
}

fn input_routes(routes: &[KtLanChannelRoute]) -> Vec<KtLanChannelRoute> {
    routes
        .iter()
        .filter(|route| route.direction == ChannelDirection::Input)
        .cloned()
        .collect()
}

fn output_routes(routes: &[KtLanChannelRoute]) -> Vec<KtLanOutputRoute> {
    routes
        .iter()
        .filter(|route| route.direction == ChannelDirection::Output)
        .map(|route| KtLanOutputRoute {
            local_channel: route.channel.clone(),
            wire_channel: route.wire_channel.clone(),
        })
        .collect()
}

#[derive(Clone, Debug)]
struct KtLanOutputRoute {
    local_channel: ChannelName,
    wire_channel: ChannelName,
}

fn client_route_groups(
    routes: &[KtLanChannelRoute],
) -> Result<BTreeMap<SocketAddr, Vec<KtLanChannelRoute>>> {
    let mut groups: BTreeMap<SocketAddr, Vec<KtLanChannelRoute>> = BTreeMap::new();
    for route in routes
        .iter()
        .filter(|route| route.endpoint == KtLanRouteEndpoint::Client)
    {
        let addr = route.addr.context("kt_lan client route missing addr")?;
        groups.entry(addr).or_default().push(route.clone());
    }
    Ok(groups)
}

async fn run_client_group<H>(
    addr: SocketAddr,
    routes: Vec<KtLanChannelRoute>,
    handler: H,
    interval: Duration,
    output_changed: Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()>
where
    H: KtLanChannelHandler,
{
    let output_routes = Arc::new(output_routes(&routes));
    let input_routes = Arc::new(input_routes(&routes));
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            connected = TcpStream::connect(addr) => {
                match connected {
                    Ok(stream) => {
                        tracing::info!(addr = %addr, "kt_lan client route group connected");
                        if let Err(err) = serve_peer(
                            stream,
                            handler.clone(),
                            output_routes.clone(),
                            input_routes.clone(),
                            interval,
                            output_changed.clone(),
                            shutdown.clone(),
                        ).await {
                            tracing::warn!(addr = %addr, error = ?err, "kt_lan client route group disconnected; reconnecting");
                        }
                    }
                    Err(err) => {
                        tracing::warn!(addr = %addr, error = ?err, "kt_lan client route group connect failed");
                        time::sleep(Duration::from_millis(500)).await;
                    }
                }
            }
        }
    }
    Ok(())
}

async fn dispatch_input_payload<H>(
    handler: &H,
    routes: &[KtLanChannelRoute],
    wire_channel: String,
    payload: Bytes,
    meta: SourceMeta,
) -> Result<()>
where
    H: KtLanChannelHandler,
{
    let Some(route) = routes
        .iter()
        .find(|route| route.wire_channel.as_str() == wire_channel)
    else {
        tracing::warn!(channel = %wire_channel, "kt_lan peer sent frame for unconfigured input channel");
        return Ok(());
    };
    handle_input_payload(handler, route, payload, meta).await
}

async fn handle_input_payload<H>(
    handler: &H,
    route: &KtLanChannelRoute,
    payload: Bytes,
    meta: SourceMeta,
) -> Result<()>
where
    H: KtLanChannelHandler,
{
    if route.wire_shape == WireShape::Collection {
        let ChannelShape::Multi { element_datatype } = &route.shape else {
            bail!(
                "collection input requires multi channel '{}'",
                route.channel
            );
        };
        let payload_datatype = element_array::element_datatype(&payload)?;
        if payload_datatype != element_datatype.as_str() {
            bail!(
                "ElementArray datatype '{}' does not match channel '{}' element datatype '{}'",
                payload_datatype,
                route.channel,
                element_datatype
            );
        }
        for item in element_array::items(&payload)? {
            handler
                .handle_lan_input_from_with_meta(
                    route.channel.clone(),
                    SourceId::new(item.source_id)?,
                    MessageFrame::new(item.payload),
                    meta.clone(),
                )
                .await?;
        }
    } else {
        handler
            .handle_lan_input(route.channel.clone(), MessageFrame::new(payload))
            .await?;
    }
    Ok(())
}

async fn serve_peer<H>(
    stream: TcpStream,
    handler: H,
    output_routes: Arc<Vec<KtLanOutputRoute>>,
    input_routes: Arc<Vec<KtLanChannelRoute>>,
    interval: Duration,
    output_changed: Arc<Notify>,
    shutdown: watch::Receiver<bool>,
) -> Result<()>
where
    H: KtLanChannelHandler,
{
    let peer_label = stream.peer_addr().ok().map(|addr| addr.to_string());
    let (mut reader, mut writer) = stream.into_split();
    let mut read_shutdown = shutdown.clone();
    let mut write_shutdown = shutdown;
    let local_clock = ClockIdentity::local_unix_realtime()?;
    let registry = Arc::new(Mutex::new(ClockSyncRegistry::new()));
    let (control_tx, mut control_rx) = mpsc::unbounded_channel::<Bytes>();

    let read_loop = async {
        loop {
            tokio::select! {
                _ = read_shutdown.changed() => break,
                frame = read_frame(&mut reader) => {
                    let (wire_channel, payload) = frame?;
                    handle_received_frame(
                        &handler,
                        &input_routes,
                        wire_channel,
                        payload,
                        peer_label.clone(),
                        &local_clock,
                        &registry,
                        &control_tx,
                    ).await?;
                }
            }
        }
        Ok(())
    };

    let write_loop = async {
        let mut ticker = time::interval(interval);
        let mut time_sync_ticker = time::interval(TIME_SYNC_PING_INTERVAL);
        let mut last_sent: Vec<Option<Bytes>> = vec![None; output_routes.len()];
        let mut time_sync_sequence = 0_u64;
        loop {
            tokio::select! {
                _ = write_shutdown.changed() => break,
                Some(control_payload) = control_rx.recv() => {
                    write_frame(&mut writer, &ChannelName::from(TIME_SYNC_CONTROL_CHANNEL), &control_payload).await?;
                }
                _ = time_sync_ticker.tick() => {
                    time_sync_sequence = time_sync_sequence.wrapping_add(1);
                    send_time_sync_ping(&mut writer, &local_clock, time_sync_sequence).await?;
                }
                _ = ticker.tick() => {
                    send_changed_outputs(&mut writer, &handler, &output_routes, &mut last_sent).await?;
                }
                _ = output_changed.notified() => {
                    send_changed_outputs(&mut writer, &handler, &output_routes, &mut last_sent).await?;
                }
            }
        }
        Ok(())
    };

    tokio::select! {
        result = read_loop => result,
        result = write_loop => result,
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_received_frame<H>(
    handler: &H,
    input_routes: &[KtLanChannelRoute],
    wire_channel: String,
    payload: Bytes,
    peer_label: Option<String>,
    local_clock: &ClockIdentity,
    registry: &Arc<Mutex<ClockSyncRegistry>>,
    control_tx: &mpsc::UnboundedSender<Bytes>,
) -> Result<()>
where
    H: KtLanChannelHandler,
{
    if wire_channel == TIME_SYNC_CONTROL_CHANNEL {
        handle_time_sync_control_payload(payload, local_clock, registry, control_tx).await;
        return Ok(());
    }
    let received_unix_ns = unix_time_ns();
    let clock = registry
        .lock()
        .await
        .latest_snapshot_if_fresh(received_unix_ns, TIME_SYNC_SNAPSHOT_MAX_AGE);
    let meta = SourceMeta {
        label: peer_label.clone(),
        endpoint: peer_label,
        clock,
        received_unix_ns: Some(received_unix_ns),
    };
    dispatch_input_payload(handler, input_routes, wire_channel, payload, meta).await
}

async fn handle_time_sync_control_payload(
    payload: Bytes,
    local_clock: &ClockIdentity,
    registry: &Arc<Mutex<ClockSyncRegistry>>,
    control_tx: &mpsc::UnboundedSender<Bytes>,
) {
    let received_unix_ns = unix_time_ns();
    match decode_control_frame(&payload) {
        Ok(TimeSyncControlFrame::Ping(ping)) => {
            let pong = TimeSyncPong {
                sequence: ping.sequence,
                responder_clock: local_clock.clone(),
                t0_local_unix_ns: ping.t0_local_unix_ns,
                t1_remote_unix_ns: received_unix_ns,
                t2_remote_unix_ns: unix_time_ns(),
            };
            match encode_control_frame(&TimeSyncControlFrame::Pong(pong)) {
                Ok(payload) => {
                    if control_tx.send(Bytes::from(payload)).is_err() {
                        tracing::warn!(
                            "kt_lan time-sync pong could not be queued because peer writer stopped"
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(error = ?err, "kt_lan time-sync pong encoding failed");
                }
            }
        }
        Ok(TimeSyncControlFrame::Pong(pong)) => {
            let mut registry = registry.lock().await;
            match registry.observe_pong(&pong, received_unix_ns) {
                Ok(snapshot) => {
                    tracing::debug!(
                        machine_id = %snapshot.source_clock.machine_id,
                        boot_id = %snapshot.source_clock.boot_id,
                        offset_ns = snapshot.source_to_local_offset_ns,
                        rtt_ns = snapshot.rtt_ns,
                        skew_ppm = snapshot.skew_ppm,
                        "kt_lan time-sync snapshot updated"
                    );
                }
                Err(err) => {
                    tracing::warn!(error = ?err, "kt_lan time-sync pong sample rejected");
                }
            }
        }
        Err(err) => {
            tracing::warn!(error = ?err, "kt_lan invalid time-sync control payload ignored");
        }
    }
}

async fn send_time_sync_ping<W>(
    stream: &mut W,
    local_clock: &ClockIdentity,
    sequence: u64,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    let payload = encode_control_frame(&TimeSyncControlFrame::Ping(TimeSyncPing {
        sequence,
        sender_clock: local_clock.clone(),
        t0_local_unix_ns: unix_time_ns(),
    }))?;
    write_frame(
        stream,
        &ChannelName::from(TIME_SYNC_CONTROL_CHANNEL),
        &payload,
    )
    .await
}

async fn send_changed_outputs<W, H>(
    stream: &mut W,
    handler: &H,
    routes: &[KtLanOutputRoute],
    last_sent: &mut [Option<Bytes>],
) -> Result<()>
where
    W: AsyncWrite + Unpin,
    H: KtLanChannelHandler,
{
    for (idx, route) in routes.iter().enumerate() {
        let Some(bytes) = handler.get_lan_output(&route.local_channel) else {
            continue;
        };
        if last_sent[idx]
            .as_ref()
            .is_some_and(|previous| previous == &bytes)
        {
            continue;
        }
        write_frame(&mut *stream, &route.wire_channel, &bytes).await?;
        last_sent[idx] = Some(bytes);
    }
    Ok(())
}

pub async fn write_frame<W>(stream: &mut W, channel: &ChannelName, payload: &[u8]) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    let channel_bytes = channel.as_str().as_bytes();
    if channel_bytes.len() > u16::MAX as usize {
        bail!("kt_lan channel name too long: {}", channel);
    }
    let mut header = Vec::with_capacity(16);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&VERSION.to_be_bytes());
    header.extend_from_slice(&(channel_bytes.len() as u16).to_be_bytes());
    header.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    stream.write_all(&header).await?;
    stream.write_all(channel_bytes).await?;
    stream.write_all(payload).await?;
    stream.flush().await?;
    Ok(())
}

pub async fn read_frame<R>(stream: &mut R) -> Result<(String, Bytes)>
where
    R: AsyncRead + Unpin,
{
    let mut header = [0u8; 16];
    stream.read_exact(&mut header).await?;
    if &header[0..4] != MAGIC {
        bail!("invalid kt_lan magic");
    }
    let version = u16::from_be_bytes([header[4], header[5]]);
    if version != VERSION {
        bail!("unsupported kt_lan version {version}");
    }
    let channel_len = u16::from_be_bytes([header[6], header[7]]) as usize;
    let payload_len = u64::from_be_bytes([
        header[8], header[9], header[10], header[11], header[12], header[13], header[14],
        header[15],
    ]) as usize;
    let mut channel = vec![0u8; channel_len];
    stream.read_exact(&mut channel).await?;
    let mut payload = vec![0u8; payload_len];
    stream.read_exact(&mut payload).await?;
    Ok((String::from_utf8(channel)?, Bytes::from(payload)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    fn route(
        channel: &str,
        wire_channel: &str,
        direction: ChannelDirection,
        endpoint: KtLanRouteEndpoint,
        addr: Option<SocketAddr>,
    ) -> KtLanChannelRoute {
        KtLanChannelRoute {
            channel: ChannelName::from(channel),
            wire_channel: ChannelName::from(wire_channel),
            direction,
            endpoint,
            shape: ChannelShape::from_datatype("kt/test").unwrap(),
            wire_shape: WireShape::Element,
            addr,
        }
    }

    type RecordedSourceInput = (ChannelName, SourceId, Bytes, SourceMeta);

    #[derive(Clone, Default)]
    struct RecordingHandler {
        inputs: Arc<StdMutex<Vec<(ChannelName, Bytes)>>>,
        source_inputs: Arc<StdMutex<Vec<RecordedSourceInput>>>,
    }

    #[async_trait]
    impl KtLanChannelHandler for RecordingHandler {
        async fn handle_lan_input(
            &self,
            port: ChannelName,
            frame: MessageFrame,
        ) -> Result<Option<ChannelName>> {
            self.inputs.lock().unwrap().push((port, frame.bytes));
            Ok(None)
        }

        async fn handle_lan_input_from_with_meta(
            &self,
            port: ChannelName,
            source: SourceId,
            frame: MessageFrame,
            meta: SourceMeta,
        ) -> Result<Option<ChannelName>> {
            self.source_inputs
                .lock()
                .unwrap()
                .push((port, source, frame.bytes, meta));
            Ok(None)
        }

        fn get_lan_output(&self, _channel: &ChannelName) -> Option<Bytes> {
            None
        }
    }

    #[test]
    fn rejects_client_routes_without_addr() {
        let err = validate_routes(&[route(
            "out",
            "out",
            ChannelDirection::Output,
            KtLanRouteEndpoint::Client,
            None,
        )])
        .unwrap_err();
        assert!(err.to_string().contains("requires route.addr"));
    }

    #[test]
    fn rejects_server_routes_with_addr() {
        let err = validate_routes(&[route(
            "in",
            "in",
            ChannelDirection::Input,
            KtLanRouteEndpoint::Server,
            Some("127.0.0.1:9000".parse().unwrap()),
        )])
        .unwrap_err();
        assert!(err.to_string().contains("must not set route.addr"));
    }

    #[test]
    fn rejects_duplicate_server_input_wire_channels() {
        let err = validate_routes(&[
            route(
                "left_local",
                "camera",
                ChannelDirection::Input,
                KtLanRouteEndpoint::Server,
                None,
            ),
            route(
                "right_local",
                "camera",
                ChannelDirection::Input,
                KtLanRouteEndpoint::Server,
                None,
            ),
        ])
        .unwrap_err();
        assert!(err.to_string().contains("duplicate wire channel 'camera'"));
    }

    #[test]
    fn rejects_duplicate_client_input_wire_channels_per_peer() {
        let peer: SocketAddr = "127.0.0.1:9001".parse().unwrap();
        let err = validate_routes(&[
            route(
                "first",
                "telemetry",
                ChannelDirection::Input,
                KtLanRouteEndpoint::Client,
                Some(peer),
            ),
            route(
                "second",
                "telemetry",
                ChannelDirection::Input,
                KtLanRouteEndpoint::Client,
                Some(peer),
            ),
        ])
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("duplicate wire channel 'telemetry'"));
    }

    #[test]
    fn allows_same_wire_channel_for_opposite_directions() {
        validate_routes(&[
            route(
                "command_in",
                "command",
                ChannelDirection::Input,
                KtLanRouteEndpoint::Server,
                None,
            ),
            route(
                "command_out",
                "command",
                ChannelDirection::Output,
                KtLanRouteEndpoint::Server,
                None,
            ),
        ])
        .unwrap();
    }

    #[tokio::test]
    async fn frame_round_trips_wire_channel_and_payload() {
        let (mut writer, mut reader) = tokio::io::duplex(1024);
        write_frame(
            &mut writer,
            &ChannelName::from("wire/camera"),
            b"encoded-frame",
        )
        .await
        .unwrap();

        let (channel, payload) = read_frame(&mut reader).await.unwrap();
        assert_eq!(channel, "wire/camera");
        assert_eq!(&payload[..], b"encoded-frame");
    }

    #[tokio::test]
    async fn dispatch_input_payload_maps_wire_channel_to_local_channel() {
        let handler = RecordingHandler::default();
        let routes = vec![route(
            "local_camera",
            "wire_camera",
            ChannelDirection::Input,
            KtLanRouteEndpoint::Server,
            None,
        )];

        dispatch_input_payload(
            &handler,
            &routes,
            "wire_camera".to_string(),
            Bytes::from_static(b"payload"),
            SourceMeta::default(),
        )
        .await
        .unwrap();

        let inputs = handler.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].0, ChannelName::from("local_camera"));
        assert_eq!(&inputs[0].1[..], b"payload");
    }

    #[tokio::test]
    async fn handle_received_app_collection_attaches_fresh_clock_metadata_when_present() {
        let handler = RecordingHandler::default();
        let mut route = route(
            "local_camera",
            "wire_camera",
            ChannelDirection::Input,
            KtLanRouteEndpoint::Server,
            None,
        );
        route.shape = ChannelShape::from_datatype("[]kt/test").unwrap();
        route.wire_shape = WireShape::Collection;
        let routes = vec![route];
        let local_clock = clock("local");
        let remote_clock = clock("remote");
        let registry = Arc::new(Mutex::new(ClockSyncRegistry::new()));
        let now = unix_time_ns();
        registry
            .lock()
            .await
            .observe_pong(
                &TimeSyncPong {
                    sequence: 1,
                    responder_clock: remote_clock.clone(),
                    t0_local_unix_ns: now - 1_000_000,
                    t1_remote_unix_ns: now - 999_000,
                    t2_remote_unix_ns: now - 998_000,
                },
                now - 997_000,
            )
            .unwrap();
        let (control_tx, _control_rx) = mpsc::unbounded_channel();
        let payload = element_array::build(
            "kt/test",
            [
                element_array::ElementArrayItem::new("front", Bytes::from_static(b"payload"))
                    .unwrap(),
            ],
        )
        .unwrap();

        handle_received_frame(
            &handler,
            &routes,
            "wire_camera".to_string(),
            payload,
            Some("127.0.0.1:47777".to_string()),
            &local_clock,
            &registry,
            &control_tx,
        )
        .await
        .unwrap();

        let inputs = handler.source_inputs.lock().unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].0, ChannelName::from("local_camera"));
        assert_eq!(inputs[0].1.as_str(), "front");
        assert_eq!(&inputs[0].2[..], b"payload");
        assert_eq!(inputs[0].3.endpoint.as_deref(), Some("127.0.0.1:47777"));
        let snapshot = inputs[0].3.clock.as_ref().expect("fresh snapshot attached");
        assert_eq!(snapshot.source_clock, remote_clock);
        assert!(inputs[0].3.received_unix_ns.is_some());
    }

    fn clock(id: &str) -> ClockIdentity {
        ClockIdentity::new(id, "boot", crate::time_sync::ClockKind::UnixRealtime).unwrap()
    }

    #[tokio::test]
    async fn time_sync_control_frame_is_not_dispatched_to_app_channel() {
        let handler = RecordingHandler::default();
        let routes = vec![route(
            "app_control_collision",
            TIME_SYNC_CONTROL_CHANNEL,
            ChannelDirection::Input,
            KtLanRouteEndpoint::Server,
            None,
        )];
        let local_clock = clock("local");
        let registry = Arc::new(Mutex::new(ClockSyncRegistry::new()));
        let (control_tx, mut control_rx) = mpsc::unbounded_channel();
        let payload = encode_control_frame(&TimeSyncControlFrame::Ping(TimeSyncPing {
            sequence: 7,
            sender_clock: clock("remote"),
            t0_local_unix_ns: unix_time_ns(),
        }))
        .unwrap();

        handle_received_frame(
            &handler,
            &routes,
            TIME_SYNC_CONTROL_CHANNEL.to_string(),
            Bytes::from(payload),
            None,
            &local_clock,
            &registry,
            &control_tx,
        )
        .await
        .unwrap();

        assert!(handler.inputs.lock().unwrap().is_empty());
        let pong_payload = control_rx.try_recv().expect("pong should be queued");
        match decode_control_frame(&pong_payload).unwrap() {
            TimeSyncControlFrame::Pong(pong) => {
                assert_eq!(pong.sequence, 7);
                assert_eq!(pong.responder_clock, local_clock);
            }
            TimeSyncControlFrame::Ping(_) => panic!("expected pong"),
        }
    }

    #[tokio::test]
    async fn invalid_time_sync_control_frame_is_ignored_without_dispatch() {
        let handler = RecordingHandler::default();
        let routes = vec![route(
            "local_camera",
            "wire_camera",
            ChannelDirection::Input,
            KtLanRouteEndpoint::Server,
            None,
        )];
        let local_clock = clock("local");
        let registry = Arc::new(Mutex::new(ClockSyncRegistry::new()));
        let (control_tx, mut control_rx) = mpsc::unbounded_channel();

        handle_received_frame(
            &handler,
            &routes,
            TIME_SYNC_CONTROL_CHANNEL.to_string(),
            Bytes::from_static(b"bad-control-payload"),
            None,
            &local_clock,
            &registry,
            &control_tx,
        )
        .await
        .unwrap();

        assert!(handler.inputs.lock().unwrap().is_empty());
        assert!(control_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn time_sync_pong_updates_registry_snapshot() {
        let handler = RecordingHandler::default();
        let local_clock = clock("local");
        let remote_clock = clock("remote");
        let local_registry = Arc::new(Mutex::new(ClockSyncRegistry::new()));
        let (local_tx, mut local_rx) = mpsc::unbounded_channel();
        let ping_payload = encode_control_frame(&TimeSyncControlFrame::Ping(TimeSyncPing {
            sequence: 11,
            sender_clock: remote_clock.clone(),
            t0_local_unix_ns: unix_time_ns(),
        }))
        .unwrap();

        handle_received_frame(
            &handler,
            &[],
            TIME_SYNC_CONTROL_CHANNEL.to_string(),
            Bytes::from(ping_payload),
            None,
            &local_clock,
            &local_registry,
            &local_tx,
        )
        .await
        .unwrap();
        let pong_payload = local_rx.try_recv().expect("pong should be queued");

        let remote_registry = Arc::new(Mutex::new(ClockSyncRegistry::new()));
        let (remote_tx, _remote_rx) = mpsc::unbounded_channel();
        handle_received_frame(
            &handler,
            &[],
            TIME_SYNC_CONTROL_CHANNEL.to_string(),
            pong_payload,
            None,
            &remote_clock,
            &remote_registry,
            &remote_tx,
        )
        .await
        .unwrap();

        assert!(remote_registry
            .lock()
            .await
            .snapshot(&local_clock)
            .is_some());
    }

    #[tokio::test]
    async fn app_frames_and_time_sync_control_frames_can_interleave() {
        let handler = RecordingHandler::default();
        let routes = vec![route(
            "local_camera",
            "wire_camera",
            ChannelDirection::Input,
            KtLanRouteEndpoint::Server,
            None,
        )];
        let local_clock = clock("local");
        let registry = Arc::new(Mutex::new(ClockSyncRegistry::new()));
        let (control_tx, mut control_rx) = mpsc::unbounded_channel();
        let ping_payload = encode_control_frame(&TimeSyncControlFrame::Ping(TimeSyncPing {
            sequence: 21,
            sender_clock: clock("remote"),
            t0_local_unix_ns: unix_time_ns(),
        }))
        .unwrap();

        handle_received_frame(
            &handler,
            &routes,
            "wire_camera".to_string(),
            Bytes::from_static(b"before"),
            None,
            &local_clock,
            &registry,
            &control_tx,
        )
        .await
        .unwrap();
        handle_received_frame(
            &handler,
            &routes,
            TIME_SYNC_CONTROL_CHANNEL.to_string(),
            Bytes::from(ping_payload),
            None,
            &local_clock,
            &registry,
            &control_tx,
        )
        .await
        .unwrap();
        handle_received_frame(
            &handler,
            &routes,
            "wire_camera".to_string(),
            Bytes::from_static(b"after"),
            None,
            &local_clock,
            &registry,
            &control_tx,
        )
        .await
        .unwrap();

        let inputs = handler.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 2);
        assert_eq!(&inputs[0].1[..], b"before");
        assert_eq!(&inputs[1].1[..], b"after");
        assert!(control_rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn send_time_sync_ping_writes_reserved_control_frame() {
        let local_clock = clock("local");
        let (mut writer, mut reader) = tokio::io::duplex(1024);
        send_time_sync_ping(&mut writer, &local_clock, 99)
            .await
            .unwrap();

        let (channel, payload) = read_frame(&mut reader).await.unwrap();
        assert_eq!(channel, TIME_SYNC_CONTROL_CHANNEL);
        match decode_control_frame(&payload).unwrap() {
            TimeSyncControlFrame::Ping(ping) => {
                assert_eq!(ping.sequence, 99);
                assert_eq!(ping.sender_clock, local_clock);
            }
            TimeSyncControlFrame::Pong(_) => panic!("expected ping"),
        }
    }
}
