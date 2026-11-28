//! Multi-download queue with **atomic Dynamic Worker Rebalancing**:
//! - Fixes V5-HIGH-01: Active jobs register a live `watch::Sender<usize>` worker cap inside `WorkerBudgetGate`.
//!   When a 2nd or 3rd download arrives sequentially (e.g. one click at a time in the UI), `rebalance()`
//!   immediately re-splits `global_workers` across ALL active jobs (12 -> 6/6 -> 4/4/4) and scales back up
//!   (4/4/4 -> 6/6 -> 12) as jobs complete!
//! - Fixes V5-HIGH-02: All grant computation and active-job registration occur atomically inside ONE mutex
//!   critical section — zero out-of-lock waiter counter races, zero wasted workers (`sum(caps) == global_workers`).
//! - Fixes V4-HIGH-01: Uses `tokio::pin!(notified); notified.as_mut().enable();` before checking state.
//! - Fixes V5-MED-01: Includes direct unit tests verifying solo, batch, sequential, cancel-waiter, and reconfigure invariants.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::{watch, Notify};

use crate::engine::{Engine, EngineConfig, JobSpec, Outcome, Progress, RunState};
use crate::manifest::{part_path, remove_manifest_files};
use crate::source::ChunkSource;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Paused,
    Completed {
        path: String,
        avg_bps: f64,
        peak_bps: f64,
    },
    Failed {
        code: String,
        message: String,
    },
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct QueueConfig {
    /// Requested maximum files downloading at the same time (capped by `global_workers`).
    pub max_concurrent: usize,
    /// Strict total worker budget shared dynamically across ALL simultaneously running files.
    pub global_workers: usize,
}

struct BudgetState {
    next_ticket: u64,
    /// Deterministic ordered map of active job ticket -> live worker cap sender.
    active_caps: BTreeMap<u64, watch::Sender<usize>>,
    max_concurrent: usize,
    global_workers: usize,
    per_job_worker_cap: Option<usize>,
}

impl BudgetState {
    /// Atomically distributes `global_workers` across all active jobs so:
    /// - Every active job gets at least 1 worker (when `global_workers >= n`)
    /// - Each job's grant never exceeds `per_job_worker_cap` when configured
    /// - `sum(caps) == global_workers` whenever `active_caps.len() >= 1` and uncapped
    /// - First `rem` jobs get `base + 1`, rest get `base` (zero wasted workers)
    ///
    /// Strictly enforces `sum(caps) <= self.global_workers` at all times:
    /// - When `global_workers >= n`: distributes evenly (`base + (idx < rem)`), clamped to `per_job_worker_cap`.
    /// - When `global_workers < n`: oldest `global_workers` active jobs keep 1 worker each while
    ///   excess jobs receive cap `0` (cleanly parked between chunks, zero in-flight cancellation,
    ///   and automatically woken back up as soon as a job finishes or budget rises).
    fn rebalance(&self) {
        let n = self.active_caps.len();
        if n == 0 {
            return;
        }
        let global = self.global_workers.max(1);
        let per_job_cap = self.per_job_worker_cap.unwrap_or(usize::MAX).max(1);
        if global < n {
            for (idx, tx) in self.active_caps.values().enumerate() {
                tx.send_replace(usize::from(idx < global));
            }
            return;
        }
        let base = global / n;
        let rem = global % n;
        for (idx, tx) in self.active_caps.values().enumerate() {
            let share = base + usize::from(idx < rem);
            tx.send_replace(share.min(per_job_cap).max(1));
        }
    }

    fn effective_max_concurrent(&self) -> usize {
        self.max_concurrent.clamp(1, self.global_workers.max(1))
    }
}

struct WorkerBudgetGate {
    state: Mutex<BudgetState>,
    notify: Notify,
}

struct BudgetPermit {
    gate: Arc<WorkerBudgetGate>,
    ticket: u64,
    cap_rx: watch::Receiver<usize>,
    ceiling_workers: usize,
}

impl Drop for BudgetPermit {
    fn drop(&mut self) {
        let mut st = self.gate.state.lock().unwrap();
        st.active_caps.remove(&self.ticket);
        // Immediately scale up remaining active jobs to reclaim freed workers!
        st.rebalance();
        drop(st);
        self.gate.notify.notify_waiters();
    }
}

impl WorkerBudgetGate {
    fn new(
        max_concurrent: usize,
        global_workers: usize,
        per_job_worker_cap: Option<usize>,
    ) -> Arc<Self> {
        let global = global_workers.clamp(1, 64);
        let conc = max_concurrent.clamp(1, global);
        Arc::new(Self {
            state: Mutex::new(BudgetState {
                next_ticket: 1,
                active_caps: BTreeMap::new(),
                max_concurrent: conc,
                global_workers: global,
                per_job_worker_cap: per_job_worker_cap.map(|c| c.clamp(1, 64)),
            }),
            notify: Notify::new(),
        })
    }

    /// Updates limits AND immediately rebalances all already-running jobs in place!
    fn reconfigure(&self, max_concurrent: usize, global_workers: usize) {
        let global = global_workers.clamp(1, 64);
        let conc = max_concurrent.clamp(1, global);
        let mut st = self.state.lock().unwrap();
        st.max_concurrent = conc;
        st.global_workers = global;
        st.rebalance();
        drop(st);
        self.notify.notify_waiters();
    }

    /// Updates per-job worker ceiling AND immediately rebalances all already-running jobs in place!
    fn set_per_job_worker_cap(&self, cap: Option<usize>) {
        let mut st = self.state.lock().unwrap();
        st.per_job_worker_cap = cap.map(|c| c.clamp(1, 64));
        st.rebalance();
    }

    /// Atomically admits a job when `active_caps.len() < effective_max_concurrent()`,
    /// registers its live cap channel, and rebalances all active jobs inside the same lock.
    async fn acquire(self: &Arc<Self>) -> BudgetPermit {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut st = self.state.lock().unwrap();
                if st.active_caps.len() < st.effective_max_concurrent() {
                    let ticket = st.next_ticket;
                    st.next_ticket += 1;
                    let (tx, rx) = watch::channel(1usize);
                    st.active_caps.insert(ticket, tx);
                    st.rebalance();
                    let ceiling = st.global_workers;
                    return BudgetPermit {
                        gate: self.clone(),
                        ticket,
                        cap_rx: rx,
                        ceiling_workers: ceiling,
                    };
                }
            }
            notified.await;
        }
    }

    fn global_workers_budget(&self) -> usize {
        self.state.lock().unwrap().global_workers
    }

    fn max_concurrent_limit(&self) -> usize {
        self.state.lock().unwrap().max_concurrent
    }

    #[cfg(test)]
    fn active_grants(&self) -> Vec<usize> {
        let st = self.state.lock().unwrap();
        st.active_caps.values().map(|tx| *tx.borrow()).collect()
    }
}

struct Job {
    spec: JobSpec,
    chunk_size: u64,
    source: Arc<dyn ChunkSource>,
    transition_lock: Mutex<()>,
    state: Mutex<Arc<watch::Sender<RunState>>>,
    status: watch::Sender<JobStatus>,
    progress: Mutex<Option<watch::Receiver<Progress>>>,
    cap_rx: Mutex<Option<watch::Receiver<usize>>>,
}

pub struct DownloadQueue {
    base_engine: Mutex<Engine>,
    gate: Arc<WorkerBudgetGate>,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    running: Arc<AtomicUsize>,
    peak_running: Arc<AtomicUsize>,
}

impl DownloadQueue {
    pub fn new(engine: Engine, q: QueueConfig) -> Self {
        let per_job_cap = engine.config().per_job_worker_cap;
        Self {
            base_engine: Mutex::new(engine),
            gate: WorkerBudgetGate::new(q.max_concurrent, q.global_workers, per_job_cap),
            jobs: Mutex::new(HashMap::new()),
            running: Arc::new(AtomicUsize::new(0)),
            peak_running: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn reconfigure(&self, q: QueueConfig) {
        self.gate.reconfigure(q.max_concurrent, q.global_workers);
    }

    /// Updates the template `EngineConfig` used for NEW downloads without mutating
    /// the chunk size of already-created or paused tasks (preserving resume safety),
    /// and immediately rebalances live per-job worker caps across running downloads.
    pub fn update_engine_config(&self, cfg: EngineConfig) {
        let per_job_cap = cfg.per_job_worker_cap;
        {
            let mut guard = self.base_engine.lock().unwrap();
            *guard = guard.with_config(cfg);
        }
        self.gate.set_per_job_worker_cap(per_job_cap);
    }

    pub fn global_workers_budget(&self) -> usize {
        self.gate.global_workers_budget()
    }

    pub fn max_concurrent_limit(&self) -> usize {
        self.gate.max_concurrent_limit()
    }

    pub fn add(&self, spec: JobSpec, source: Arc<dyn ChunkSource>) -> String {
        self.add_with_chunk_size(spec, source, None)
    }

    pub fn add_with_chunk_size(
        &self,
        spec: JobSpec,
        source: Arc<dyn ChunkSource>,
        chunk_size: Option<u64>,
    ) -> String {
        let id = spec.id.clone();
        let resolved_chunk =
            chunk_size.unwrap_or_else(|| self.base_engine.lock().unwrap().config().chunk_size);
        let job = Arc::new(Job {
            spec,
            chunk_size: resolved_chunk,
            source,
            transition_lock: Mutex::new(()),
            state: Mutex::new(Arc::new(watch::channel(RunState::Running).0)),
            status: watch::channel(JobStatus::Queued).0,
            progress: Mutex::new(None),
            cap_rx: Mutex::new(None),
        });
        self.jobs.lock().unwrap().insert(id.clone(), job.clone());
        self.spawn_job(job);
        id
    }

    pub fn add_paused(&self, spec: JobSpec, source: Arc<dyn ChunkSource>) -> String {
        self.add_paused_with_chunk_size(spec, source, None)
    }

    pub fn add_paused_with_chunk_size(
        &self,
        spec: JobSpec,
        source: Arc<dyn ChunkSource>,
        chunk_size: Option<u64>,
    ) -> String {
        let id = spec.id.clone();
        let resolved_chunk =
            chunk_size.unwrap_or_else(|| self.base_engine.lock().unwrap().config().chunk_size);
        let job = Arc::new(Job {
            spec,
            chunk_size: resolved_chunk,
            source,
            transition_lock: Mutex::new(()),
            state: Mutex::new(Arc::new(watch::channel(RunState::Paused).0)),
            status: watch::channel(JobStatus::Paused).0,
            progress: Mutex::new(None),
            cap_rx: Mutex::new(None),
        });
        self.jobs.lock().unwrap().insert(id.clone(), job);
        id
    }

    fn spawn_job(&self, job: Arc<Job>) {
        let state = Arc::new(watch::channel(RunState::Running).0);
        *job.state.lock().unwrap() = state.clone();
        job.status.send_replace(JobStatus::Queued);
        let base_engine = self.base_engine.lock().unwrap().clone();
        let gate = self.gate.clone();
        let (running, peak) = (self.running.clone(), self.peak_running.clone());
        tokio::spawn(async move {
            let mut srx = state.subscribe();
            let permit = tokio::select! {
                p = gate.acquire() => Some(p),
                _ = async { let _ = srx.wait_for(|s| *s != RunState::Running).await; } => None,
            };
            let Some(permit) = permit else {
                let st = if *state.borrow() == RunState::Cancelled {
                    JobStatus::Cancelled
                } else {
                    JobStatus::Paused
                };
                job.status.send_replace(st);
                return;
            };
            // Preserve the job's original chunk_size across pause/resume even if global settings changed.
            let mut cfg = base_engine.config().clone();
            cfg.chunk_size = job.chunk_size;
            let ceiling = permit.ceiling_workers.clamp(1, 64);
            let effective_ceiling = cfg
                .per_job_worker_cap
                .map_or(ceiling, |c| c.min(ceiling))
                .max(1);
            cfg.max_workers = effective_ceiling;
            let initial_grant = (*permit.cap_rx.borrow()).clamp(1, effective_ceiling);
            cfg.start_workers = cfg.start_workers.min(initial_grant).max(1);
            cfg.min_workers = cfg.min_workers.min(cfg.start_workers).max(1);
            // Live `permit.cap_rx` from `WorkerBudgetGate` enforces `per_job_worker_cap` dynamically
            // so mid-download `update_engine_config` changes can both scale up and scale down running jobs.
            cfg.per_job_worker_cap = None;
            let job_engine = base_engine.with_config(cfg);

            *job.cap_rx.lock().unwrap() = Some(permit.cap_rx.clone());
            job.status.send_replace(JobStatus::Running);
            let n = running.fetch_add(1, SeqCst) + 1;
            peak.fetch_max(n, SeqCst);
            let dl = job_engine.start_with_state_and_cap(
                job.spec.clone(),
                job.source.clone(),
                state,
                Some(permit.cap_rx.clone()),
            );
            *job.progress.lock().unwrap() = Some(dl.subscribe());
            let res = dl.wait().await;
            running.fetch_sub(1, SeqCst);
            *job.cap_rx.lock().unwrap() = None;
            drop(permit);
            job.status.send_replace(match res {
                Ok(Outcome::Completed(r)) => JobStatus::Completed {
                    path: r.path.display().to_string(),
                    avg_bps: r.avg_bps,
                    peak_bps: r.peak_bps,
                },
                Ok(Outcome::Paused(_)) => JobStatus::Paused,
                Ok(Outcome::Cancelled) => JobStatus::Cancelled,
                Err(e) => JobStatus::Failed {
                    code: e.code().into(),
                    message: e.user_message(),
                },
            });
        });
    }

    fn job(&self, id: &str) -> Option<Arc<Job>> {
        self.jobs.lock().unwrap().get(id).cloned()
    }

    pub fn subscribe_status(&self, id: &str) -> Option<watch::Receiver<JobStatus>> {
        self.job(id).map(|j| j.status.subscribe())
    }

    pub fn pause(&self, id: &str) {
        if let Some(j) = self.job(id) {
            let _g = j.transition_lock.lock().unwrap();
            j.state.lock().unwrap().send_if_modified(|s| {
                let ok = *s == RunState::Running;
                if ok {
                    *s = RunState::Paused;
                }
                ok
            });
        }
    }

    pub fn cancel(&self, id: &str) {
        if let Some(j) = self.job(id) {
            let _g = j.transition_lock.lock().unwrap();
            let cur = j.status.borrow().clone();
            match cur {
                JobStatus::Queued | JobStatus::Running => {
                    j.state.lock().unwrap().send_if_modified(|s| {
                        let ok = matches!(*s, RunState::Running | RunState::Paused);
                        if ok {
                            *s = RunState::Cancelled;
                        }
                        ok
                    });
                }
                JobStatus::Paused | JobStatus::Failed { .. } => {
                    let _ = std::fs::remove_file(part_path(&j.spec.dest));
                    remove_manifest_files(&j.spec.dest);
                    j.status.send_replace(JobStatus::Cancelled);
                }
                JobStatus::Completed { .. } | JobStatus::Cancelled => {}
            }
        }
    }

    pub fn resume(&self, id: &str) -> bool {
        let Some(j) = self.job(id) else { return false };
        let _g = j.transition_lock.lock().unwrap();
        let can = matches!(
            *j.status.borrow(),
            JobStatus::Paused | JobStatus::Failed { .. }
        );
        if can {
            self.spawn_job(j.clone());
        }
        can
    }

    pub fn remove(&self, id: &str) -> bool {
        self.cancel(id);
        self.jobs.lock().unwrap().remove(id).is_some()
    }

    pub fn status(&self, id: &str) -> Option<JobStatus> {
        self.job(id).map(|j| j.status.borrow().clone())
    }

    pub fn progress(&self, id: &str) -> Option<Progress> {
        self.job(id)?
            .progress
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.borrow().clone())
    }

    pub fn job_chunk_size(&self, id: &str) -> Option<u64> {
        self.job(id).map(|j| j.chunk_size)
    }

    pub fn worker_grant(&self, id: &str) -> Option<usize> {
        self.job(id)?
            .cap_rx
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| *r.borrow())
    }

    #[cfg(test)]
    fn subscribe_progress(&self, id: &str) -> Option<watch::Receiver<Progress>> {
        self.job(id)?.progress.lock().unwrap().as_ref().cloned()
    }

    pub fn list_ids(&self) -> Vec<String> {
        self.jobs.lock().unwrap().keys().cloned().collect()
    }

    pub async fn wait(&self, id: &str) -> Option<JobStatus> {
        let mut rx = self.subscribe_status(id)?;
        let st = rx
            .wait_for(|s| !matches!(s, JobStatus::Queued | JobStatus::Running))
            .await
            .ok()?
            .clone();
        Some(st)
    }

    pub fn peak_running(&self) -> usize {
        self.peak_running.load(SeqCst)
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use crate::engine::EngineConfig;
    use std::time::Duration;

    #[tokio::test]
    async fn solo_and_sequential_rebalance_12_to_6_6_to_4_4_4_and_back_up() {
        let gate = WorkerBudgetGate::new(3, 12, None);

        // 1st job added alone -> gets all 12 workers
        let p1 = gate.acquire().await;
        assert_eq!(*p1.cap_rx.borrow(), 12);
        assert_eq!(gate.active_grants(), vec![12]);

        // 2nd job added sequentially while 1st is running -> rebalances immediately to 6 / 6
        let p2 = gate.acquire().await;
        assert_eq!(*p1.cap_rx.borrow(), 6);
        assert_eq!(*p2.cap_rx.borrow(), 6);
        assert_eq!(gate.active_grants().iter().sum::<usize>(), 12);

        // 3rd job added sequentially -> rebalances immediately to 4 / 4 / 4
        let p3 = gate.acquire().await;
        assert_eq!(*p1.cap_rx.borrow(), 4);
        assert_eq!(*p2.cap_rx.borrow(), 4);
        assert_eq!(*p3.cap_rx.borrow(), 4);
        assert_eq!(gate.active_grants().iter().sum::<usize>(), 12);

        // 1st job finishes -> remaining two scale UP to 6 / 6
        drop(p1);
        assert_eq!(*p2.cap_rx.borrow(), 6);
        assert_eq!(*p3.cap_rx.borrow(), 6);

        // 2nd job finishes -> last job scales UP to 12
        drop(p2);
        assert_eq!(*p3.cap_rx.borrow(), 12);
        drop(p3);
        assert!(gate.active_grants().is_empty());
    }

    #[tokio::test]
    async fn batch_admission_never_under_allocates() {
        let gate = WorkerBudgetGate::new(3, 12, None);
        let (p1, p2) = tokio::join!(gate.acquire(), gate.acquire());
        assert_eq!(gate.active_grants(), vec![6, 6]);
        assert_eq!(*p1.cap_rx.borrow() + *p2.cap_rx.borrow(), 12);
        drop((p1, p2));
    }

    #[tokio::test]
    async fn cancelling_waiting_job_does_not_strand_remaining_waiters() {
        let gate = WorkerBudgetGate::new(2, 12, None);
        let p1 = gate.acquire().await;
        let p2 = gate.acquire().await;
        assert_eq!(gate.active_grants(), vec![6, 6]);

        // 3rd waiter is cancelled while waiting; 4th waiter must still be admitted when p1 drops.
        let g3 = gate.clone();
        let h3 = tokio::spawn(async move { g3.acquire().await });
        let g4 = gate.clone();
        let h4 = tokio::spawn(async move { g4.acquire().await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        h3.abort();
        drop(p1);
        let p4 = tokio::time::timeout(Duration::from_secs(1), h4)
            .await
            .expect("4th waiter should not be stranded")
            .unwrap();
        assert_eq!(gate.active_grants(), vec![6, 6]);
        drop((p2, p4));
    }

    #[tokio::test]
    async fn live_reconfigure_immediately_shrinks_active_caps() {
        let gate = WorkerBudgetGate::new(3, 12, None);
        let p1 = gate.acquire().await;
        let p2 = gate.acquire().await;
        assert_eq!(gate.active_grants(), vec![6, 6]);

        gate.reconfigure(2, 6);
        assert_eq!(*p1.cap_rx.borrow(), 3);
        assert_eq!(*p2.cap_rx.borrow(), 3);
        assert_eq!(gate.active_grants().iter().sum::<usize>(), 6);
        drop((p1, p2));
    }

    #[tokio::test]
    async fn lowering_budget_below_active_jobs_strictly_enforces_sum_and_drains_cleanly() {
        let gate = WorkerBudgetGate::new(3, 12, None);
        let p1 = gate.acquire().await;
        let p2 = gate.acquire().await;
        let p3 = gate.acquire().await;
        assert_eq!(gate.active_grants(), vec![4, 4, 4]);

        // Lower global_workers to 1 while 3 jobs are active -> strict policy: [1, 0, 0], sum == 1
        gate.reconfigure(3, 1);
        assert_eq!(gate.active_grants(), vec![1, 0, 0]);
        assert_eq!(gate.active_grants().iter().sum::<usize>(), 1);

        // When oldest job finishes, 2nd job immediately wakes with cap 1 -> [1, 0]
        drop(p1);
        assert_eq!(gate.active_grants(), vec![1, 0]);
        assert_eq!(gate.active_grants().iter().sum::<usize>(), 1);

        // When 2nd job finishes, 3rd job wakes with cap 1 -> [1]
        drop(p2);
        assert_eq!(gate.active_grants(), vec![1]);
        drop(p3);
    }

    struct BarrierConcurrencySource {
        in_flight: Arc<AtomicUsize>,
        phase_peak: Arc<AtomicUsize>,
        total_started: Arc<AtomicUsize>,
        total_completed: Arc<AtomicUsize>,
        entered: Arc<Notify>,
        gate: watch::Receiver<bool>,
        per_chunk_delay: Duration,
    }

    impl BarrierConcurrencySource {
        fn new(per_chunk_delay: Duration) -> (Arc<Self>, watch::Sender<bool>) {
            let (tx, rx) = watch::channel(true);
            let src = Arc::new(Self {
                in_flight: Arc::new(AtomicUsize::new(0)),
                phase_peak: Arc::new(AtomicUsize::new(0)),
                total_started: Arc::new(AtomicUsize::new(0)),
                total_completed: Arc::new(AtomicUsize::new(0)),
                entered: Arc::new(Notify::new()),
                gate: rx,
                per_chunk_delay,
            });
            (src, tx)
        }

        async fn wait_for_in_flight(&self, target: usize, timeout: Duration) {
            let deadline = tokio::time::Instant::now() + timeout;
            loop {
                let notified = self.entered.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.in_flight.load(SeqCst) >= target {
                    return;
                }
                let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                assert!(
                    !rem.is_zero(),
                    "Timed out waiting for {target} in-flight fetches (saw {}, peak={}, started={}, completed={})",
                    self.in_flight.load(SeqCst),
                    self.phase_peak.load(SeqCst),
                    self.total_started.load(SeqCst),
                    self.total_completed.load(SeqCst),
                );
                let _ = tokio::time::timeout(rem, notified).await;
            }
        }
    }

    #[async_trait::async_trait]
    impl ChunkSource for BarrierConcurrencySource {
        async fn fetch(
            &self,
            req: &crate::source::ChunkRequest,
        ) -> Result<Vec<u8>, crate::source::FetchError> {
            self.total_started.fetch_add(1, SeqCst);
            let cur = self.in_flight.fetch_add(1, SeqCst) + 1;
            self.phase_peak.fetch_max(cur, SeqCst);
            self.entered.notify_waiters();

            let mut gate_rx = self.gate.clone();
            let _ = gate_rx.wait_for(|open| *open).await;
            if !self.per_chunk_delay.is_zero() {
                tokio::time::sleep(self.per_chunk_delay).await;
            }

            self.in_flight.fetch_sub(1, SeqCst);
            self.total_completed.fetch_add(1, SeqCst);
            self.entered.notify_waiters();
            Ok(vec![(req.index & 0xff) as u8; req.limit as usize])
        }
    }

    /// Proves deterministically via barrier synchronization that a single running job
    /// grows from EXACTLY 4 concurrent fetches to EXACTLY 12 concurrent fetches (V7-TEST-02 fixed).
    #[tokio::test]
    async fn live_engine_grows_deterministically_from_4_to_exact_12_fetches() {
        let dir = tempfile::tempdir().unwrap();
        let (src, gate_tx) = BarrierConcurrencySource::new(Duration::ZERO);
        gate_tx.send_replace(false); // hold fetches at barrier

        let mut cfg = EngineConfig::fixed_workers(4);
        cfg.progress_interval = Duration::from_millis(15);
        let q = DownloadQueue::new(
            Engine::new(cfg),
            QueueConfig {
                max_concurrent: 3,
                global_workers: 4,
            },
        );
        let id = q.add(
            JobSpec {
                id: "grow-exact-12".into(),
                source_id: "sim:grow-exact-12".into(),
                dest: dir.path().join("grow12.bin"),
                size: 32 * 512 * 1024,
            },
            src.clone(),
        );

        // Phase 1: exactly 4 fetches reach the barrier
        src.wait_for_in_flight(4, Duration::from_secs(2)).await;
        assert_eq!(src.phase_peak.load(SeqCst), 4);

        // Phase 2: raise global_workers 4 -> 12 while held; 8 new workers must spawn & reach 12 in-flight
        q.reconfigure(QueueConfig {
            max_concurrent: 3,
            global_workers: 12,
        });
        src.wait_for_in_flight(12, Duration::from_secs(2)).await;
        assert_eq!(src.phase_peak.load(SeqCst), 12);

        // Release barrier and confirm clean completion
        gate_tx.send_replace(true);
        let st = q.wait(&id).await.unwrap();
        assert!(matches!(st, JobStatus::Completed { .. }));
    }

    /// Waits deterministically until `in_flight <= max_allowed` (timeout is deadlock guard only).
    async fn wait_for_in_flight_at_most(
        src: &BarrierConcurrencySource,
        max_allowed: usize,
        timeout: Duration,
    ) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = src.entered.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if src.in_flight.load(SeqCst) <= max_allowed {
                return;
            }
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !rem.is_zero(),
                "Timed out waiting for in_flight <= {max_allowed} (saw {})",
                src.in_flight.load(SeqCst)
            );
            let _ = tokio::time::timeout(rem, notified).await;
        }
    }

    /// Waits deterministically via `watch::Receiver<Progress>` until `pred` holds
    /// (timeout is deadlock guard only; fails fast if the job terminates early).
    async fn wait_for_progress(
        q: &DownloadQueue,
        id: &str,
        pred: impl Fn(&Progress) -> bool,
        timeout: Duration,
    ) -> Progress {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut status_rx = q.subscribe_status(id).expect("job must exist in queue");
        let mut progress_rx = loop {
            if let Some(rx) = q.subscribe_progress(id) {
                break rx;
            }
            let st = status_rx.borrow().clone();
            assert!(
                matches!(st, JobStatus::Queued | JobStatus::Running),
                "Job {id} terminated before attaching progress receiver: {st:?}"
            );
            assert!(
                tokio::time::Instant::now() < deadline,
                "Timed out waiting for job {id} progress channel (status={st:?})"
            );
            tokio::task::yield_now().await;
        };
        loop {
            let p = progress_rx.borrow_and_update().clone();
            if pred(&p) {
                return p;
            }
            let st = status_rx.borrow().clone();
            assert!(
                matches!(st, JobStatus::Queued | JobStatus::Running),
                "Job {id} ended ({st:?}) before progress predicate matched (target={}, active={}, chunks={}/{})",
                p.workers_target,
                p.workers_active,
                p.chunks_done,
                p.chunks_total
            );
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !rem.is_zero(),
                "Timed out waiting for job progress predicate on {id} (status={st:?}, target={}, active={}, chunks={}/{})",
                p.workers_target,
                p.workers_active,
                p.chunks_done,
                p.chunks_total
            );
            let _ = tokio::time::timeout(rem, async {
                tokio::select! {
                    _ = progress_rx.changed() => {}
                    _ = status_rx.changed() => {}
                }
            })
            .await;
        }
    }

    /// Deterministic V9-TEST-01 shrink test (zero arbitrary 40ms/50ms sleeps):
    /// Synchronizes on exact `in_flight == 12`, observes `workers_target <= 4` propagation,
    /// waits until in-flight requests actually drain to `<= 4`, resets `phase_peak`, and proves
    /// post-drain peak stays `<= 4`.
    #[tokio::test]
    async fn live_engine_shrinks_deterministically_from_12_to_post_drain_peak_4() {
        let dir = tempfile::tempdir().unwrap();
        let (src, gate_tx) = BarrierConcurrencySource::new(Duration::ZERO);
        gate_tx.send_replace(false);

        let mut cfg = EngineConfig::fixed_workers(12);
        cfg.progress_interval = Duration::from_millis(10);
        let q = DownloadQueue::new(
            Engine::new(cfg),
            QueueConfig {
                max_concurrent: 3,
                global_workers: 12,
            },
        );
        let id = q.add(
            JobSpec {
                id: "shrink-exact-4".into(),
                source_id: "sim:shrink-exact-4".into(),
                dest: dir.path().join("shrink4.bin"),
                size: 48 * 512 * 1024,
            },
            src.clone(),
        );

        // Phase 1: deterministically observe 12 concurrent fetches held at barrier
        src.wait_for_in_flight(12, Duration::from_secs(3)).await;
        assert_eq!(src.phase_peak.load(SeqCst), 12);

        // Phase 2: shrink 12 -> 4, deterministically wait for engine progress to reflect workers_target <= 4
        q.reconfigure(QueueConfig {
            max_concurrent: 3,
            global_workers: 4,
        });
        wait_for_progress(&q, &id, |p| p.workers_target <= 4, Duration::from_secs(3)).await;

        // Release barrier and wait deterministically until in-flight requests drain to <= 4
        gate_tx.send_replace(true);
        wait_for_in_flight_at_most(&src, 4, Duration::from_secs(3)).await;

        // Reset peak AFTER drain completes and confirm post-drain concurrency never exceeds 4
        src.phase_peak.store(0, SeqCst);
        let st = q.wait(&id).await.unwrap();
        assert!(matches!(st, JobStatus::Completed { .. }));
        assert!(
            src.phase_peak.load(SeqCst) <= 4,
            "Post-shrink peak concurrency exceeded 4: got {}",
            src.phase_peak.load(SeqCst)
        );
    }

    /// Deterministic V9-TEST-02 adaptive-mode integration test (zero arbitrary sleeps):
    /// Lets the adaptive controller probe to initial cap=4 on real chunk throughput, raises
    /// global_workers 4 -> 12, then closes the barrier immediately upon observing target > 4 so
    /// active workers deterministically accumulate to >= 5 simultaneous in-flight fetches before
    /// releasing the barrier to verify clean completion within 12.
    #[tokio::test]
    async fn live_adaptive_mode_grows_above_4_and_completes_within_12() {
        let dir = tempfile::tempdir().unwrap();
        let (src, gate_tx) = BarrierConcurrencySource::new(Duration::from_millis(10));

        // 512 x 32 KiB chunks (16 MiB total) with 120ms epochs (~7–12 chunk round-trips/epoch on
        // Linux and Windows) ensure clean adaptive throughput measurement without draining the
        // queue before the barrier phase.
        let chunk_size = 32 * 1024;
        let cfg = EngineConfig {
            chunk_size,
            adaptive: true,
            start_workers: 2,
            max_workers: 4,
            manifest_interval: Duration::from_millis(250),
            progress_interval: Duration::from_millis(20),
            adapt_interval: Duration::from_millis(120),
            ..EngineConfig::default()
        };

        let q = DownloadQueue::new(
            Engine::new(cfg),
            QueueConfig {
                max_concurrent: 3,
                global_workers: 4,
            },
        );
        let id = q.add(
            JobSpec {
                id: "adaptive-grow".into(),
                source_id: "sim:adaptive-grow".into(),
                dest: dir.path().join("adaptive_grow.bin"),
                size: 512 * chunk_size,
            },
            src.clone(),
        );

        // Phase 1: deterministically wait via watch channel until adaptive controller probes to cap=4
        let p_cap4 =
            wait_for_progress(&q, &id, |p| p.workers_target >= 4, Duration::from_secs(5)).await;
        let grants_before = q.gate.active_grants();
        assert_eq!(grants_before, vec![4]);
        assert!(
            src.phase_peak.load(SeqCst) <= 4,
            "Phase 1 peak exceeded cap=4: peak={}, started={}",
            src.phase_peak.load(SeqCst),
            src.total_started.load(SeqCst)
        );

        // Phase 2: raise global_workers 4 -> 12 and wait deterministically for adaptive target > 4
        q.reconfigure(QueueConfig {
            max_concurrent: 3,
            global_workers: 12,
        });
        let grants_after = q.gate.active_grants();
        assert_eq!(grants_after, vec![12]);
        let p_grown =
            wait_for_progress(&q, &id, |p| p.workers_target > 4, Duration::from_secs(5)).await;

        // Hold fetches at the barrier so the remaining queue cannot drain out from under
        // `wait_for_in_flight(5)` on coarse-timer platforms (e.g. Windows 15.625ms tick).
        gate_tx.send_replace(false);
        src.wait_for_in_flight(5, Duration::from_secs(5)).await;
        let in_flight_at_barrier = src.in_flight.load(SeqCst);
        let started_at_barrier = src.total_started.load(SeqCst);
        gate_tx.send_replace(true);

        let st = q.wait(&id).await.unwrap();
        let final_peak = src.phase_peak.load(SeqCst);
        eprintln!(
            "live_adaptive_mode: cap4_target={}, grown_target={}, barrier_in_flight={}, started_at_barrier={}, completed={}, peak={}, status={:?}",
            p_cap4.workers_target,
            p_grown.workers_target,
            in_flight_at_barrier,
            started_at_barrier,
            src.total_completed.load(SeqCst),
            final_peak,
            st
        );
        assert!(matches!(st, JobStatus::Completed { .. }));
        assert!(
            final_peak > 4 && final_peak <= 12,
            "Expected adaptive mode to grow into 5..=12, saw peak {}",
            final_peak
        );
    }

    #[tokio::test]
    async fn live_update_engine_config_rebalances_per_job_worker_cap_up_and_down() {
        let dir = tempfile::tempdir().unwrap();
        let (src, gate_tx) = BarrierConcurrencySource::new(Duration::ZERO);
        gate_tx.send_replace(false);

        let mut cfg = EngineConfig::fixed_workers(2);
        cfg.per_job_worker_cap = Some(2);
        cfg.progress_interval = Duration::from_millis(15);

        let q = DownloadQueue::new(
            Engine::new(cfg.clone()),
            QueueConfig {
                max_concurrent: 3,
                global_workers: 12,
            },
        );
        let id = q.add(
            JobSpec {
                id: "live-per-job-cap".into(),
                source_id: "sim:live-per-job-cap".into(),
                dest: dir.path().join("live_cap.bin"),
                size: 32 * 512 * 1024,
            },
            src.clone(),
        );

        // Phase 1: capped at 2 even though global_workers = 12
        src.wait_for_in_flight(2, Duration::from_secs(2)).await;
        assert_eq!(q.worker_grant(&id), Some(2));
        assert_eq!(src.phase_peak.load(SeqCst), 2);

        // Phase 2: update_engine_config raises per_job_worker_cap 2 -> 6 live
        let mut cfg_up = EngineConfig::fixed_workers(6);
        cfg_up.per_job_worker_cap = Some(6);
        cfg_up.progress_interval = Duration::from_millis(15);
        q.update_engine_config(cfg_up);
        assert_eq!(q.worker_grant(&id), Some(6));
        src.wait_for_in_flight(6, Duration::from_secs(2)).await;
        assert_eq!(src.phase_peak.load(SeqCst), 6);

        // Phase 3: update_engine_config lowers per_job_worker_cap 6 -> 3 live
        let mut cfg_down = EngineConfig::fixed_workers(3);
        cfg_down.per_job_worker_cap = Some(3);
        cfg_down.progress_interval = Duration::from_millis(15);
        q.update_engine_config(cfg_down);
        assert_eq!(q.worker_grant(&id), Some(3));
        wait_for_progress(&q, &id, |p| p.workers_target <= 3, Duration::from_secs(2)).await;

        gate_tx.send_replace(true);
        wait_for_in_flight_at_most(&src, 3, Duration::from_secs(2)).await;
        src.phase_peak.store(0, SeqCst);

        let st = q.wait(&id).await.unwrap();
        assert!(matches!(st, JobStatus::Completed { .. }));
        assert!(
            src.phase_peak.load(SeqCst) <= 3,
            "Post-cap-shrink peak exceeded 3: got {}",
            src.phase_peak.load(SeqCst)
        );
    }
}
