//! Data-center manager: remembers which DC holds the file, authorizes each DC exactly once even
//! when many workers hit `FILE_MIGRATE` simultaneously, and keeps per-DC request metrics.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;

use crate::source::{ChunkSource, FetchError};

#[derive(Debug, Clone, Default, Serialize)]
pub struct DcStats {
    pub requests: u64,
    pub failures: u64,
    /// Exponentially weighted moving average of successful request latency.
    pub avg_latency_ms: f64,
}

#[derive(Default)]
pub struct DcManager {
    authorized: tokio::sync::Mutex<HashSet<u32>>,
    stats: Mutex<HashMap<u32, DcStats>>,
    current: AtomicU32,
    migrations: AtomicU32,
}

impl DcManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 0 means "home DC / unknown".
    pub fn current(&self) -> u32 {
        self.current.load(Ordering::Relaxed)
    }

    pub fn migrations(&self) -> u32 {
        self.migrations.load(Ordering::Relaxed)
    }

    /// Authorize `dc` (once) and switch the job to it.
    pub async fn migrate_to(&self, dc: u32, source: &dyn ChunkSource) -> Result<(), FetchError> {
        {
            let mut set = self.authorized.lock().await; // serializes concurrent migrators
            if !set.contains(&dc) {
                source.ensure_dc(dc).await?;
                set.insert(dc);
            }
        }
        if self.current.swap(dc, Ordering::Relaxed) != dc {
            self.migrations.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    pub fn record(&self, dc: u32, latency: Duration, ok: bool) {
        let mut m = self.stats.lock().unwrap();
        let s = m.entry(dc).or_default();
        s.requests += 1;
        if ok {
            let ms = latency.as_secs_f64() * 1000.0;
            s.avg_latency_ms = if s.avg_latency_ms == 0.0 {
                ms
            } else {
                s.avg_latency_ms * 0.8 + ms * 0.2
            };
        } else {
            s.failures += 1;
        }
    }

    pub fn snapshot(&self) -> HashMap<u32, DcStats> {
        self.stats.lock().unwrap().clone()
    }
}
