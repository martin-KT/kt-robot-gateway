use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use anyhow::Result;
use async_trait::async_trait;
use bytes::Bytes;
use kt_common::{ChannelDirection, ChannelName, MessageFrame};

use crate::api::{ChannelShape, SourceId, SourceMapping, SourceMeta, SourceSample, WireShape};

mod publisher;
mod subscriber;
mod validation;

use publisher::spawn_publisher_thread;
use subscriber::spawn_input_thread;
pub use validation::validate_routes;

#[derive(Clone, Debug)]
pub struct KtShmConfig {
    pub routes: Vec<KtShmChannelRoute>,
    pub poll_interval: Duration,
    pub discovery_interval: Duration,
}

#[derive(Clone, Debug)]
pub struct KtShmChannelRoute {
    pub channel: ChannelName,
    pub direction: ChannelDirection,
    pub shape: ChannelShape,
    pub wire_shape: WireShape,
    pub source_mapping: SourceMapping,
    pub service: String,
    pub subscriber_buffer_size: usize,
    pub max_sample_size: usize,
    pub publish_duplicates: bool,
}

#[async_trait]
pub trait KtShmChannelHandler: Clone + Send + Sync + 'static {
    async fn handle_input(
        &self,
        port: ChannelName,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>>;

    async fn handle_input_from(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>> {
        let _ = source;
        self.handle_input(port, frame).await
    }

    async fn handle_input_from_with_meta(
        &self,
        port: ChannelName,
        source: SourceId,
        frame: MessageFrame,
        meta: SourceMeta,
    ) -> Result<Option<ChannelName>> {
        let _ = meta;
        self.handle_input_from(port, source, frame).await
    }

    async fn handle_source_removed(&self, port: ChannelName, source: SourceId) -> Result<()> {
        let _ = port;
        let _ = source;
        Ok(())
    }

    fn get_output(&self, port: &ChannelName) -> Option<Bytes>;

    fn get_output_from(&self, port: &ChannelName, source: &SourceId) -> Option<Bytes> {
        let _ = source;
        self.get_output(port)
    }

    fn get_outputs(&self, port: &ChannelName) -> Vec<SourceSample<Bytes>> {
        self.get_output(port)
            .map(|value| {
                vec![SourceSample::new(
                    SourceId::new("default").expect("static source id is valid"),
                    value,
                )]
            })
            .unwrap_or_default()
    }
}

pub struct KtShmTransport<H> {
    config: KtShmConfig,
    handler: H,
}

impl<H> KtShmTransport<H>
where
    H: KtShmChannelHandler,
{
    pub fn new(config: KtShmConfig, handler: H) -> Self {
        Self { config, handler }
    }

    pub async fn serve_until<S>(self, shutdown: S) -> Result<()>
    where
        S: Future<Output = ()> + Send + 'static,
    {
        validate_routes(&self.config.routes)?;
        let running = Arc::new(AtomicBool::new(true));
        let mut joins = Vec::new();
        let tokio_handle = tokio::runtime::Handle::current();

        for route in self.config.routes.clone() {
            match route.direction {
                ChannelDirection::Input => joins.push(spawn_input_thread(
                    route,
                    self.handler.clone(),
                    running.clone(),
                    self.config.poll_interval,
                    self.config.discovery_interval,
                    tokio_handle.clone(),
                )?),
                ChannelDirection::Output => joins.push(spawn_publisher_thread(
                    route,
                    self.handler.clone(),
                    running.clone(),
                    self.config.poll_interval,
                )?),
            }
        }

        shutdown.await;
        running.store(false, Ordering::SeqCst);
        for join in joins {
            if let Err(err) = join.join() {
                tracing::warn!(error = ?err, "kt_shm channel thread panicked");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ChannelShape, ServicePattern, SourceMapping, WireShape};

    fn route(service: &str, shape: ChannelShape) -> KtShmChannelRoute {
        let source_mapping = if service.contains('*') {
            SourceMapping::GlobCapture
        } else {
            SourceMapping::Default
        };
        KtShmChannelRoute {
            channel: ChannelName::from("vision"),
            direction: ChannelDirection::Input,
            shape,
            wire_shape: WireShape::Element,
            source_mapping,
            service: service.to_string(),
            subscriber_buffer_size: 2,
            max_sample_size: 1024,
            publish_duplicates: false,
        }
    }

    #[test]
    fn validate_routes_accepts_glob_for_multi_shape() {
        let shape = ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap();
        validate_routes(&[route("kt/video/*", shape)]).unwrap();
    }

    #[test]
    fn validate_routes_rejects_glob_for_single_shape() {
        let shape = ChannelShape::from_datatype("kt/vision/image_sample").unwrap();
        let err = validate_routes(&[route("kt/video/*", shape)]).unwrap_err();
        assert!(err.to_string().contains("single channel"));
    }

    #[test]
    fn validate_routes_accepts_source_templated_multi_output() {
        let shape = ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap();
        let mut route = route("kt/video/*", shape);
        route.direction = ChannelDirection::Output;

        validate_routes(&[route]).unwrap();
    }

    #[test]
    fn validate_routes_accepts_collection_payload_for_multi_channels() {
        let shape = ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap();
        let mut route = route("kt/video/array", shape);
        route.wire_shape = WireShape::Collection;
        route.source_mapping = SourceMapping::Payload;

        validate_routes(&[route]).unwrap();
    }

    #[test]
    fn validate_routes_rejects_collection_without_payload_source_mapping() {
        let shape = ChannelShape::from_datatype("[]kt/vision/image_sample").unwrap();
        let mut route = route("kt/video/array", shape);
        route.wire_shape = WireShape::Collection;

        let err = validate_routes(&[route]).unwrap_err();
        assert!(err.to_string().contains("source.from=payload"));
    }

    #[test]
    fn service_pattern_extracts_source_id_for_discovered_service() {
        let pattern = ServicePattern::parse("kt/video/*/image").unwrap();

        assert!(pattern.matches("kt/video/front_left/image"));
        assert_eq!(
            pattern
                .source_id_for("kt/video/front_left/image")
                .unwrap()
                .as_str(),
            "front_left"
        );
    }
}
