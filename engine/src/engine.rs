//! The download engine for a single file.
//!
//! ```text
//!  shared chunk queue ──► N async workers ──► bounded mpsc ──► single writer thread
//!   (lowest offset first)   fetch + retry        (memory cap)     pwrite → .part
//!                           flood gate / DC                        crc32 → sync → manifest (atomic)
//!  progress ticker ──► metrics ──► adaptive controller ──► worker target (watch)
//! ```
//!
//! * Workers pull chunk indices from one queue, so a slow connection simply takes fewer chunks.
//! * Only the writer touches the file; every chunk has a distinct offset, so writes cannot overlap.
//! * Memory is bounded: `channel_depth` queued chunks + at most one in-flight chunk per worker.
//! * Pause/cancel/abort are a `watch` state, observed without polling or busy loops.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::adaptive::{AdaptiveConfig, AdaptiveController, EpochSample};
use crate::chunk::{ChunkPlan, CHUNK_SIZE};
use crate::dc::{DcManager, DcStats};
use crate::error::EngineError;
use crate::flood::FloodGate;
use crate::manifest::{
    manifest_path, part_path, remove_manifest_files, verify_done, ChunkStatus, ChunkTable,
    Manifest, ManifestLoad,
};
use crate::metrics::Metrics;
use crate::partfile::{default_opener, PartFile, PartOpener};
use crate::source::{ChunkRequest, ChunkSource, FetchError};

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub chunk_size: u64,
    pub min_workers: usize,
    pub start_workers: usize,
    pub max_workers: usize,
    /// Adapt the worker count to measured throughput. When false, exactly `start_workers` run.
    pub adaptive: bool,
    pub request_timeout: Duration,
    /// Retries per chunk for transient errors (FloodWait and DC migration do not count).
    pub max_retries: u32,
    pub retry_base: Duration,
    pub manifest_interval: Duration,
    pub progress_interval: Duration,
    pub adapt_interval: Duration,
    pub verify_on_resume: bool,
    pub verify_on_finalize: bool,
    /// FloodWaits longer than this stop the job (state preserved) instead of blocking it.
    pub max_flood_wait: Duration,
    /// Chunks buffered between workers and the writer (memory cap = depth × chunk_size).
    pub channel_depth: usize,
    /// Optional per-job ceiling (used by fixed-worker and adaptive-max desktop settings)
    /// applied on top of any live queue budget cap.
    pub per_job_worker_cap: Option<usize>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            chunk_size: CHUNK_SIZE,
            min_workers: 1,
            start_workers: 2,
            max_workers: 8,
            adaptive: true,
            request_timeout: Duration::from_secs(30),
            max_retries: 5,
            retry_base: Duration::from_millis(250),
            manifest_interval: Duration::from_millis(750),
            progress_interval: Duration::from_millis(400),
            adapt_interval: Duration::from_secs(3),
            verify_on_resume: true,
            verify_on_finalize: true,
            max_flood_wait: Duration::from_secs(3600),
            channel_depth: 32,
            per_job_worker_cap: None,
        }
    }
}

impl EngineConfig {
    /// Presets from the product spec. Workers per file: Conservative 2, Balanced 4, Fast 8,
    /// Aggressive 12, Experimental 16. Presets fix the *ceiling*; the adaptive controller decides
    /// how much of it is actually worth using.
    pub fn profile(name: &str) -> Option<Self> {
        let max = match name.to_ascii_lowercase().as_str() {
            "conservative" => 2,
            "balanced" => 4,
            "fast" => 8,
            "aggressive" => 12,
            "experimental" => 16,
            _ => return None,
        };
        Some(Self {
            start_workers: 2.min(max),
            max_workers: max,
            ..Self::default()
        })
    }

    pub fn fixed_workers(n: usize) -> Self {
        Self {
            start_workers: n,
            min_workers: n,
            max_workers: n,
            adaptive: false,
            ..Self::default()
        }
    }

    fn validate(&self) -> Result<(), EngineError> {
        let bad = |m: &str| Err(EngineError::Config(m.into()));
        if self.min_workers == 0 || self.min_workers > self.max_workers {
            return bad("min_workers must be in 1..=max_workers");
        }
        if self.start_workers < self.min_workers || self.start_workers > self.max_workers {
            return bad("start_workers must be within min_workers..=max_workers");
        }
        if self.max_workers > 64 {
            return bad("max_workers above 64 is refused to protect the account from flood limits");
        }
        if self.channel_depth == 0 {
            return bad("channel_depth must be > 0");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Paused,
    Cancelled,
    /// Internal: a fatal error stopped the job.
    Aborted,
}

#[derive(Debug, Clone)]
pub struct JobSpec {
    pub id: String,
    /// Stable remote identity; a manifest from a different source is never reused.
    pub source_id: String,
    /// Final destination path (already sanitized by the caller).
    pub dest: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Progress {
    pub state: Option<RunState>,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub instant_bps: f64,
    pub avg_bps: f64,
    pub peak_bps: f64,
    pub eta_secs: Option<f64>,
    pub workers_target: usize,
    pub workers_active: usize,
    pub chunks_total: u32,
    pub chunks_done: u32,
    pub chunks_failed: u32,
    pub chunks_corrupted: u32,
    pub flood_wait_remaining_secs: Option<f64>,
    pub dc: u32,
    pub requests: u64,
    pub retries: u64,
    pub failures: u64,
    pub chunk_size: u64,
    pub avg_latency_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub path: PathBuf,
    pub total_bytes: u64,
    pub bytes_this_run: u64,
    pub resumed_chunks: u32,
    pub corrupted_chunks: u32,
    pub requests: u64,
    pub retries: u64,
    pub failures: u64,
    pub timeouts: u64,
    pub floods: u64,
    pub migrations: u32,
    pub elapsed_secs: f64,
    pub avg_bps: f64,
    pub peak_bps: f64,
    pub avg_latency_ms: f64,
    pub disk_write_mbps: f64,
    pub final_workers: usize,
    pub recommended_workers: usize,
    pub per_worker_bytes: Vec<u64>,
    pub dc_stats: HashMap<u32, DcStats>,
}

#[derive(Debug)]
pub enum Outcome {
    Completed(Report),
    Paused(Report),
    Cancelled,
}

/// Handle to a running download.
pub struct Download {
    state: Arc<watch::Sender<RunState>>,
    progress: watch::Receiver<Progress>,
    join: JoinHandle<Result<Outcome, EngineError>>,
}

impl Download {
    /// Stop requesting new chunks, let in-flight ones land, persist the manifest, return `Paused`.
    pub fn pause(&self) {
        self.state.send_if_modified(|s| {
            let ok = *s == RunState::Running;
            if ok {
                *s = RunState::Paused;
            }
            ok
        });
    }
    /// Stop immediately and delete the `.part` and `.manifest` files.
    pub fn cancel(&self) {
        self.state.send_if_modified(|s| {
            let ok = matches!(*s, RunState::Running | RunState::Paused);
            if ok {
                *s = RunState::Cancelled;
            }
            ok
        });
    }
    pub fn progress(&self) -> Progress {
        self.progress.borrow().clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<Progress> {
        self.progress.clone()
    }
    pub async fn wait(self) -> Result<Outcome, EngineError> {
        match self.join.await {
            Ok(r) => r,
            Err(e) => Err(EngineError::Source(format!("engine task panicked: {e}"))),
        }
    }
}

#[derive(Clone)]
pub struct Engine {
    cfg: EngineConfig,
    opener: PartOpener,
}

impl Engine {
    pub fn new(cfg: EngineConfig) -> Self {
        Self {
            cfg,
            opener: default_opener(),
        }
    }
    /// Replace file I/O (used by fault-injection tests).
    pub fn with_opener(mut self, opener: PartOpener) -> Self {
        self.opener = opener;
        self
    }
    pub fn with_config(&self, cfg: EngineConfig) -> Self {
        Self {
            cfg,
            opener: self.opener.clone(),
        }
    }
    pub fn config(&self) -> &EngineConfig {
        &self.cfg
    }

    pub fn start(&self, spec: JobSpec, source: Arc<dyn ChunkSource>) -> Download {
        self.start_with_state(spec, source, Arc::new(watch::channel(RunState::Running).0))
    }

    pub fn start_with_state(
        &self,
        spec: JobSpec,
        source: Arc<dyn ChunkSource>,
        state: Arc<watch::Sender<RunState>>,
    ) -> Download {
        self.start_with_state_and_cap(spec, source, state, None)
    }

    /// Starts a download whose active worker count is dynamically bounded by an optional
    /// external `cap` watch channel (used by `DownloadQueue` for live worker rebalancing).
    pub fn start_with_state_and_cap(
        &self,
        spec: JobSpec,
        source: Arc<dyn ChunkSource>,
        state: Arc<watch::Sender<RunState>>,
        cap: Option<watch::Receiver<usize>>,
    ) -> Download {
        let (ptx, prx) = watch::channel(Progress::default());
        let cfg = self.cfg.clone();
        let opener = self.opener.clone();
        let st = state.clone();
        let join = tokio::spawn(async move { run(cfg, opener, spec, source, st, ptx, cap).await });
        Download {
            state,
            progress: prx,
            join,
        }
    }
}

/* ------------------------------------------------------------------ internals */

struct Shared {
    queue: Mutex<VecDeque<u32>>,
    table: Mutex<ChunkTable>,
    metrics: Metrics,
    flood: FloodGate,
    dc: DcManager,
    abort_err: Mutex<Option<EngineError>>,
    active: AtomicUsize,
    worker_bytes: Vec<AtomicU64>,
    /// Becomes true once the last chunk has been handed to a worker; wakes parked workers so they exit.
    drained: watch::Sender<bool>,
}

struct Prepared {
    pf: Box<dyn PartFile>,
    manifest: Manifest,
    table: ChunkTable,
    resumed: u32,
    corrupted: u32,
}

fn prepare(
    opener: &PartOpener,
    cfg: &EngineConfig,
    spec: &JobSpec,
    plan: &ChunkPlan,
) -> Result<Prepared, EngineError> {
    if spec.dest.exists() {
        return Err(EngineError::DestinationExists(spec.dest.clone()));
    }
    if let Some(parent) = spec.dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(EngineError::from_io)?;
        }
    }
    let part = part_path(&spec.dest);
    let mpath = manifest_path(&spec.dest);

    let part_len = std::fs::metadata(&part).map(|m| m.len()).ok();
    let (loaded, recovered_from_backup) = match Manifest::load_recoverable(&mpath)? {
        ManifestLoad::Missing => (None, false),
        ManifestLoad::Valid(m) => (Some(m), false),
        ManifestLoad::RecoveredFromBackup(m) => (Some(m), true),
        ManifestLoad::Corrupted(reason) => {
            if part_len.is_some_and(|len| len > 0) {
                return Err(EngineError::Manifest(format!(
                    "existing partial download manifest is corrupted ({reason}) and no valid backup was found; existing partial file was preserved untouched"
                )));
            }
            (None, false)
        }
    };
    if let Some(ref existing) = loaded {
        if existing.source_id == spec.source_id && existing.file_size != spec.size {
            return Err(EngineError::Manifest(format!(
                "existing partial download manifest expects {} bytes for '{}', but requested file is {} bytes; preserving existing partial file untouched",
                existing.file_size, spec.source_id, spec.size
            )));
        }
        if existing.source_id == spec.source_id
            && existing.file_size == spec.size
            && existing.chunk_size != plan.chunk()
        {
            return Err(EngineError::Manifest(format!(
                "existing partial download manifest uses chunk_size {} bytes, which is incompatible with requested chunk_size {} bytes; resume must keep the original chunk size or restart cleanly",
                existing.chunk_size,
                plan.chunk()
            )));
        }
    }
    let part_usable = part_len.is_some_and(|len| {
        if spec.size == 0 {
            len == 0
        } else {
            len > 0 && len <= spec.size
        }
    });
    let reusable = loaded
        .filter(|m| m.compatible(&spec.source_id, spec.size, plan.chunk()))
        .filter(|_| part_usable);
    let fresh = reusable.is_none();
    let mut manifest = reusable
        .unwrap_or_else(|| Manifest::new(&spec.source_id, spec.size, plan.chunk(), &spec.dest));

    let mut pf = (opener)(&part, spec.size, fresh).map_err(EngineError::from_io)?;

    let mut table = ChunkTable::new(plan.count());
    manifest.done.retain(|&i, _| i < plan.count());
    for &i in manifest.done.keys() {
        table.set(i, ChunkStatus::Unverified);
    }
    let recorded = manifest.done.len() as u32;
    let mut corrupted = 0;
    if fresh {
        manifest.done.clear();
        manifest.save_atomic(&mpath).map_err(EngineError::from_io)?;
    } else if cfg.verify_on_resume {
        corrupted =
            verify_done(&mut *pf, plan, &mut manifest, &mut table).map_err(EngineError::from_io)?;
        if corrupted > 0 || recovered_from_backup {
            manifest.save_atomic(&mpath).map_err(EngineError::from_io)?;
        }
    } else if recovered_from_backup {
        manifest.save_atomic(&mpath).map_err(EngineError::from_io)?;
    }
    Ok(Prepared {
        pf,
        manifest,
        table,
        resumed: recorded - corrupted,
        corrupted,
    })
}

fn abort(sh: &Shared, state: &watch::Sender<RunState>, err: EngineError) {
    {
        let mut g = sh.abort_err.lock().unwrap();
        if g.is_none() {
            *g = Some(err);
        }
    }
    state.send_if_modified(|s| {
        let ok = *s == RunState::Running;
        if ok {
            *s = RunState::Aborted;
        }
        ok
    });
}

enum Fetched {
    Data(Vec<u8>),
    Stopped,
    ChunkFailed,
    Fatal(EngineError),
}

struct Ctx {
    cfg: EngineConfig,
    plan: ChunkPlan,
    sh: Arc<Shared>,
    source: Arc<dyn ChunkSource>,
}

async fn fetch_one(ctx: &Ctx, index: u32, state_rx: &mut watch::Receiver<RunState>) -> Fetched {
    let sh = &ctx.sh;
    let expected = ctx.plan.len(index) as usize;
    let mut attempt = 0u32;
    let mut migrations = 0u32;
    loop {
        // Gate: stop if asked, wait out any FloodWait.
        loop {
            let st = *state_rx.borrow_and_update();
            if st != RunState::Running {
                return Fetched::Stopped;
            }
            match sh.flood.remaining() {
                Some(d) => {
                    tokio::select! {
                        _ = tokio::time::sleep(d) => {}
                        _ = state_rx.changed() => {}
                    }
                }
                None => break,
            }
        }

        let dc = sh.dc.current();
        let req = ChunkRequest {
            index,
            offset: ctx.plan.offset(index),
            limit: ctx.plan.request_limit(),
            dc: (dc != 0).then_some(dc),
        };
        let started = Instant::now();
        let mut hard = state_rx.clone();
        let res = tokio::select! {
            r = tokio::time::timeout(ctx.cfg.request_timeout, ctx.source.fetch(&req)) => Some(r),
            _ = async { let _ = hard.wait_for(|s| matches!(s, RunState::Cancelled | RunState::Aborted)).await; } => None,
        };
        let Some(res) = res else {
            return Fetched::Stopped;
        };
        Metrics::add(&sh.metrics.requests, 1);
        let latency = started.elapsed();

        let transient: String = match res {
            Err(_) => {
                Metrics::add(&sh.metrics.timeouts, 1);
                sh.dc.record(dc, latency, false);
                format!("request timed out after {:?}", ctx.cfg.request_timeout)
            }
            Ok(Ok(data)) => {
                if data.len() == expected {
                    sh.dc.record(dc, latency, true);
                    Metrics::add(&sh.metrics.latency_nanos, latency.as_nanos() as u64);
                    Metrics::add(&sh.metrics.latency_samples, 1);
                    return Fetched::Data(data);
                }
                sh.dc.record(dc, latency, false);
                if data.len() > expected {
                    return Fetched::Fatal(EngineError::Source(format!(
                        "server returned {} bytes for a {expected}-byte chunk (file size mismatch)",
                        data.len()
                    )));
                }
                format!("short read: {} of {expected} bytes", data.len())
            }
            Ok(Err(FetchError::FloodWait { seconds })) => {
                Metrics::add(&sh.metrics.floods, 1);
                if Duration::from_secs(seconds) > ctx.cfg.max_flood_wait {
                    return Fetched::Fatal(EngineError::FloodWaitTooLong { seconds });
                }
                sh.flood.trigger(seconds);
                continue; // not a failure; the gate at the loop head waits for exactly `seconds`
            }
            Ok(Err(FetchError::FileMigrate { dc: target })) => {
                migrations += 1;
                if migrations > 8 {
                    return Fetched::Fatal(EngineError::Source(
                        "too many data-center redirects".into(),
                    ));
                }
                match sh.dc.migrate_to(target, &*ctx.source).await {
                    Ok(()) => continue,
                    Err(FetchError::AuthInvalid) => {
                        return Fetched::Fatal(EngineError::AuthInvalid)
                    }
                    Err(FetchError::Fatal(m)) => return Fetched::Fatal(EngineError::Source(m)),
                    Err(e) => format!("could not authorize DC {target}: {e:?}"),
                }
            }
            Ok(Err(FetchError::CdnRedirect)) => return Fetched::Fatal(EngineError::CdnUnsupported),
            Ok(Err(FetchError::AuthInvalid)) => return Fetched::Fatal(EngineError::AuthInvalid),
            Ok(Err(FetchError::Fatal(m))) => return Fetched::Fatal(EngineError::Source(m)),
            Ok(Err(FetchError::Transient(m))) => {
                sh.dc.record(dc, latency, false);
                m
            }
        };

        Metrics::add(&sh.metrics.failures, 1);
        attempt += 1;
        if attempt > ctx.cfg.max_retries {
            let _ = transient;
            return Fetched::ChunkFailed;
        }
        Metrics::add(&sh.metrics.retries, 1);
        // Exponential backoff with deterministic per-chunk jitter to avoid synchronized retries.
        let backoff = ctx.cfg.retry_base * 2u32.saturating_pow(attempt - 1).min(64);
        let jitter = Duration::from_millis((index as u64).wrapping_mul(2654435761) % 100);
        tokio::select! {
            _ = tokio::time::sleep(backoff + jitter) => {}
            _ = state_rx.changed() => {}
        }
    }
}

async fn worker(
    id: usize,
    ctx: Arc<Ctx>,
    state: Arc<watch::Sender<RunState>>,
    mut target_rx: watch::Receiver<usize>,
    mut cap_rx: Option<watch::Receiver<usize>>,
    tx: mpsc::Sender<(u32, Vec<u8>)>,
) {
    let mut state_rx = state.subscribe();
    let mut drained_rx = ctx.sh.drained.subscribe();
    loop {
        let st = *state_rx.borrow_and_update();
        if st != RunState::Running {
            return;
        }
        let cap_limit = cap_rx
            .as_mut()
            .map(|c| *c.borrow_and_update())
            .unwrap_or(usize::MAX);
        let target = (*target_rx.borrow_and_update()).min(cap_limit);
        if id >= target {
            // Parked by adaptive controller or dynamic queue cap: sleep until target, cap, or run state changes.
            if *drained_rx.borrow_and_update() {
                return;
            }
            tokio::select! {
                _ = target_rx.changed() => {}
                _ = async {
                    match cap_rx.as_mut() {
                        Some(c) => { let _ = c.changed().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => {}
                _ = state_rx.changed() => {}
                _ = drained_rx.changed() => {}
            }
            continue;
        }
        let popped = {
            let mut q = ctx.sh.queue.lock().unwrap();
            let i = q.pop_front();
            if q.is_empty() {
                ctx.sh.drained.send_replace(true);
            }
            i
        };
        let Some(index) = popped else { return };
        ctx.sh.active.fetch_add(1, Relaxed);
        let res = fetch_one(&ctx, index, &mut state_rx).await;
        ctx.sh.active.fetch_sub(1, Relaxed);
        match res {
            Fetched::Data(data) => {
                let n = data.len() as u64;
                Metrics::add(&ctx.sh.metrics.fetched_bytes, n);
                ctx.sh.worker_bytes[id].fetch_add(n, Relaxed);
                if tx.send((index, data)).await.is_err() {
                    return; // writer is gone (disk error); the engine reports it
                }
            }
            Fetched::Stopped => return,
            Fetched::ChunkFailed => ctx.sh.table.lock().unwrap().set(index, ChunkStatus::Failed),
            Fetched::Fatal(e) => {
                abort(&ctx.sh, &state, e);
                return;
            }
        }
    }
}

struct WriterResult {
    pf: Box<dyn PartFile>,
    manifest: Manifest,
    result: std::io::Result<()>,
}

/// Runs on a dedicated blocking thread. A chunk is recorded in the manifest only after the
/// data was synced, so the manifest never claims bytes that a crash could have lost.
fn writer_loop(
    mut pf: Box<dyn PartFile>,
    mut rx: mpsc::Receiver<(u32, Vec<u8>)>,
    plan: ChunkPlan,
    mut manifest: Manifest,
    mpath: PathBuf,
    sh: Arc<Shared>,
    interval: Duration,
) -> WriterResult {
    let mut unsynced: Vec<(u32, u32)> = Vec::new();
    let mut last_flush = Instant::now();

    fn flush(
        pf: &mut dyn PartFile,
        manifest: &mut Manifest,
        unsynced: &mut Vec<(u32, u32)>,
        mpath: &Path,
        sh: &Shared,
    ) -> std::io::Result<()> {
        if unsynced.is_empty() {
            return Ok(());
        }
        pf.sync()?;
        let mut t = sh.table.lock().unwrap();
        for (i, crc) in unsynced.drain(..) {
            manifest.done.insert(i, crc);
            t.set(i, ChunkStatus::Verified);
        }
        drop(t);
        manifest.save_atomic(mpath)
    }

    let result = (|| -> std::io::Result<()> {
        while let Some((index, data)) = rx.blocking_recv() {
            let t0 = Instant::now();
            pf.write_all_at(plan.offset(index), &data)?;
            Metrics::add(&sh.metrics.write_nanos, t0.elapsed().as_nanos() as u64);
            Metrics::add(&sh.metrics.written_bytes, data.len() as u64);
            unsynced.push((index, crc32fast::hash(&data)));
            if unsynced.len() >= 64 || last_flush.elapsed() >= interval {
                flush(&mut *pf, &mut manifest, &mut unsynced, &mpath, &sh)?;
                last_flush = Instant::now();
            }
        }
        flush(&mut *pf, &mut manifest, &mut unsynced, &mpath, &sh)
    })();
    WriterResult {
        pf,
        manifest,
        result,
    }
}

struct TickerCtx {
    cfg: EngineConfig,
    sh: Arc<Shared>,
    state: Arc<watch::Sender<RunState>>,
    ptx: watch::Sender<Progress>,
    target_tx: watch::Sender<usize>,
    cap_rx: Option<watch::Receiver<usize>>,
    initial_cap: Option<usize>,
    plan: ChunkPlan,
    already_bytes: u64,
    controller: Arc<Mutex<AdaptiveController>>,
}

fn spawn_ticker(ctx: TickerCtx) -> JoinHandle<()> {
    let TickerCtx {
        cfg,
        sh,
        state,
        ptx,
        target_tx,
        cap_rx,
        initial_cap,
        plan,
        already_bytes,
        controller,
    } = ctx;
    tokio::spawn(async move {
        let started = Instant::now();
        let mut tick = tokio::time::interval(cfg.progress_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut last_t, mut last_b) = (Instant::now(), 0u64);
        let (mut ep_t, mut ep_b) = (Instant::now(), 0u64);
        let (mut ep_req, mut ep_fail, mut ep_to, mut ep_flood) =
            (0u64, 0u64, 0u64, sh.flood.triggers());
        let (mut instant, mut peak) = (0.0f64, 0.0f64);
        let mut last_cap: Option<usize> = initial_cap;
        loop {
            tick.tick().await;
            if let Some(ref c_rx) = cap_rx {
                let raw_c = *c_rx.borrow();
                let c = raw_c.min(cfg.per_job_worker_cap.unwrap_or(usize::MAX));
                if last_cap != Some(c) {
                    last_cap = Some(c);
                    if cfg.adaptive {
                        if c == 0 {
                            target_tx.send_replace(0);
                        } else {
                            let ctrl_cur = {
                                let mut ctrl = controller.lock().unwrap();
                                ctrl.set_max_workers(c);
                                ctrl.current()
                            };
                            target_tx.send_if_modified(|t| {
                                let desired = if *t == 0 {
                                    ctrl_cur
                                } else {
                                    (*t).min(ctrl_cur)
                                };
                                let ch = *t != desired;
                                *t = desired;
                                ch
                            });
                        }
                    } else {
                        target_tx.send_replace(c);
                    }
                }
            }
            let fetched = Metrics::get(&sh.metrics.fetched_bytes);
            let now = Instant::now();
            let dt = (now - last_t).as_secs_f64().max(1e-6);
            let sample = (fetched - last_b) as f64 / dt;
            instant = if instant == 0.0 {
                sample
            } else {
                instant * 0.6 + sample * 0.4
            };
            peak = peak.max(instant);
            (last_t, last_b) = (now, fetched);

            if cfg.adaptive && now - ep_t >= cfg.adapt_interval {
                let secs = (now - ep_t).as_secs_f64();
                let (req, fail, to, fl) = (
                    Metrics::get(&sh.metrics.requests),
                    Metrics::get(&sh.metrics.failures),
                    Metrics::get(&sh.metrics.timeouts),
                    sh.flood.triggers(),
                );
                let flood_active = sh.flood.remaining().is_some();
                let drained = *sh.drained.borrow();
                // Skip epochs spent entirely inside a flood wait or after the chunk queue has
                // drained: they carry no steady-state throughput signal.
                if !drained && !(flood_active && fl == ep_flood) {
                    let s = EpochSample {
                        bytes_per_sec: (fetched - ep_b) as f64 / secs,
                        requests: req - ep_req,
                        failures: fail - ep_fail,
                        timeouts: to - ep_to,
                        flood: fl > ep_flood,
                    };
                    let new = controller.lock().unwrap().observe(&s);
                    target_tx.send_if_modified(|t| {
                        let ch = *t != new;
                        *t = new;
                        ch
                    });
                }
                (ep_t, ep_b, ep_req, ep_fail, ep_to, ep_flood) = (now, fetched, req, fail, to, fl);
            }

            let (done_chunks, failed, corrupted) = {
                let t = sh.table.lock().unwrap();
                (
                    t.count(ChunkStatus::Verified) + t.count(ChunkStatus::Unverified),
                    t.count(ChunkStatus::Failed),
                    t.count(ChunkStatus::Corrupted),
                )
            };
            let run_bytes = Metrics::get(&sh.metrics.written_bytes);
            let done_bytes = (already_bytes + run_bytes).min(plan.size());
            let avg = fetched as f64 / started.elapsed().as_secs_f64().max(1e-6);
            let remaining = plan.size().saturating_sub(done_bytes);
            ptx.send_replace(Progress {
                state: Some(*state.borrow()),
                total_bytes: plan.size(),
                done_bytes,
                instant_bps: instant,
                avg_bps: avg,
                peak_bps: peak,
                eta_secs: (instant > 1.0 && remaining > 0).then(|| remaining as f64 / instant),
                workers_target: (*target_tx.borrow())
                    .min(cap_rx.as_ref().map(|c| *c.borrow()).unwrap_or(usize::MAX)),
                workers_active: sh.active.load(Relaxed),
                chunks_total: plan.count(),
                chunks_done: done_chunks,
                chunks_failed: failed,
                chunks_corrupted: corrupted,
                flood_wait_remaining_secs: sh.flood.remaining().map(|d| d.as_secs_f64()),
                dc: sh.dc.current(),
                requests: Metrics::get(&sh.metrics.requests),
                retries: Metrics::get(&sh.metrics.retries),
                failures: Metrics::get(&sh.metrics.failures),
                chunk_size: plan.chunk(),
                avg_latency_ms: sh.metrics.avg_latency_ms(),
            });
        }
    })
}

async fn run(
    cfg: EngineConfig,
    opener: PartOpener,
    spec: JobSpec,
    source: Arc<dyn ChunkSource>,
    state: Arc<watch::Sender<RunState>>,
    ptx: watch::Sender<Progress>,
    cap_rx: Option<watch::Receiver<usize>>,
) -> Result<Outcome, EngineError> {
    cfg.validate()?;
    let plan = ChunkPlan::new(spec.size, cfg.chunk_size)?;
    let mpath = manifest_path(&spec.dest);
    let part = part_path(&spec.dest);
    let started = Instant::now();

    // Phase 1: load/verify manifest, open part file (blocking I/O off the async threads).
    let prep = {
        let (opener, cfg, spec, plan) = (opener.clone(), cfg.clone(), spec.clone(), plan);
        tokio::task::spawn_blocking(move || prepare(&opener, &cfg, &spec, &plan))
            .await
            .map_err(|e| EngineError::Source(format!("prepare task failed: {e}")))??
    };
    let Prepared {
        pf,
        manifest,
        table,
        resumed,
        corrupted,
    } = prep;

    let queue: VecDeque<u32> = (0..plan.count())
        .filter(|&i| table.needs_download(i))
        .collect();
    let pending = queue.len();
    let already_bytes: u64 = (0..plan.count())
        .filter(|&i| !table.needs_download(i))
        .map(|i| plan.len(i))
        .sum();

    let hard_cap = if cap_rx.is_some() {
        64usize
    } else {
        cfg.max_workers
    };
    let raw_initial_cap = cap_rx
        .as_ref()
        .map(|c| *c.borrow())
        .unwrap_or(cfg.max_workers);
    let initial_cap = raw_initial_cap.min(cfg.per_job_worker_cap.unwrap_or(usize::MAX));
    let spawn_n = if cfg.adaptive {
        cfg.max_workers.max(initial_cap).min(hard_cap)
    } else {
        cfg.start_workers.max(initial_cap).min(hard_cap)
    }
    .min(pending.max(1));
    let sh = Arc::new(Shared {
        queue: Mutex::new(queue),
        table: Mutex::new(table),
        metrics: Metrics::default(),
        flood: FloodGate::new(),
        dc: DcManager::new(),
        abort_err: Mutex::new(None),
        active: AtomicUsize::new(0),
        worker_bytes: (0..hard_cap).map(|_| AtomicU64::new(0)).collect(),
        drained: watch::channel(false).0,
    });
    let controller_max = if cap_rx.is_some() {
        initial_cap.clamp(cfg.min_workers, hard_cap)
    } else {
        cfg.max_workers
    };
    let initial_target = if cfg.adaptive {
        cfg.start_workers.min(controller_max)
    } else {
        cfg.start_workers.min(initial_cap.max(1))
    };
    let controller = Arc::new(Mutex::new(AdaptiveController::new(AdaptiveConfig::new(
        cfg.min_workers,
        initial_target,
        controller_max,
    ))));
    let (target_tx, target_rx) = watch::channel(initial_target);
    let (tx, rx) = mpsc::channel::<(u32, Vec<u8>)>(cfg.channel_depth);

    let writer = {
        let (plan, sh, interval, mpath) = (plan, sh.clone(), cfg.manifest_interval, mpath.clone());
        tokio::task::spawn_blocking(move || {
            writer_loop(pf, rx, plan, manifest, mpath, sh, interval)
        })
    };
    let ticker = spawn_ticker(TickerCtx {
        cfg: cfg.clone(),
        sh: sh.clone(),
        state: state.clone(),
        ptx: ptx.clone(),
        target_tx: target_tx.clone(),
        cap_rx: cap_rx.clone(),
        initial_cap: cap_rx.as_ref().map(|_| initial_cap),
        plan,
        already_bytes,
        controller: controller.clone(),
    });

    let ctx = Arc::new(Ctx {
        cfg: cfg.clone(),
        plan,
        sh: sh.clone(),
        source,
    });
    let mut workers = tokio::task::JoinSet::new();
    let mut spawned = 0usize;
    let max_spawnable = pending.min(hard_cap);
    if pending > 0 {
        for id in 0..spawn_n.min(max_spawnable) {
            workers.spawn(worker(
                id,
                ctx.clone(),
                state.clone(),
                target_rx.clone(),
                cap_rx.clone(),
                tx.clone(),
            ));
            spawned += 1;
        }
    }
    // Dynamically spawn additional workers on demand if `cap_rx` grows mid-download (V6-HIGH-01 fixed).
    let mut cap_watcher = cap_rx.clone();
    while !workers.is_empty() {
        tokio::select! {
            Some(res) = workers.join_next() => {
                if let Err(je) = res {
                    abort(&sh, &state, EngineError::Source(format!("worker task panicked: {je}")));
                }
            }
            changed = async {
                match cap_watcher.as_mut() {
                    Some(c) => c.changed().await.is_ok(),
                    None => std::future::pending::<bool>().await,
                }
            } => {
                if !changed {
                    cap_watcher = None;
                    continue;
                }
                if let Some(ref c) = cap_watcher {
                    let desired = (*c.borrow())
                        .min(cfg.per_job_worker_cap.unwrap_or(usize::MAX))
                        .min(max_spawnable);
                    if desired > spawned && !*sh.drained.borrow() && *state.borrow() == RunState::Running {
                        for id in spawned..desired {
                            workers.spawn(worker(id, ctx.clone(), state.clone(), target_rx.clone(), cap_rx.clone(), tx.clone()));
                        }
                        spawned = desired;
                    }
                }
            }
        }
    }
    drop(tx);
    let wr = writer
        .await
        .map_err(|e| EngineError::Source(format!("writer thread failed: {e}")))?;
    ticker.abort();

    let final_state = *state.borrow();
    ptx.send_modify(|p| p.state = Some(final_state));
    let elapsed = started.elapsed().as_secs_f64().max(1e-6);
    let m = &sh.metrics;
    let fetched = Metrics::get(&m.fetched_bytes);
    let final_progress = ptx.borrow().clone();
    let (final_workers, recommended) = {
        let c = controller.lock().unwrap();
        (
            if cfg.adaptive {
                c.current()
            } else {
                cfg.start_workers
            },
            if cfg.adaptive {
                c.recommended()
            } else {
                cfg.start_workers
            },
        )
    };
    let report = |path: PathBuf| Report {
        path,
        total_bytes: plan.size(),
        bytes_this_run: fetched,
        resumed_chunks: resumed,
        corrupted_chunks: corrupted,
        requests: Metrics::get(&m.requests),
        retries: Metrics::get(&m.retries),
        failures: Metrics::get(&m.failures),
        timeouts: Metrics::get(&m.timeouts),
        floods: Metrics::get(&m.floods),
        migrations: sh.dc.migrations(),
        elapsed_secs: elapsed,
        avg_bps: fetched as f64 / elapsed,
        peak_bps: final_progress.peak_bps,
        avg_latency_ms: m.avg_latency_ms(),
        disk_write_mbps: m.disk_write_mbps(),
        final_workers,
        recommended_workers: recommended,
        per_worker_bytes: sh.worker_bytes.iter().map(|b| b.load(Relaxed)).collect(),
        dc_stats: sh.dc.snapshot(),
    };

    // Writer failures (disk full, permissions) take precedence: the manifest holds only synced chunks.
    let WriterResult {
        mut pf,
        mut manifest,
        result,
    } = wr;
    if let Err(e) = result {
        drop(pf);
        return Err(EngineError::from_io(e));
    }
    if final_state == RunState::Cancelled {
        drop(pf);
        let _ = std::fs::remove_file(&part);
        remove_manifest_files(&spec.dest);
        return Ok(Outcome::Cancelled);
    }
    if let Some(e) = sh.abort_err.lock().unwrap().take() {
        drop(pf);
        return Err(e);
    }
    let (complete, failed) = {
        let t = sh.table.lock().unwrap();
        (t.complete(), t.count(ChunkStatus::Failed))
    };
    if !complete {
        drop(pf);
        return if final_state == RunState::Paused {
            Ok(Outcome::Paused(report(spec.dest.clone())))
        } else {
            Err(EngineError::Incomplete { failed })
        };
    }

    // Finalize: re-verify every chunk against its CRC, then atomically rename.
    let (verify, dest, part2, mpath2, plan2) = (
        cfg.verify_on_finalize,
        spec.dest.clone(),
        part.clone(),
        mpath.clone(),
        plan,
    );
    let fin = tokio::task::spawn_blocking(move || -> Result<(), EngineError> {
        if verify {
            let mut table = ChunkTable::new(plan2.count());
            let bad = verify_done(&mut *pf, &plan2, &mut manifest, &mut table).map_err(EngineError::from_io)?;
            if bad > 0 {
                manifest.save_atomic(&mpath2).map_err(EngineError::from_io)?;
                return Err(EngineError::Integrity(format!(
                    "{bad} chunk(s) on disk did not match their checksum; they will be downloaded again on resume"
                )));
            }
        }
        if manifest.done.len() as u32 != plan2.count() {
            return Err(EngineError::Integrity("manifest does not cover every chunk".into()));
        }
        pf.sync().map_err(EngineError::from_io)?;
        drop(pf); // close before rename (required on Windows)
        if std::fs::metadata(&part2).map_err(EngineError::from_io)?.len() != plan2.size() {
            return Err(EngineError::Integrity("part file has the wrong length".into()));
        }
        if dest.exists() {
            return Err(EngineError::DestinationExists(dest));
        }
        std::fs::rename(&part2, &dest).map_err(EngineError::from_io)?;
        remove_manifest_files(&dest);
        Ok(())
    })
    .await
    .map_err(|e| EngineError::Source(format!("finalize task failed: {e}")))?;
    fin?;
    ptx.send_modify(|p| p.done_bytes = p.total_bytes);
    Ok(Outcome::Completed(report(spec.dest.clone())))
}
