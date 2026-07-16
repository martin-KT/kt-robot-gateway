use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::metrics_endpoint_generated::bow::data::{
    root_as_metrics_endpoint, MetricsEndpoint, MetricsEndpointArgs,
};

pub const DATATYPE: &str = "kt/observability/metrics_endpoint";
pub const FILE_IDENTIFIER: &str = "MTEP";

#[derive(Clone, Debug)]
pub struct MetricsEndpointMeta<'a> {
    pub node_id: &'a str,
    pub role: &'a str,
    pub url: &'a str,
    pub host: &'a str,
    pub port: u32,
    pub scheme: &'a str,
    pub path: &'a str,
    pub last_seen_ns: u64,
}

impl Default for MetricsEndpointMeta<'_> {
    fn default() -> Self {
        Self {
            node_id: "node",
            role: "node",
            url: "",
            host: "",
            port: 0,
            scheme: "http",
            path: "/metrics.json",
            last_seen_ns: 0,
        }
    }
}

pub fn build(meta: &MetricsEndpointMeta<'_>) -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let node_id = builder.create_string(meta.node_id);
    let role = builder.create_string(meta.role);
    let url = builder.create_string(meta.url);
    let host = builder.create_string(meta.host);
    let scheme = builder.create_string(meta.scheme);
    let path = builder.create_string(meta.path);
    let endpoint = MetricsEndpoint::create(
        &mut builder,
        &MetricsEndpointArgs {
            node_id: Some(node_id),
            role: Some(role),
            url: Some(url),
            host: Some(host),
            port: meta.port,
            scheme: Some(scheme),
            path: Some(path),
            last_seen_ns: meta.last_seen_ns,
        },
    );
    builder.finish(endpoint, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<MetricsEndpoint<'_>> {
    root_as_metrics_endpoint(bytes).context("invalid MetricsEndpoint flatbuffer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_endpoint_round_trips() {
        let bytes = build(&MetricsEndpointMeta {
            node_id: "gateway",
            role: "gateway",
            url: "http://10.0.0.2:1234/metrics.json",
            host: "10.0.0.2",
            port: 1234,
            last_seen_ns: 42,
            ..Default::default()
        });
        let endpoint = read(&bytes).unwrap();
        assert_eq!(endpoint.node_id(), Some("gateway"));
        assert_eq!(endpoint.role(), Some("gateway"));
        assert_eq!(endpoint.url(), Some("http://10.0.0.2:1234/metrics.json"));
        assert_eq!(endpoint.port(), 1234);
        assert_eq!(endpoint.last_seen_ns(), 42);
    }
}
