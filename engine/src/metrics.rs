//! Lock-free counters shared between workers, the writer thread and the progress ticker.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub struct Metrics {
    pub fetched_bytes: AtomicU64,
    pub written_bytes: AtomicU64,
    pub write_nanos: AtomicU64,
    pub requests: AtomicU64,
    pub failures: AtomicU64,
    pub retries: AtomicU64,
    pub timeouts: AtomicU64,
    pub floods: AtomicU64,
    pub latency_nanos: AtomicU64,
    pub latency_samples: AtomicU64,
}

impl Metrics {
    pub fn add(c: &AtomicU64, n: u64) {
        c.fetch_add(n, Relaxed);
    }
    pub fn get(c: &AtomicU64) -> u64 {
        c.load(Relaxed)
    }
    pub fn avg_latency_ms(&self) -> f64 {
        let n = Self::get(&self.latency_samples);
        if n == 0 {
            0.0
        } else {
            Self::get(&self.latency_nanos) as f64 / n as f64 / 1e6
        }
    }
    /// Sustained disk write speed in MB/s while the writer was actually writing.
    pub fn disk_write_mbps(&self) -> f64 {
        let ns = Self::get(&self.write_nanos);
        if ns == 0 {
            0.0
        } else {
            Self::get(&self.written_bytes) as f64 / (ns as f64 / 1e9) / 1e6
        }
    }
}
