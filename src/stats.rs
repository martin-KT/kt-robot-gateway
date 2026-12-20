//! Per-process efficiency counters (Phase 5).
//!
//! Exposed via `status` BlobSample as a `gateway_stats` record. `skipped_ticks_total`
//! remains a `kt_process` / runtime metric, not duplicated here.

use serde_json::json;

#[derive(Debug, Default, Clone)]
pub struct StepStats {
    pub steps: u64,
    pub accepted: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub writes: u64,
    pub stream_frames: u64,
    pub rate_limited: u64,
    pub freshness_dropped: u64,
    pub collect_rebuilds: u64,
    pub status_writes: u64,
    pub step_ns_last: u64,
    pub step_ns_total: u64,
}

impl StepStats {
    pub fn record_accept(&mut self, bytes: usize) {
        self.accepted = self.accepted.saturating_add(1);
        self.bytes_in = self.bytes_in.saturating_add(bytes as u64);
    }

    pub fn record_write(&mut self, bytes: usize) {
        self.writes = self.writes.saturating_add(1);
        self.bytes_out = self.bytes_out.saturating_add(bytes as u64);
    }

    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "type": "gateway_stats",
            "lane": "_gateway",
            "stream_id": "counters",
            "label": "gateway_stats",
            "status": "connected",
            "last_ok_ms_ago": 0,
            "last_error": null,
            "steps": self.steps,
            "accepted": self.accepted,
            "bytes_in": self.bytes_in,
            "bytes_out": self.bytes_out,
            "writes": self.writes,
            "stream_frames": self.stream_frames,
            "rate_limited": self.rate_limited,
            "freshness_dropped": self.freshness_dropped,
            "collect_rebuilds": self.collect_rebuilds,
            "status_writes": self.status_writes,
            "step_ns_last": self.step_ns_last,
            "step_ns_total": self.step_ns_total
        })
    }
}
