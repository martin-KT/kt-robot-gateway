use std::collections::HashMap;

use anyhow::{bail, Result};
use kt_common::ChannelDirection;

use crate::api::{ChannelShape, ServicePattern, SourceMapping, WireShape};

use super::KtShmChannelRoute;

pub fn validate_routes(routes: &[KtShmChannelRoute]) -> Result<()> {
    let mut by_service = HashMap::new();
    for route in routes {
        if route.service.trim().is_empty() {
            bail!(
                "kt_shm route for channel '{}' has empty service",
                route.channel
            );
        }
        if route.max_sample_size == 0 {
            bail!(
                "kt_shm route for channel '{}' has max_sample_size=0",
                route.channel
            );
        }
        let pattern = ServicePattern::parse(&route.service)?;
        validate_route_framing(route, &pattern)?;
        if let Some(existing) = by_service.insert(route.service.clone(), route.channel.clone()) {
            bail!(
                "duplicate kt_shm service '{}' for channels '{}' and '{}'",
                route.service,
                existing,
                route.channel
            );
        }
    }
    Ok(())
}

fn validate_route_framing(route: &KtShmChannelRoute, pattern: &ServicePattern) -> Result<()> {
    match (&route.shape, pattern, &route.source_mapping) {
        (_, ServicePattern::Glob { .. }, _) if route.direction == ChannelDirection::Output && route.wire_shape == WireShape::Collection => bail!(
            "kt_shm output channel '{}' cannot combine source-templated service '{}' with wire.shape=collection",
            route.channel,
            route.service
        ),
        (ChannelShape::Single { .. }, ServicePattern::Glob { .. }, _) => bail!(
            "kt_shm single channel '{}' cannot use glob service '{}'; use [] element datatype for multi-source inputs",
            route.channel,
            route.service
        ),
        (_, ServicePattern::Exact(_), SourceMapping::GlobCapture) => bail!(
            "kt_shm channel '{}' source.from=glob_capture requires a glob service containing '*'",
            route.channel
        ),
        (_, ServicePattern::Glob { .. }, SourceMapping::Default | SourceMapping::Fixed(_)) => bail!(
            "kt_shm channel '{}' uses glob service '{}' but source mapping is not glob_capture",
            route.channel,
            route.service
        ),
        (_, _, SourceMapping::Payload) if route.wire_shape != WireShape::Collection => bail!(
            "kt_shm channel '{}' source.from=payload requires collection wire shape",
            route.channel
        ),
        (ChannelShape::Single { .. }, _, _) if route.wire_shape == WireShape::Collection => bail!(
            "kt_shm single channel '{}' cannot use collection wire shape",
            route.channel
        ),
        (ChannelShape::Multi { .. }, _, SourceMapping::Payload) if route.wire_shape == WireShape::Collection => Ok(()),
        (ChannelShape::Multi { .. }, _, _) if route.wire_shape == WireShape::Collection => bail!(
            "kt_shm multi channel '{}' with collection wire shape requires source.from=payload",
            route.channel
        ),
        _ => Ok(()),
    }
}
