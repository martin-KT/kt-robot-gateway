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
use iceoryx2::prelude::*;
use kt_messages::common::element_array::{self, ElementArrayItem};

use crate::api::{ChannelShape, ServicePattern, SourceId, SourceMapping, WireShape};

use super::{KtShmChannelHandler, KtShmChannelRoute};

pub(super) fn spawn_publisher_thread<H>(
    route: KtShmChannelRoute,
    handler: H,
    running: Arc<AtomicBool>,
    poll_interval: Duration,
) -> Result<thread::JoinHandle<()>>
where
    H: KtShmChannelHandler,
{
    let builder = thread::Builder::new().name(format!("kt-shm-pub-{}", route.channel));
    builder
        .spawn(move || {
            let result = if matches!(
                ServicePattern::parse(&route.service),
                Ok(ServicePattern::Glob { .. })
            ) {
                run_templated_publishers(route, handler, running, poll_interval)
            } else {
                run_publisher(route, handler, running, poll_interval)
            };
            if let Err(err) = result {
                tracing::warn!(error = ?err, "kt_shm publisher thread stopped");
            }
        })
        .map_err(|e| anyhow!("failed to spawn kt_shm publisher thread: {e}"))
}

fn run_publisher<H>(
    route: KtShmChannelRoute,
    handler: H,
    running: Arc<AtomicBool>,
    poll_interval: Duration,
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
        .enable_safe_overflow(true)
        .subscriber_max_buffer_size(route.subscriber_buffer_size)
        .open_or_create()
        .map_err(|e| {
            anyhow!(
                "failed to open/create kt_shm service '{}': {e:?}",
                route.service
            )
        })?;
    let publisher = service
        .publisher_builder()
        .initial_max_slice_len(route.max_sample_size)
        .allocation_strategy(AllocationStrategy::PowerOfTwo)
        .create()
        .map_err(|e| {
            anyhow!(
                "failed to create kt_shm publisher '{}': {e:?}",
                route.service
            )
        })?;

    tracing::info!(channel = %route.channel, service = %route.service, "kt_shm publisher ready");
    let source = match &route.source_mapping {
        SourceMapping::Default => SourceId::new("default").expect("static source id is valid"),
        SourceMapping::Fixed(source) => source.clone(),
        SourceMapping::Payload if route.wire_shape == WireShape::Collection => {
            SourceId::new("default").expect("static source id is valid")
        }
        SourceMapping::GlobCapture | SourceMapping::Payload => bail!(
            "kt_shm publisher for channel '{}' has unsupported source mapping {:?}",
            route.channel,
            route.source_mapping
        ),
    };
    let mut last: Option<Bytes> = None;
    while running.load(Ordering::SeqCst) {
        let next = if route.wire_shape == WireShape::Collection {
            collection_output_bytes(&route, &handler)?
        } else {
            handler.get_output_from(&route.channel, &source)
        };
        if let Some(bytes) = next {
            if should_publish_output(route.publish_duplicates, last.as_ref(), &bytes) {
                if bytes.len() > route.max_sample_size {
                    tracing::warn!(channel = %route.channel, service = %route.service, len = bytes.len(), max = route.max_sample_size, "dropping oversized kt_shm output sample");
                } else {
                    match publisher.loan_slice_uninit(bytes.len()) {
                        Ok(sample) => {
                            let sample = sample.write_from_fn(|idx| bytes[idx]);
                            if let Err(err) = sample.send() {
                                tracing::warn!(channel = %route.channel, service = %route.service, error = ?err, "kt_shm send failed");
                            } else {
                                last = Some(bytes);
                            }
                        }
                        Err(err) => {
                            tracing::warn!(channel = %route.channel, service = %route.service, error = ?err, "kt_shm loan failed")
                        }
                    }
                }
            }
        }
        thread::sleep(poll_interval);
    }
    Ok(())
}

fn should_publish_output(publish_duplicates: bool, last: Option<&Bytes>, next: &Bytes) -> bool {
    publish_duplicates || last.is_none_or(|previous| previous != next)
}

fn collection_output_bytes<H>(route: &KtShmChannelRoute, handler: &H) -> Result<Option<Bytes>>
where
    H: KtShmChannelHandler,
{
    let ChannelShape::Multi { element_datatype } = &route.shape else {
        bail!(
            "collection output requires multi channel '{}'; validator missed this",
            route.channel
        );
    };
    let outputs = handler.get_outputs(&route.channel);
    if outputs.is_empty() {
        return Ok(None);
    }
    let items = outputs
        .into_iter()
        .map(|sample| ElementArrayItem::new(sample.source.as_str(), sample.value))
        .collect::<Result<Vec<_>>>()?;
    element_array::build(element_datatype.as_str(), items).map(Some)
}

fn run_templated_publishers<H>(
    route: KtShmChannelRoute,
    handler: H,
    running: Arc<AtomicBool>,
    poll_interval: Duration,
) -> Result<()>
where
    H: KtShmChannelHandler,
{
    if route.wire_shape == WireShape::Collection {
        bail!("source-templated kt_shm outputs are element wire shape only");
    }
    let pattern = ServicePattern::parse(&route.service)?;
    let mut active: HashMap<SourceId, (Arc<AtomicBool>, thread::JoinHandle<()>)> = HashMap::new();
    while running.load(Ordering::SeqCst) {
        let outputs = handler.get_outputs(&route.channel);
        let live: HashSet<SourceId> = outputs.iter().map(|sample| sample.source.clone()).collect();
        let active_sources: Vec<_> = active.keys().cloned().collect();
        for source in active_sources {
            if !live.contains(&source) {
                if let Some((child_running, join)) = active.remove(&source) {
                    child_running.store(false, Ordering::SeqCst);
                    if let Err(err) = join.join() {
                        tracing::warn!(channel = %route.channel, source = %source, error = ?err, "kt_shm templated publisher panicked");
                    }
                }
            }
        }
        for sample in outputs {
            if active.contains_key(&sample.source) {
                continue;
            }
            let mut concrete = route.clone();
            concrete.service = pattern.service_for_source(&sample.source)?;
            concrete.source_mapping = SourceMapping::Fixed(sample.source.clone());
            let child_running = Arc::new(AtomicBool::new(true));
            let join = spawn_publisher_thread(
                concrete,
                handler.clone(),
                child_running.clone(),
                poll_interval,
            )?;
            active.insert(sample.source, (child_running, join));
        }
        thread::sleep(poll_interval);
    }
    for (_source, (child_running, join)) in active {
        child_running.store(false, Ordering::SeqCst);
        if let Err(err) = join.join() {
            tracing::warn!(error = ?err, "kt_shm templated publisher panicked");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_publish_first_output() {
        assert!(should_publish_output(
            false,
            None,
            &Bytes::from_static(b"sample")
        ));
    }

    #[test]
    fn should_skip_unchanged_output_by_default() {
        let last = Bytes::from_static(b"sample");
        assert!(!should_publish_output(
            false,
            Some(&last),
            &Bytes::from_static(b"sample")
        ));
    }

    #[test]
    fn should_publish_unchanged_output_when_duplicates_enabled() {
        let last = Bytes::from_static(b"sample");
        assert!(should_publish_output(
            true,
            Some(&last),
            &Bytes::from_static(b"sample")
        ));
    }

    #[test]
    fn should_publish_changed_output() {
        let last = Bytes::from_static(b"old");
        assert!(should_publish_output(
            false,
            Some(&last),
            &Bytes::from_static(b"new")
        ));
    }
}
