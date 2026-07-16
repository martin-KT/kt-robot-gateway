use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use kt_transport::api::SourceId;
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BufferTreatment {
    DropOld,
    DropNew,
    Latch,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BufferOptions {
    pub(crate) capacity: usize,
    pub(crate) treatment: BufferTreatment,
}

impl BufferOptions {
    pub(crate) fn new(capacity: usize, treatment: BufferTreatment) -> Self {
        let capacity = match treatment {
            BufferTreatment::Latch => 1,
            BufferTreatment::DropOld | BufferTreatment::DropNew => capacity.max(1),
        };
        Self {
            capacity,
            treatment,
        }
    }
}

/// Sample-level stage buffer.
///
/// Capacity is measured in whole samples/messages, never bytes. Queue treatments
/// preserve FIFO read order for surviving samples. `Latch` is represented as a
/// one-slot storage treatment; higher-level algorithm input reads decide whether
/// a latched value is consumed or repeatedly visible.
pub(crate) struct LossySampleBuffer<T> {
    inner: Arc<BufferInner<T>>,
}

struct BufferInner<T> {
    queue: Mutex<VecDeque<BufferedSample<T>>>,
    notify: Notify,
    options: BufferOptions,
    stats: BufferStatsHandle,
}

struct BufferedSample<T> {
    value: T,
    byte_size: u64,
    enqueued_at: Instant,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BufferStatsHandle {
    inner: Arc<BufferStatsInner>,
}

#[derive(Debug, Default)]
struct BufferStatsInner {
    accepted: AtomicU64,
    accepted_bytes: AtomicU64,
    consumed: AtomicU64,
    consumed_bytes: AtomicU64,
    dropped_old: AtomicU64,
    dropped_new: AtomicU64,
    dropped_stale: AtomicU64,
    replaced_latch: AtomicU64,
    dropped_bytes_old: AtomicU64,
    dropped_bytes_new: AtomicU64,
    dropped_bytes_stale: AtomicU64,
    replaced_latch_bytes: AtomicU64,
    depth: AtomicU64,
    latency_count: AtomicU64,
    latency_total_ns: AtomicU64,
    latency_last_ns: AtomicU64,
    latency_max_ns: AtomicU64,
    rates: Mutex<BufferRateWindows>,
}

#[derive(Debug, Default)]
struct BufferRateWindows {
    ingress: VecDeque<(Instant, u64, u64)>,
    egress: VecDeque<(Instant, u64, u64)>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BufferStatsSnapshot {
    pub(crate) accepted: u64,
    pub(crate) accepted_bytes: u64,
    pub(crate) consumed: u64,
    pub(crate) consumed_bytes: u64,
    pub(crate) dropped_old: u64,
    pub(crate) dropped_new: u64,
    pub(crate) dropped_stale: u64,
    pub(crate) replaced_latch: u64,
    pub(crate) dropped_bytes_old: u64,
    pub(crate) dropped_bytes_new: u64,
    pub(crate) dropped_bytes_stale: u64,
    pub(crate) replaced_latch_bytes: u64,
    pub(crate) depth: usize,
    pub(crate) latency_last_ms: f64,
    pub(crate) latency_average_ms: f64,
    pub(crate) latency_max_ms: f64,
    pub(crate) ingress_samples_per_second_5s: f64,
    pub(crate) ingress_mb_per_second_5s: f64,
    pub(crate) egress_samples_per_second_5s: f64,
    pub(crate) egress_mb_per_second_5s: f64,
}

impl BufferStatsHandle {
    fn record_accepted(&self, byte_size: u64) {
        self.inner.accepted.fetch_add(1, Ordering::Relaxed);
        self.inner
            .accepted_bytes
            .fetch_add(byte_size, Ordering::Relaxed);
        let mut rates = self
            .inner
            .rates
            .lock()
            .expect("buffer rates mutex poisoned");
        rates.ingress.push_back((Instant::now(), 1, byte_size));
    }

    fn record_consumed(&self, byte_size: u64, latency: Duration) {
        self.inner.consumed.fetch_add(1, Ordering::Relaxed);
        self.inner
            .consumed_bytes
            .fetch_add(byte_size, Ordering::Relaxed);
        self.record_latency(latency);
        let mut rates = self
            .inner
            .rates
            .lock()
            .expect("buffer rates mutex poisoned");
        rates.egress.push_back((Instant::now(), 1, byte_size));
    }

    fn record_latency(&self, latency: Duration) {
        let ns = latency.as_nanos().min(u128::from(u64::MAX)) as u64;
        self.inner.latency_count.fetch_add(1, Ordering::Relaxed);
        self.inner.latency_total_ns.fetch_add(ns, Ordering::Relaxed);
        self.inner.latency_last_ns.store(ns, Ordering::Relaxed);
        let mut current = self.inner.latency_max_ns.load(Ordering::Relaxed);
        while ns > current {
            match self.inner.latency_max_ns.compare_exchange_weak(
                current,
                ns,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(next) => current = next,
            }
        }
    }

    fn record_dropped_old(&self, byte_size: u64) {
        self.inner.dropped_old.fetch_add(1, Ordering::Relaxed);
        self.inner
            .dropped_bytes_old
            .fetch_add(byte_size, Ordering::Relaxed);
    }

    fn record_dropped_new(&self, byte_size: u64) {
        self.inner.dropped_new.fetch_add(1, Ordering::Relaxed);
        self.inner
            .dropped_bytes_new
            .fetch_add(byte_size, Ordering::Relaxed);
    }

    fn record_dropped_stale(&self, count: u64, bytes: u64) {
        self.inner.dropped_stale.fetch_add(count, Ordering::Relaxed);
        self.inner
            .dropped_bytes_stale
            .fetch_add(bytes, Ordering::Relaxed);
    }

    fn record_replaced_latch(&self, count: u64, bytes: u64) {
        self.inner
            .replaced_latch
            .fetch_add(count, Ordering::Relaxed);
        self.inner
            .replaced_latch_bytes
            .fetch_add(bytes, Ordering::Relaxed);
    }

    fn set_depth(&self, depth: usize) {
        self.inner.depth.store(depth as u64, Ordering::Relaxed);
    }

    pub(crate) fn snapshot(&self) -> BufferStatsSnapshot {
        let horizon = Duration::from_secs(5);
        let (ingress_samples, ingress_bytes, egress_samples, egress_bytes) = {
            let mut rates = self
                .inner
                .rates
                .lock()
                .expect("buffer rates mutex poisoned");
            let now = Instant::now();
            prune_rate_window(&mut rates.ingress, now, horizon);
            prune_rate_window(&mut rates.egress, now, horizon);
            let (ingress_samples, ingress_bytes) = sum_rate_window(&rates.ingress);
            let (egress_samples, egress_bytes) = sum_rate_window(&rates.egress);
            (ingress_samples, ingress_bytes, egress_samples, egress_bytes)
        };
        let latency_count = self.inner.latency_count.load(Ordering::Relaxed);
        let latency_total_ns = self.inner.latency_total_ns.load(Ordering::Relaxed);
        BufferStatsSnapshot {
            accepted: self.inner.accepted.load(Ordering::Relaxed),
            accepted_bytes: self.inner.accepted_bytes.load(Ordering::Relaxed),
            consumed: self.inner.consumed.load(Ordering::Relaxed),
            consumed_bytes: self.inner.consumed_bytes.load(Ordering::Relaxed),
            dropped_old: self.inner.dropped_old.load(Ordering::Relaxed),
            dropped_new: self.inner.dropped_new.load(Ordering::Relaxed),
            dropped_stale: self.inner.dropped_stale.load(Ordering::Relaxed),
            replaced_latch: self.inner.replaced_latch.load(Ordering::Relaxed),
            dropped_bytes_old: self.inner.dropped_bytes_old.load(Ordering::Relaxed),
            dropped_bytes_new: self.inner.dropped_bytes_new.load(Ordering::Relaxed),
            dropped_bytes_stale: self.inner.dropped_bytes_stale.load(Ordering::Relaxed),
            replaced_latch_bytes: self.inner.replaced_latch_bytes.load(Ordering::Relaxed),
            depth: self.inner.depth.load(Ordering::Relaxed) as usize,
            latency_last_ms: ns_to_ms(self.inner.latency_last_ns.load(Ordering::Relaxed)),
            latency_average_ms: latency_total_ns
                .checked_div(latency_count)
                .map(ns_to_ms)
                .unwrap_or(0.0),
            latency_max_ms: ns_to_ms(self.inner.latency_max_ns.load(Ordering::Relaxed)),
            ingress_samples_per_second_5s: ingress_samples as f64 / horizon.as_secs_f64(),
            ingress_mb_per_second_5s: bytes_to_mb(ingress_bytes) / horizon.as_secs_f64(),
            egress_samples_per_second_5s: egress_samples as f64 / horizon.as_secs_f64(),
            egress_mb_per_second_5s: bytes_to_mb(egress_bytes) / horizon.as_secs_f64(),
        }
    }
}

fn prune_rate_window(window: &mut VecDeque<(Instant, u64, u64)>, now: Instant, horizon: Duration) {
    while window
        .front()
        .is_some_and(|(observed_at, _, _)| now.duration_since(*observed_at) > horizon)
    {
        window.pop_front();
    }
}

fn sum_rate_window(window: &VecDeque<(Instant, u64, u64)>) -> (u64, u64) {
    window.iter().fold(
        (0_u64, 0_u64),
        |(samples, bytes), (_, sample_count, byte_count)| {
            (
                samples.saturating_add(*sample_count),
                bytes.saturating_add(*byte_count),
            )
        },
    )
}

fn ns_to_ms(ns: u64) -> f64 {
    Duration::from_nanos(ns).as_secs_f64() * 1000.0
}

fn bytes_to_mb(bytes: u64) -> f64 {
    bytes as f64 / 1_000_000.0
}

impl<T: Send> LossySampleBuffer<T> {
    pub(crate) fn enqueue_with_size(&self, sample: T, byte_size: usize) -> bool {
        self.enqueue_with_size_after_cleanup(sample, byte_size, |_| false)
    }

    pub(crate) fn enqueue_with_size_after_cleanup<F>(
        &self,
        sample: T,
        byte_size: usize,
        mut stale: F,
    ) -> bool
    where
        F: FnMut(&T) -> bool,
    {
        let byte_size = byte_size as u64;
        let accepted = {
            let mut queue = self
                .inner
                .queue
                .lock()
                .expect("sample buffer mutex poisoned");
            let before_cleanup = queue.len();
            let mut stale_bytes = 0_u64;
            queue.retain(|existing| {
                let keep = !stale(&existing.value);
                if !keep {
                    stale_bytes = stale_bytes.saturating_add(existing.byte_size);
                }
                keep
            });
            let stale_dropped = before_cleanup.saturating_sub(queue.len());
            self.inner
                .stats
                .record_dropped_stale(stale_dropped as u64, stale_bytes);

            let sample = BufferedSample {
                value: sample,
                byte_size,
                enqueued_at: Instant::now(),
            };
            let accepted = match self.inner.options.treatment {
                BufferTreatment::DropOld => {
                    while queue.len() >= self.inner.options.capacity {
                        if let Some(dropped) = queue.pop_front() {
                            self.inner.stats.record_dropped_old(dropped.byte_size);
                        }
                    }
                    queue.push_back(sample);
                    self.inner.stats.record_accepted(byte_size);
                    true
                }
                BufferTreatment::DropNew => {
                    if queue.len() >= self.inner.options.capacity {
                        self.inner.stats.record_dropped_new(byte_size);
                        false
                    } else {
                        queue.push_back(sample);
                        self.inner.stats.record_accepted(byte_size);
                        true
                    }
                }
                BufferTreatment::Latch => {
                    let replaced_bytes = queue.iter().map(|sample| sample.byte_size).sum();
                    self.inner
                        .stats
                        .record_replaced_latch(queue.len() as u64, replaced_bytes);
                    queue.clear();
                    queue.push_back(sample);
                    self.inner.stats.record_accepted(byte_size);
                    true
                }
            };
            self.inner.stats.set_depth(queue.len());
            accepted
        };

        if accepted {
            self.inner.notify.notify_one();
        }
        accepted
    }

    pub(crate) async fn notified(&self) {
        self.inner.notify.notified().await;
    }

    pub(crate) fn stats_handle(&self) -> BufferStatsHandle {
        self.inner.stats.clone()
    }
}

impl<T> Clone for LossySampleBuffer<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

pub(crate) struct LossySampleReceiver<T> {
    inner: Arc<BufferInner<T>>,
}

impl<T: Send> LossySampleReceiver<T> {
    pub(crate) fn discard_stale<F>(&mut self, mut stale: F)
    where
        F: FnMut(&T) -> bool,
    {
        let mut queue = self
            .inner
            .queue
            .lock()
            .expect("sample buffer mutex poisoned");
        let before = queue.len();
        let mut stale_bytes = 0_u64;
        queue.retain(|sample| {
            let keep = !stale(&sample.value);
            if !keep {
                stale_bytes = stale_bytes.saturating_add(sample.byte_size);
            }
            keep
        });
        let stale_dropped = before.saturating_sub(queue.len());
        self.inner
            .stats
            .record_dropped_stale(stale_dropped as u64, stale_bytes);
        self.inner.stats.set_depth(queue.len());
    }

    /// Return the next surviving sample in FIFO order.
    pub(crate) fn pop_next(&mut self) -> Option<T> {
        let sample = {
            let mut queue = self
                .inner
                .queue
                .lock()
                .expect("sample buffer mutex poisoned");
            let sample = queue.pop_front();
            self.inner.stats.set_depth(queue.len());
            sample
        };
        sample.map(|sample| {
            self.inner
                .stats
                .record_consumed(sample.byte_size, sample.enqueued_at.elapsed());
            sample.value
        })
    }

    /// Return all currently visible surviving samples in FIFO order.
    pub(crate) fn drain_available(&mut self) -> Vec<T> {
        let values: Vec<_> = {
            let mut queue = self
                .inner
                .queue
                .lock()
                .expect("sample buffer mutex poisoned");
            let values: Vec<_> = queue.drain(..).collect();
            self.inner.stats.set_depth(0);
            values
        };
        values
            .into_iter()
            .map(|sample| {
                self.inner
                    .stats
                    .record_consumed(sample.byte_size, sample.enqueued_at.elapsed());
                sample.value
            })
            .collect()
    }

    /// Return up to `count` currently visible surviving samples in FIFO order.
    pub(crate) fn pop_count(&mut self, count: usize) -> Vec<T> {
        let values: Vec<_> = {
            let mut queue = self
                .inner
                .queue
                .lock()
                .expect("sample buffer mutex poisoned");
            let take = queue.len().min(count);
            let values: Vec<_> = queue.drain(..take).collect();
            self.inner.stats.set_depth(queue.len());
            values
        };
        values
            .into_iter()
            .map(|sample| {
                self.inner
                    .stats
                    .record_consumed(sample.byte_size, sample.enqueued_at.elapsed());
                sample.value
            })
            .collect()
    }
}

pub(crate) fn lossy_sample_buffer<T: Send>(
    options: BufferOptions,
) -> (Arc<LossySampleBuffer<T>>, LossySampleReceiver<T>) {
    let inner = Arc::new(BufferInner {
        queue: Mutex::new(VecDeque::new()),
        notify: Notify::new(),
        options,
        stats: BufferStatsHandle::default(),
    });
    (
        Arc::new(LossySampleBuffer {
            inner: inner.clone(),
        }),
        LossySampleReceiver { inner },
    )
}

pub(crate) struct MultiSourceBuffer<T: Send> {
    options: BufferOptions,
    sources: Mutex<BTreeMap<SourceId, MultiSourceChannel<T>>>,
}

struct MultiSourceChannel<T: Send> {
    sender: Arc<LossySampleBuffer<T>>,
    receiver: LossySampleReceiver<T>,
}

impl<T: Send> MultiSourceBuffer<T> {
    pub(crate) fn new(options: BufferOptions) -> Self {
        Self {
            options,
            sources: Mutex::new(BTreeMap::new()),
        }
    }

    #[cfg(test)]
    pub(crate) fn source_count(&self) -> usize {
        self.sources
            .lock()
            .expect("multi-source buffer mutex poisoned")
            .len()
    }

    #[cfg(test)]
    pub(crate) fn enqueue_with_size(&self, source: SourceId, sample: T, byte_size: usize) -> bool {
        self.enqueue_with_size_after_cleanup(source, sample, byte_size, |_| false)
    }

    pub(crate) fn enqueue_with_size_after_cleanup<F>(
        &self,
        source: SourceId,
        sample: T,
        byte_size: usize,
        stale: F,
    ) -> bool
    where
        F: FnMut(&T) -> bool,
    {
        let mut sources = self
            .sources
            .lock()
            .expect("multi-source buffer mutex poisoned");
        let channel = sources.entry(source).or_insert_with(|| {
            let (sender, receiver) = lossy_sample_buffer(self.options);
            MultiSourceChannel { sender, receiver }
        });
        channel
            .sender
            .enqueue_with_size_after_cleanup(sample, byte_size, stale)
    }

    pub(crate) fn remove_source(&self, source: &SourceId) -> bool {
        self.sources
            .lock()
            .expect("multi-source buffer mutex poisoned")
            .remove(source)
            .is_some()
    }

    pub(crate) fn drain_available(&self) -> Vec<(SourceId, T)> {
        let mut sources = self
            .sources
            .lock()
            .expect("multi-source buffer mutex poisoned");
        let mut values = Vec::new();
        for (source, channel) in sources.iter_mut() {
            values.extend(
                channel
                    .receiver
                    .drain_available()
                    .into_iter()
                    .map(|sample| (source.clone(), sample)),
            );
        }
        values
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use kt_common::MessageFrame;

    fn frame(value: u8) -> MessageFrame {
        MessageFrame::new(Bytes::from(vec![value]))
    }

    fn value(frame: MessageFrame) -> u8 {
        frame.bytes[0]
    }

    #[test]
    fn preserves_fifo_order_when_consumer_keeps_up() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(3, BufferTreatment::DropOld));

        tx.enqueue_with_size(frame(1), 1);
        tx.enqueue_with_size(frame(2), 1);
        tx.enqueue_with_size(frame(3), 1);

        assert_eq!(rx.pop_next().map(value), Some(1));
        assert_eq!(rx.pop_next().map(value), Some(2));
        assert_eq!(rx.pop_next().map(value), Some(3));
        assert_eq!(rx.pop_next().map(value), None);
    }

    #[test]
    fn drop_old_drops_old_samples_when_writer_overruns_capacity() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(2, BufferTreatment::DropOld));

        tx.enqueue_with_size(frame(1), 1);
        tx.enqueue_with_size(frame(2), 1);
        tx.enqueue_with_size(frame(3), 1);

        assert_eq!(rx.pop_next().map(value), Some(2));
        assert_eq!(rx.pop_next().map(value), Some(3));
        assert_eq!(rx.pop_next().map(value), None);
    }

    #[test]
    fn drop_new_rejects_new_samples_when_full() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(2, BufferTreatment::DropNew));

        assert!(tx.enqueue_with_size(frame(1), 1));
        assert!(tx.enqueue_with_size(frame(2), 1));
        assert!(!tx.enqueue_with_size(frame(3), 1));

        assert_eq!(rx.pop_next().map(value), Some(1));
        assert_eq!(rx.pop_next().map(value), Some(2));
        assert_eq!(rx.pop_next().map(value), None);
    }

    #[test]
    fn multi_source_buffer_keeps_sources_separate() {
        let buffer = MultiSourceBuffer::new(BufferOptions::new(2, BufferTreatment::DropOld));
        buffer.enqueue_with_size(SourceId::new("front_left").unwrap(), frame(1), 1);
        buffer.enqueue_with_size(SourceId::new("front_right").unwrap(), frame(2), 1);
        buffer.enqueue_with_size(SourceId::new("front_left").unwrap(), frame(3), 1);

        assert_eq!(buffer.source_count(), 2);
        let values: Vec<_> = buffer
            .drain_available()
            .into_iter()
            .map(|(source, frame)| (source.as_str().to_string(), value(frame)))
            .collect();
        assert_eq!(
            values,
            vec![
                ("front_left".to_string(), 1),
                ("front_left".to_string(), 3),
                ("front_right".to_string(), 2),
            ]
        );
    }

    #[test]
    fn multi_source_buffer_applies_capacity_per_source() {
        let buffer = MultiSourceBuffer::new(BufferOptions::new(1, BufferTreatment::DropOld));
        buffer.enqueue_with_size(SourceId::new("a").unwrap(), frame(1), 1);
        buffer.enqueue_with_size(SourceId::new("b").unwrap(), frame(2), 1);
        buffer.enqueue_with_size(SourceId::new("a").unwrap(), frame(3), 1);

        let values: Vec<_> = buffer
            .drain_available()
            .into_iter()
            .map(|(source, frame)| (source.as_str().to_string(), value(frame)))
            .collect();
        assert_eq!(values, vec![("a".to_string(), 3), ("b".to_string(), 2)]);
    }

    #[test]
    fn stale_samples_are_removed_before_drop_new_decides_capacity() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(2, BufferTreatment::DropNew));

        tx.enqueue_with_size(frame(1), 1);
        tx.enqueue_with_size(frame(2), 1);
        assert!(
            tx.enqueue_with_size_after_cleanup(frame(3), 1, |sample| value(sample.clone()) == 1)
        );

        assert_eq!(rx.pop_next().map(value), Some(2));
        assert_eq!(rx.pop_next().map(value), Some(3));
    }

    #[test]
    fn latch_keeps_only_latest_sample() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(5, BufferTreatment::Latch));

        tx.enqueue_with_size(frame(1), 1);
        tx.enqueue_with_size(frame(2), 1);

        assert_eq!(rx.pop_next().map(value), Some(2));
        assert_eq!(rx.pop_next().map(value), None);
    }

    #[test]
    fn count_window_returns_first_count_in_fifo_order() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(5, BufferTreatment::DropOld));

        tx.enqueue_with_size(frame(1), 1);
        tx.enqueue_with_size(frame(2), 1);
        tx.enqueue_with_size(frame(3), 1);
        tx.enqueue_with_size(frame(4), 1);

        let values: Vec<u8> = rx.pop_count(2).into_iter().map(value).collect();
        assert_eq!(values, vec![1, 2]);
        assert_eq!(rx.pop_next().map(value), Some(3));
    }

    #[test]
    fn stats_count_drop_old_bytes_and_consumed_latency() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(2, BufferTreatment::DropOld));
        let stats = tx.stats_handle();

        tx.enqueue_with_size(frame(1), 10);
        tx.enqueue_with_size(frame(2), 20);
        tx.enqueue_with_size(frame(3), 30);

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.accepted, 3);
        assert_eq!(snapshot.accepted_bytes, 60);
        assert_eq!(snapshot.dropped_old, 1);
        assert_eq!(snapshot.dropped_bytes_old, 10);
        assert_eq!(snapshot.depth, 2);
        assert!(snapshot.ingress_samples_per_second_5s > 0.0);
        assert!(snapshot.ingress_mb_per_second_5s > 0.0);

        assert_eq!(rx.pop_next().map(value), Some(2));
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.consumed, 1);
        assert_eq!(snapshot.consumed_bytes, 20);
        assert_eq!(snapshot.depth, 1);
        assert!(snapshot.latency_max_ms >= snapshot.latency_average_ms);
        assert!(snapshot.egress_samples_per_second_5s > 0.0);
        assert!(snapshot.egress_mb_per_second_5s > 0.0);
    }

    #[test]
    fn stats_count_drop_new_bytes() {
        let (tx, _rx) = lossy_sample_buffer(BufferOptions::new(1, BufferTreatment::DropNew));
        let stats = tx.stats_handle();

        assert!(tx.enqueue_with_size(frame(1), 11));
        assert!(!tx.enqueue_with_size(frame(2), 22));

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.accepted, 1);
        assert_eq!(snapshot.dropped_new, 1);
        assert_eq!(snapshot.dropped_bytes_new, 22);
        assert_eq!(snapshot.depth, 1);
    }

    #[test]
    fn stats_count_freshness_drops_separately() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(3, BufferTreatment::DropOld));
        let stats = tx.stats_handle();

        tx.enqueue_with_size(frame(1), 10);
        tx.enqueue_with_size(frame(2), 20);
        rx.discard_stale(|sample| value(sample.clone()) == 1);

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.dropped_stale, 1);
        assert_eq!(snapshot.dropped_bytes_stale, 10);
        assert_eq!(snapshot.dropped_old, 0);
        assert_eq!(snapshot.dropped_new, 0);
        assert_eq!(snapshot.depth, 1);
    }

    #[test]
    fn stats_count_latch_replacements_separately() {
        let (tx, mut rx) = lossy_sample_buffer(BufferOptions::new(8, BufferTreatment::Latch));
        let stats = tx.stats_handle();

        tx.enqueue_with_size(frame(1), 10);
        tx.enqueue_with_size(frame(2), 20);
        tx.enqueue_with_size(frame(3), 30);

        let snapshot = stats.snapshot();
        assert_eq!(snapshot.accepted, 3);
        assert_eq!(snapshot.replaced_latch, 2);
        assert_eq!(snapshot.replaced_latch_bytes, 30);
        assert_eq!(snapshot.depth, 1);
        assert_eq!(rx.pop_next().map(value), Some(3));
    }
}
