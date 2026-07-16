use std::sync::Arc;

use anyhow::{bail, Result};
use kt_common::ChannelName;
use kt_transport::{
    api::{
        ChannelShape, SourceMapping, TransportBinding, TransportBindingSet, TransportKind,
        WireShape,
    },
    http::{HttpChannelHandler, HttpServerConfig, HttpTransport},
    kt_lan::{KtLanChannelHandler, KtLanConfig, KtLanTransport},
    kt_shm::{KtShmChannelHandler, KtShmConfig, KtShmTransport},
};
use tokio::{sync::Notify, task::JoinHandle, time};

use crate::config::ResolvedNodeConfig;

#[derive(Clone, Debug)]
pub struct ResolvedTransportChannel {
    pub channel: ChannelName,
    pub shape: ChannelShape,
    pub wire_shape: WireShape,
    pub source_mapping: SourceMapping,
    pub kind: TransportKind,
    pub service: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ResolvedTransportPlan {
    channels: Vec<ResolvedTransportChannel>,
}

impl ResolvedTransportPlan {
    pub fn from_config(config: &ResolvedNodeConfig) -> Result<Self> {
        let mut channels = Vec::new();

        if let Some(http) = &config.http {
            for route in &http.routes {
                let Some(channel_config) = config.channels.get(&route.channel) else {
                    bail!(
                        "HTTP route references unresolved channel '{}'",
                        route.channel
                    );
                };
                channels.push(ResolvedTransportChannel {
                    channel: route.channel.clone(),
                    shape: channel_config.shape.clone(),
                    wire_shape: WireShape::Element,
                    source_mapping: SourceMapping::Default,
                    kind: TransportKind::Http,
                    service: Some(route.path.clone()),
                });
            }
        }

        if let Some(kt_shm) = &config.kt_shm {
            for route in &kt_shm.routes {
                let Some(channel_config) = config.channels.get(&route.channel) else {
                    bail!(
                        "kt_shm route references unresolved channel '{}'",
                        route.channel
                    );
                };
                channels.push(ResolvedTransportChannel {
                    channel: route.channel.clone(),
                    shape: channel_config.shape.clone(),
                    wire_shape: route.wire_shape,
                    source_mapping: route.source_mapping.clone(),
                    kind: TransportKind::KtShm,
                    service: Some(route.service.clone()),
                });
            }
        }

        if let Some(kt_lan) = &config.kt_lan {
            for route in &kt_lan.routes {
                let Some(channel_config) = config.channels.get(&route.channel) else {
                    bail!(
                        "kt_lan route references unresolved channel '{}'",
                        route.channel
                    );
                };
                channels.push(ResolvedTransportChannel {
                    channel: route.channel.clone(),
                    shape: channel_config.shape.clone(),
                    wire_shape: route.wire_shape,
                    source_mapping: SourceMapping::Default,
                    kind: TransportKind::KtLan,
                    service: route
                        .addr
                        .map(|addr| addr.to_string())
                        .or_else(|| kt_lan.bind.map(|bind| bind.to_string())),
                });
            }
        }

        Ok(Self { channels })
    }

    pub fn channels(&self) -> &[ResolvedTransportChannel] {
        &self.channels
    }

    pub fn bindings_for(&self, kind: TransportKind) -> TransportBindingSet {
        TransportBindingSet {
            bindings: self
                .channels
                .iter()
                .filter(|channel| channel.kind == kind)
                .map(|channel| TransportBinding {
                    channel: channel.channel.clone(),
                    shape: channel.shape.clone(),
                    wire_shape: channel.wire_shape,
                    source_mapping: channel.source_mapping.clone(),
                    service: channel.service.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug)]
enum TransportAdapterConfig {
    Http(HttpServerConfig),
    KtLan(KtLanConfig),
    KtShm(KtShmConfig),
}

impl TransportAdapterConfig {
    fn into_runtime_adapter<H>(self) -> Box<dyn RuntimeTransportAdapter<H>>
    where
        H: HttpChannelHandler
            + KtLanChannelHandler
            + KtShmChannelHandler
            + Clone
            + Send
            + Sync
            + 'static,
    {
        match self {
            Self::Http(config) => Box::new(HttpRuntimeAdapter { config }),
            Self::KtLan(config) => Box::new(KtLanRuntimeAdapter { config }),
            Self::KtShm(config) => Box::new(KtShmRuntimeAdapter { config }),
        }
    }
}

trait RuntimeTransportAdapter<H>: Send
where
    H: Clone + Send + Sync + 'static,
{
    fn kind(&self) -> TransportKind;
    fn spawn(self: Box<Self>, handler: H, shutdown: Arc<Notify>) -> JoinHandle<Result<()>>;
}

struct HttpRuntimeAdapter {
    config: HttpServerConfig,
}

impl<H> RuntimeTransportAdapter<H> for HttpRuntimeAdapter
where
    H: HttpChannelHandler + Clone + Send + Sync + 'static,
{
    fn kind(&self) -> TransportKind {
        TransportKind::Http
    }

    fn spawn(self: Box<Self>, handler: H, shutdown: Arc<Notify>) -> JoinHandle<Result<()>> {
        tokio::spawn(async move {
            HttpTransport::new(self.config, handler)
                .serve_until(async move { shutdown.notified().await })
                .await
        })
    }
}

struct KtShmRuntimeAdapter {
    config: KtShmConfig,
}

struct KtLanRuntimeAdapter {
    config: KtLanConfig,
}

impl<H> RuntimeTransportAdapter<H> for KtLanRuntimeAdapter
where
    H: KtLanChannelHandler + Clone + Send + Sync + 'static,
{
    fn kind(&self) -> TransportKind {
        TransportKind::KtLan
    }

    fn spawn(self: Box<Self>, handler: H, shutdown: Arc<Notify>) -> JoinHandle<Result<()>> {
        tokio::spawn(async move {
            KtLanTransport::new(self.config, handler)
                .serve_until(async move { shutdown.notified().await })
                .await
        })
    }
}

impl<H> RuntimeTransportAdapter<H> for KtShmRuntimeAdapter
where
    H: KtShmChannelHandler + Clone + Send + Sync + 'static,
{
    fn kind(&self) -> TransportKind {
        TransportKind::KtShm
    }

    fn spawn(self: Box<Self>, handler: H, shutdown: Arc<Notify>) -> JoinHandle<Result<()>> {
        tokio::spawn(async move {
            KtShmTransport::new(self.config, handler)
                .serve_until(async move { shutdown.notified().await })
                .await
        })
    }
}

pub struct TransportManager {
    plan: ResolvedTransportPlan,
    adapters: Vec<TransportAdapterConfig>,
}

impl TransportManager {
    pub fn setup(config: &ResolvedNodeConfig) -> Result<Self> {
        let mut adapters = Vec::new();
        if let Some(http) = &config.http {
            adapters.push(TransportAdapterConfig::Http(http.clone()));
        }
        if let Some(kt_lan) = &config.kt_lan {
            adapters.push(TransportAdapterConfig::KtLan(kt_lan.clone()));
        }
        if let Some(kt_shm) = &config.kt_shm {
            adapters.push(TransportAdapterConfig::KtShm(kt_shm.clone()));
        }

        Ok(Self {
            plan: ResolvedTransportPlan::from_config(config)?,
            adapters,
        })
    }

    pub fn adapter_count(&self) -> usize {
        self.adapters.len()
    }

    pub fn plan(&self) -> &ResolvedTransportPlan {
        &self.plan
    }

    pub fn spawn<H>(&self, handler: H, shutdown: Arc<Notify>) -> ActiveTransportTasks
    where
        H: HttpChannelHandler
            + KtLanChannelHandler
            + KtShmChannelHandler
            + Clone
            + Send
            + Sync
            + 'static,
    {
        let tasks = self
            .adapters
            .clone()
            .into_iter()
            .map(|adapter_config| {
                let adapter = adapter_config.into_runtime_adapter::<H>();
                let kind = adapter.kind();
                tracing::debug!(transport = kind.as_str(), "starting transport adapter");
                adapter.spawn(handler.clone(), shutdown.clone())
            })
            .collect();
        ActiveTransportTasks { tasks }
    }
}

pub struct ActiveTransportTasks {
    tasks: Vec<JoinHandle<Result<()>>>,
}

impl ActiveTransportTasks {
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub async fn wait_until_shutdown_or_error(&mut self, shutdown: Arc<Notify>) -> Result<()> {
        loop {
            tokio::select! {
                _ = shutdown.notified() => break,
                _ = time::sleep(std::time::Duration::from_millis(100)) => {
                    if let Some(index) = self.tasks.iter().position(|task| task.is_finished()) {
                        let task = self.tasks.swap_remove(index);
                        match task.await {
                            Ok(Ok(())) => bail!("transport task exited before node shutdown"),
                            Ok(Err(err)) => return Err(err),
                            Err(err) => bail!("transport task join failed: {err}"),
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn drain(self) -> Result<()> {
        let mut first_error = None;
        for task in self.tasks {
            match task.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(anyhow::anyhow!("transport task join failed: {err}"));
                    }
                }
            }
        }
        if let Some(err) = first_error {
            Err(err)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{runtime::RuntimeTransportKind, ChannelPipeline, ResolvedChannelConfig};
    use kt_common::ChannelDirection;
    use kt_node_config_test_support::{http_config, kt_shm_config};
    use kt_transport::api::{ChannelShape, DataTypeName};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn base_config() -> ResolvedNodeConfig {
        let mut channels = BTreeMap::new();
        channels.insert(
            ChannelName::from("video"),
            ResolvedChannelConfig {
                direction: ChannelDirection::Output,
                transport: RuntimeTransportKind::KtShm,
                datatype: "[]kt/vision/image_sample".to_string(),
                element_datatype: "kt/vision/image_sample".to_string(),
                shape: ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap(),
                pipeline: ChannelPipeline::Direct,
                codec_options: Default::default(),
                timing: None,
                buffer: Default::default(),
            },
        );
        ResolvedNodeConfig {
            id: "node".to_string(),
            package_path: "package.ktm.json".into(),
            config: json!({}),
            execution: None,
            channels,
            http: None,
            kt_lan: None,
            kt_shm: Some(kt_shm_config("video", "kt/video/*")),
        }
    }

    #[test]
    fn transport_plan_derives_binding_shapes_from_resolved_config() {
        let config = base_config();
        let plan = ResolvedTransportPlan::from_config(&config).unwrap();
        assert_eq!(plan.channels().len(), 1);
        assert_eq!(plan.channels()[0].kind, TransportKind::KtShm);
        assert_eq!(plan.channels()[0].service.as_deref(), Some("kt/video/*"));
        assert_eq!(
            plan.channels()[0].shape,
            ChannelShape::Multi {
                element_datatype: DataTypeName::new("kt/vision/image_sample").unwrap()
            }
        );
    }

    #[test]
    fn transport_plan_groups_bindings_by_kind() {
        let mut config = base_config();
        config.http = Some(http_config("video", "/output/video"));
        let plan = ResolvedTransportPlan::from_config(&config).unwrap();

        let kt_shm = plan.bindings_for(TransportKind::KtShm);
        assert_eq!(kt_shm.bindings.len(), 1);
        assert_eq!(kt_shm.bindings[0].channel, ChannelName::from("video"));
        assert_eq!(kt_shm.bindings[0].service.as_deref(), Some("kt/video/*"));

        let http = plan.bindings_for(TransportKind::Http);
        assert_eq!(http.bindings.len(), 1);
        assert_eq!(http.bindings[0].service.as_deref(), Some("/output/video"));
    }

    #[test]
    fn transport_manager_starts_no_tasks_for_empty_transport_config() {
        let mut config = base_config();
        config.http = None;
        config.kt_shm = None;
        let manager = TransportManager::setup(&config).unwrap();
        assert_eq!(manager.adapter_count(), 0);
        assert!(manager.plan().channels().is_empty());
    }

    mod kt_node_config_test_support {
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};
        use std::time::Duration;

        use kt_common::{ChannelDirection, ChannelName};
        use kt_transport::{
            api::{SourceMapping, WireShape},
            http::{HttpChannelRoute, HttpServerConfig},
            kt_shm::{KtShmChannelRoute, KtShmConfig},
        };

        pub fn http_config(channel: &str, path: &str) -> HttpServerConfig {
            HttpServerConfig {
                bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
                routes: vec![HttpChannelRoute {
                    channel: ChannelName::from(channel),
                    direction: ChannelDirection::Output,
                    method: http::Method::GET,
                    path: path.to_string(),
                }],
            }
        }

        pub fn kt_shm_config(channel: &str, service: &str) -> KtShmConfig {
            KtShmConfig {
                routes: vec![KtShmChannelRoute {
                    channel: ChannelName::from(channel),
                    direction: ChannelDirection::Output,
                    shape: kt_transport::api::ChannelShape::from_datatype(
                        "[]kt/vision/image_sample",
                    )
                    .unwrap(),
                    wire_shape: WireShape::Element,
                    source_mapping: SourceMapping::GlobCapture,
                    service: service.to_string(),
                    subscriber_buffer_size: 4,
                    max_sample_size: 1024,
                    publish_duplicates: false,
                }],
                poll_interval: Duration::from_millis(2),
                discovery_interval: Duration::from_millis(5_000),
            }
        }
    }
}
