use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use anyhow::{anyhow, bail, Result};
use bytes::Bytes;
use iceoryx2::{
    prelude::*,
    service::static_config::{
        message_type_details::TypeVariant, messaging_pattern::MessagingPattern,
    },
};
use kt_common::MessageFrame;
use kt_messages::common::element_array;

use crate::{
    api::{ChannelShape, ServicePattern, SourceId, SourceMapping, SourceMeta, WireShape},
    time_sync::unix_time_ns,
};

use super::{KtShmChannelHandler, KtShmChannelRoute};

pub(super) fn spawn_input_thread<H>(
    route: KtShmChannelRoute,
    handler: H,
    running: Arc<AtomicBool>,
    poll_interval: Duration,
    discovery_interval: Duration,
    tokio_handle: tokio::runtime::Handle,
) -> Result<thread::JoinHandle<()>>
where
    H: KtShmChannelHandler,
{
    let builder = thread::Builder::new().name(format!("kt-shm-sub-{}", route.channel));
    builder
        .spawn(move || {
            let source_mapping = route.source_mapping.clone();
            let result = match (route.wire_shape, source_mapping) {
                (WireShape::Collection, SourceMapping::Payload) => {
                    let source = SourceId::new("default").expect("static source id is valid");
                    run_subscriber(route, source, handler, running, poll_interval, tokio_handle)
                }
                (WireShape::Collection, _) => Err(anyhow!(
                    "kt_shm collection input requires source.from=payload"
                )),
                (_, SourceMapping::GlobCapture) => run_glob_subscriber(
                    route,
                    handler,
                    running,
                    poll_interval,
                    discovery_interval,
                    tokio_handle,
                ),
                (_, SourceMapping::Fixed(source)) => {
                    run_subscriber(route, source, handler, running, poll_interval, tokio_handle)
                }
                (_, SourceMapping::Default) => {
                    let source = SourceId::new("default").expect("static source id is valid");
                    run_subscriber(route, source, handler, running, poll_interval, tokio_handle)
                }
                (_, SourceMapping::Payload) => Err(anyhow!(
                    "kt_shm payload source mapping requires collection wire shape"
                )),
            };
            if let Err(err) = result {
                tracing::warn!(error = ?err, "kt_shm subscriber thread stopped");
            }
        })
        .map_err(|e| anyhow!("failed to spawn kt_shm subscriber thread: {e}"))
}

fn run_glob_subscriber<H>(
    route: KtShmChannelRoute,
    handler: H,
    running: Arc<AtomicBool>,
    poll_interval: Duration,
    discovery_interval: Duration,
    tokio_handle: tokio::runtime::Handle,
) -> Result<()>
where
    H: KtShmChannelHandler,
{
    let pattern = ServicePattern::parse(&route.service)?;
    let mut active: HashMap<String, (Arc<AtomicBool>, thread::JoinHandle<()>)> = HashMap::new();

    tracing::info!(channel = %route.channel, service = %route.service, "kt_shm glob subscriber reconciling");
    while running.load(Ordering::SeqCst) {
        match list_services() {
            Ok(services) => {
                let active_names: Vec<_> = active.keys().cloned().collect();
                for name in active_names {
                    if !services.contains(&name) {
                        if let Some((child_running, join)) = active.remove(&name) {
                            child_running.store(false, Ordering::SeqCst);
                            if let Err(err) = join.join() {
                                tracing::warn!(service = %name, error = ?err, "kt_shm discovered subscriber panicked");
                            }
                            let removed_source = pattern.source_id_for(&name);
                            if let Ok(source) = removed_source {
                                if let Err(err) = tokio_handle.block_on(
                                    handler.handle_source_removed(route.channel.clone(), source),
                                ) {
                                    tracing::warn!(channel = %route.channel, service = %name, error = ?err, "kt_shm source removal handling failed");
                                }
                            }
                            tracing::info!(channel = %route.channel, service = %name, "kt_shm unsubscribed removed discovered service");
                        }
                    }
                }

                for service in services {
                    if active.contains_key(&service) || !pattern.matches(&service) {
                        continue;
                    }
                    let source = match pattern.source_id_for(&service) {
                        Ok(source) => source,
                        Err(err) => {
                            tracing::warn!(service = %service, error = ?err, "kt_shm discovered service has invalid source id");
                            continue;
                        }
                    };
                    let mut concrete = route.clone();
                    concrete.service = service.clone();
                    concrete.shape = ChannelShape::Single {
                        datatype: route.shape.element_datatype().clone(),
                    };
                    let child_running = Arc::new(AtomicBool::new(true));
                    let join = spawn_discovered_subscriber_thread(
                        concrete,
                        source,
                        handler.clone(),
                        child_running.clone(),
                        poll_interval,
                        tokio_handle.clone(),
                    )?;
                    tracing::info!(channel = %route.channel, service = %service, "kt_shm subscribed discovered service");
                    active.insert(service, (child_running, join));
                }
            }
            Err(err) => {
                tracing::warn!(channel = %route.channel, service = %route.service, error = ?err, "kt_shm service discovery failed")
            }
        }
        thread::sleep(discovery_interval);
    }

    for (service, (child_running, join)) in active {
        child_running.store(false, Ordering::SeqCst);
        if let Err(err) = join.join() {
            tracing::warn!(service = %service, error = ?err, "kt_shm discovered subscriber panicked");
        }
    }
    Ok(())
}

fn spawn_discovered_subscriber_thread<H>(
    route: KtShmChannelRoute,
    source: SourceId,
    handler: H,
    running: Arc<AtomicBool>,
    poll_interval: Duration,
    tokio_handle: tokio::runtime::Handle,
) -> Result<thread::JoinHandle<()>>
where
    H: KtShmChannelHandler,
{
    let builder = thread::Builder::new().name(format!("kt-shm-sub-{}-{}", route.channel, source));
    builder
        .spawn(move || {
            if let Err(err) =
                run_subscriber(route, source, handler, running, poll_interval, tokio_handle)
            {
                tracing::warn!(error = ?err, "kt_shm discovered subscriber stopped");
            }
        })
        .map_err(|e| anyhow!("failed to spawn kt_shm discovered subscriber thread: {e}"))
}

fn list_services() -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    ipc::Service::list(Config::global_config(), |details| {
        if let MessagingPattern::PublishSubscribe(config) =
            details.static_details.messaging_pattern()
        {
            if config.message_type_details().payload.variant() == TypeVariant::Dynamic {
                names.insert(details.static_details.name().to_string());
            }
        }
        CallbackProgression::Continue
    })
    .map_err(|e| anyhow!("failed to list iceoryx2 services: {e:?}"))?;
    Ok(names)
}

fn run_subscriber<H>(
    route: KtShmChannelRoute,
    source: SourceId,
    handler: H,
    running: Arc<AtomicBool>,
    poll_interval: Duration,
    tokio_handle: tokio::runtime::Handle,
) -> Result<()>
where
    H: KtShmChannelHandler,
{
    let node = NodeBuilder::new()
        .create::<ipc::Service>()
        .map_err(|e| anyhow!("failed to create iceoryx2 node: {e:?}"))?;
    let service_name = route
        .service
        .as_str()
        .try_into()
        .map_err(|e| anyhow!("invalid kt_shm service '{}': {e:?}", route.service))?;
    let service = node
        .service_builder(&service_name)
        .publish_subscribe::<[u8]>()
        .subscriber_max_buffer_size(route.subscriber_buffer_size)
        .open()
        .map_err(|e| anyhow!("failed to open kt_shm service '{}': {e:?}", route.service))?;
    let subscriber = service.subscriber_builder().create().map_err(|e| {
        anyhow!(
            "failed to create kt_shm subscriber '{}': {e:?}",
            route.service
        )
    })?;

    tracing::info!(channel = %route.channel, service = %route.service, "kt_shm subscriber listening");
    while running.load(Ordering::SeqCst) {
        loop {
            match subscriber.receive() {
                Ok(Some(sample)) => {
                    let frame = MessageFrame::new(Bytes::copy_from_slice(sample.payload()));
                    let result = if route.wire_shape == WireShape::Collection {
                        handle_element_array_input(&handler, &route, frame, &tokio_handle)
                    } else {
                        tokio_handle
                            .block_on(handler.handle_input_from_with_meta(
                                route.channel.clone(),
                                source.clone(),
                                frame,
                                shm_source_meta(&route.service),
                            ))
                            .map(|_| ())
                    };
                    if let Err(err) = result {
                        tracing::warn!(channel = %route.channel, service = %route.service, error = ?err, "kt_shm input handling failed");
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!(channel = %route.channel, service = %route.service, error = ?err, "kt_shm receive failed");
                    break;
                }
            }
        }
        thread::sleep(poll_interval);
    }
    Ok(())
}

fn handle_element_array_input<H>(
    handler: &H,
    route: &KtShmChannelRoute,
    frame: MessageFrame,
    tokio_handle: &tokio::runtime::Handle,
) -> Result<()>
where
    H: KtShmChannelHandler,
{
    let ChannelShape::Multi { element_datatype } = &route.shape else {
        bail!(
            "collection input requires multi channel '{}'; validator missed this",
            route.channel
        );
    };
    let payload_datatype = element_array::element_datatype(&frame.bytes)?;
    if payload_datatype != element_datatype.as_str() {
        bail!(
            "ElementArray datatype '{}' does not match channel '{}' element datatype '{}'",
            payload_datatype,
            route.channel,
            element_datatype
        );
    }
    for item in element_array::items(&frame.bytes)? {
        tokio_handle.block_on(handler.handle_input_from_with_meta(
            route.channel.clone(),
            SourceId::new(item.source_id)?,
            MessageFrame::new(item.payload),
            shm_source_meta(&route.service),
        ))?;
    }
    Ok(())
}

fn shm_source_meta(service: &str) -> SourceMeta {
    SourceMeta {
        label: Some(service.to_string()),
        endpoint: Some(format!("kt_shm:{service}")),
        clock: None,
        received_unix_ns: Some(unix_time_ns()),
    }
}
