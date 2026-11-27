//! Deterministic **simulated** Telegram source used by tests and the simulated benchmark.
//!
//! This is NOT Telegram. It models: per-connection bandwidth limits (the reason more workers help),
//! a shared link cap, latency, scripted errors (FloodWait, DC migration, CDN redirect, auth loss,
//! transient failures) and per-request accounting. Content is a pure function of
//! `(seed, byte offset)`, so any downloaded file can be verified without storing the original.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::source::{ChunkRequest, ChunkSource, FetchError};

fn mix(mut x: u64) -> u64 {
    // splitmix64 finalizer
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

/// Fill `buf` with the simulated file content that starts at byte `offset`.
pub fn fill(seed: u64, offset: u64, buf: &mut [u8]) {
    let mut pos = 0usize;
    let mut word = offset / 8;
    let mut skip = (offset % 8) as usize;
    while pos < buf.len() {
        let bytes = mix(seed ^ word.wrapping_mul(0x9E3779B97F4A7C15)).to_le_bytes();
        let take = (8 - skip).min(buf.len() - pos);
        buf[pos..pos + take].copy_from_slice(&bytes[skip..skip + take]);
        pos += take;
        skip = 0;
        word += 1;
    }
}

/// Verify that the file at `path` has exactly the simulated content (streaming, 1 MiB at a time).
pub fn verify_file(path: &Path, seed: u64, size: u64) -> std::io::Result<bool> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    if f.metadata()?.len() != size {
        return Ok(false);
    }
    let mut got = vec![0u8; 1 << 20];
    let mut want = vec![0u8; 1 << 20];
    let mut off = 0u64;
    while off < size {
        let n = ((size - off) as usize).min(got.len());
        f.read_exact(&mut got[..n])?;
        fill(seed, off, &mut want[..n]);
        if got[..n] != want[..n] {
            return Ok(false);
        }
        off += n as u64;
    }
    Ok(true)
}

#[derive(Debug, Clone)]
pub struct MockConfig {
    pub seed: u64,
    pub size: u64,
    pub latency: Duration,
    /// Bytes/s one connection can sustain (Telegram limits single-connection throughput).
    pub per_conn_bps: Option<u64>,
    /// Bytes/s of the shared network link.
    pub link_bps: Option<u64>,
    /// If set, the file lives on this DC; requests to any other DC get `FileMigrate`.
    pub file_dc: Option<u32>,
}

impl MockConfig {
    pub fn instant(seed: u64, size: u64) -> Self {
        Self {
            seed,
            size,
            latency: Duration::ZERO,
            per_conn_bps: None,
            link_bps: None,
            file_dc: None,
        }
    }
}

pub struct MockSource {
    cfg: MockConfig,
    script: Mutex<VecDeque<FetchError>>,
    pub offline: AtomicBool,
    pub invalid_session: AtomicBool,
    pub cdn: AtomicBool,
    link_free_at: tokio::sync::Mutex<Instant>,
    in_flight: AtomicUsize,
    pub max_in_flight: AtomicUsize,
    pub requests: AtomicU64,
    pub ensure_dc_calls: AtomicU32,
    authorized: Mutex<Vec<u32>>,
    per_index: Mutex<HashMap<u32, u32>>,
    pub timestamps: Mutex<Vec<Instant>>,
    /// Requests whose parameters violate Telegram's rules (must stay 0).
    pub invalid_requests: AtomicU64,
}

impl MockSource {
    pub fn new(cfg: MockConfig) -> Self {
        Self {
            cfg,
            script: Mutex::new(VecDeque::new()),
            offline: AtomicBool::new(false),
            invalid_session: AtomicBool::new(false),
            cdn: AtomicBool::new(false),
            link_free_at: tokio::sync::Mutex::new(Instant::now()),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            requests: AtomicU64::new(0),
            ensure_dc_calls: AtomicU32::new(0),
            authorized: Mutex::new(vec![]),
            per_index: Mutex::new(HashMap::new()),
            timestamps: Mutex::new(vec![]),
            invalid_requests: AtomicU64::new(0),
        }
    }

    /// Queue an error to be returned by the next request(s), in order.
    pub fn push_error(&self, e: FetchError, times: usize) {
        let mut s = self.script.lock().unwrap();
        for _ in 0..times {
            s.push_back(e.clone());
        }
    }
    pub fn requests_for(&self, index: u32) -> u32 {
        *self.per_index.lock().unwrap().get(&index).unwrap_or(&0)
    }
    pub fn distinct_chunks_requested(&self) -> usize {
        self.per_index.lock().unwrap().len()
    }
    pub fn seed(&self) -> u64 {
        self.cfg.seed
    }
}

struct InFlight<'a>(&'a AtomicUsize);
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

#[async_trait]
impl ChunkSource for MockSource {
    async fn fetch(&self, req: &ChunkRequest) -> Result<Vec<u8>, FetchError> {
        self.requests.fetch_add(1, SeqCst);
        self.timestamps.lock().unwrap().push(Instant::now());
        *self.per_index.lock().unwrap().entry(req.index).or_default() += 1;
        if crate::chunk::ChunkPlan::validate_request(req.offset, req.limit as u64).is_err() {
            self.invalid_requests.fetch_add(1, SeqCst);
        }
        let n = self.in_flight.fetch_add(1, SeqCst) + 1;
        self.max_in_flight.fetch_max(n, SeqCst);
        let _guard = InFlight(&self.in_flight);

        if self.invalid_session.load(SeqCst) {
            return Err(FetchError::AuthInvalid);
        }
        if self.offline.load(SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
            return Err(FetchError::Transient("network unreachable".into()));
        }
        if self.cdn.load(SeqCst) {
            return Err(FetchError::CdnRedirect);
        }
        if let Some(e) = self.script.lock().unwrap().pop_front() {
            return Err(e);
        }
        if let Some(dc) = self.cfg.file_dc {
            if req.dc != Some(dc) {
                return Err(FetchError::FileMigrate { dc });
            }
            if !self.authorized.lock().unwrap().contains(&dc) {
                return Err(FetchError::Fatal(format!(
                    "DC {dc} used before authorization"
                )));
            }
        }

        let len = (self.cfg.size.saturating_sub(req.offset)).min(req.limit as u64) as usize;
        let now = Instant::now();
        let per_conn = self
            .cfg
            .per_conn_bps
            .map(|bps| Duration::from_secs_f64(len as f64 / bps as f64))
            .unwrap_or(Duration::ZERO);
        let mut transfer_done = now + per_conn;
        if let Some(bps) = self.cfg.link_bps {
            // Reserve a slot on the shared link; all connections share `bps` in total.
            let tx = Duration::from_secs_f64(len as f64 / bps as f64);
            let mut free = self.link_free_at.lock().await;
            let start = (*free).max(now);
            let finish = start + tx;
            *free = finish;
            drop(free);
            transfer_done = transfer_done.max(finish);
        }
        let done_at = transfer_done + self.cfg.latency;
        if done_at > now {
            tokio::time::sleep_until(tokio::time::Instant::from_std(done_at)).await;
        }
        let mut out = vec![0u8; len];
        fill(self.cfg.seed, req.offset, &mut out);
        Ok(out)
    }

    async fn ensure_dc(&self, dc: u32) -> Result<(), FetchError> {
        self.ensure_dc_calls.fetch_add(1, SeqCst);
        tokio::time::sleep(Duration::from_millis(20)).await; // export/import round trip
        self.authorized.lock().unwrap().push(dc);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_is_offset_consistent() {
        let mut whole = vec![0u8; 100];
        fill(7, 3, &mut whole);
        let mut a = vec![0u8; 40];
        let mut b = vec![0u8; 60];
        fill(7, 3, &mut a);
        fill(7, 43, &mut b);
        assert_eq!([a, b].concat(), whole);
        let mut other = vec![0u8; 100];
        fill(8, 3, &mut other);
        assert_ne!(other, whole);
    }
}
