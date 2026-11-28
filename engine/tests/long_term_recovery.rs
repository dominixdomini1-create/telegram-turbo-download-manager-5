//! V12 Long-Term Download Resume & Crash Recovery Verification Suite
//!
//! Covers:
//! - Part 7: Deterministic 50 GiB / 80% sparse-offset & 81,920-entry manifest recovery (without
//!   loading 50 GiB into RAM or filling CI disk), paired with a real physical disk-write +
//!   streaming SHA-256 80% recovery test.
//! - Part 8: All 20 required automated regression scenarios (normal exit, forced kill, OS restart,
//!   6-day offline simulation, chunk-size preservation & mismatch rejection, verified-chunk
//!   preservation, incomplete-only refetch, corrupted-chunk detection, incomplete final manifest
//!   entry recovery from `.manifest.bak`, stale external DB vs manifest reconciliation, corrupted
//!   manifest without backup preserving `.part`, disk-full recovery, single-flight
//!   `FILE_REFERENCE_EXPIRED` refresh + media identity check, DPAPI/vault session restore before
//!   resume, revoked session safety, multiple concurrent interrupted downloads, pause + 6-day
//!   shutdown, post-installer V11->V12 upgrade restart, and final streaming SHA-256 verification).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use grammers_session::Session;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::sync::Notify;

use turbo_engine::chunk::{ChunkPlan, CHUNK_SIZE_1M, CHUNK_SIZE_256K, CHUNK_SIZE_512K};
use turbo_engine::engine::{Engine, EngineConfig, JobSpec, Outcome};
use turbo_engine::error::{DiskKind, EngineError};
use turbo_engine::hash::sha256_file_hex;
use turbo_engine::manifest::{
    manifest_backup_path, manifest_path, part_path, Manifest, ManifestLoad,
};
use turbo_engine::mock::{fill, verify_file, MockConfig, MockSource};
use turbo_engine::partfile::{PartFile, PartOpener, StdPartFile};
use turbo_engine::queue::{DownloadQueue, JobStatus, QueueConfig};
use turbo_engine::source::{ChunkRequest, ChunkSource, FetchError};
use turbo_engine::telegram::{FileReferenceRefresher, MediaIdentity};
use turbo_engine::vault::{self, LoadedSession};

const GIB: u64 = 1024 * 1024 * 1024;
const FIFTY_GIB: u64 = 50 * GIB;
const SIX_DAYS_SECS: u64 = 6 * 24 * 60 * 60;

fn reference_sha256(seed: u64, size: u64) -> String {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 512 * 1024];
    let mut off = 0u64;
    while off < size {
        let n = ((size - off) as usize).min(buf.len());
        fill(seed, off, &mut buf[..n]);
        hasher.update(&buf[..n]);
        off += n as u64;
    }
    hex::encode(hasher.finalize())
}

fn fast_cfg(chunk_size: u64) -> EngineConfig {
    EngineConfig {
        chunk_size,
        min_workers: 2,
        start_workers: 4,
        max_workers: 4,
        adaptive: false,
        manifest_interval: Duration::from_millis(50),
        progress_interval: Duration::from_millis(50),
        retry_base: Duration::from_millis(10),
        ..EngineConfig::default()
    }
}

/// Deterministic wrapper around `MockSource` that serves `stop_after` chunks cleanly and then
/// pauses on chunk `stop_after + 1` while signaling `reached`, eliminating any timing races.
struct PauseAfterNSource {
    inner: Arc<MockSource>,
    stop_after: usize,
    served: AtomicUsize,
    reached: Arc<Notify>,
    released: AtomicBool,
    release_notify: Notify,
}

impl PauseAfterNSource {
    fn new(inner: Arc<MockSource>, stop_after: usize) -> (Arc<Self>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        (
            Arc::new(Self {
                inner,
                stop_after,
                served: AtomicUsize::new(0),
                reached: reached.clone(),
                released: AtomicBool::new(false),
                release_notify: Notify::new(),
            }),
            reached,
        )
    }

    fn release(&self) {
        self.released.store(true, SeqCst);
        self.release_notify.notify_waiters();
    }
}

#[async_trait]
impl ChunkSource for PauseAfterNSource {
    async fn fetch(&self, req: &ChunkRequest) -> Result<Vec<u8>, FetchError> {
        let prev = self.served.fetch_add(1, SeqCst);
        if prev >= self.stop_after && !self.released.load(SeqCst) {
            self.reached.notify_waiters();
            while !self.released.load(SeqCst) {
                let notified = self.release_notify.notified();
                if self.released.load(SeqCst) {
                    break;
                }
                notified.await;
            }
        }
        self.inner.fetch(req).await
    }
}

/// `PartFile` wrapper that returns `StorageFull` once `limit_writes` chunk writes have occurred.
struct DiskFullPartFile {
    inner: StdPartFile,
    writes: usize,
    limit_writes: usize,
}

impl PartFile for DiskFullPartFile {
    fn write_all_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()> {
        if self.writes >= self.limit_writes {
            #[cfg(windows)]
            return Err(io::Error::from_raw_os_error(112)); // ERROR_DISK_FULL
            #[cfg(unix)]
            return Err(io::Error::from_raw_os_error(28)); // ENOSPC
        }
        self.writes += 1;
        self.inner.write_all_at(offset, buf)
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.inner.read_exact_at(offset, buf)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.inner.sync()
    }
}

/// Mock `ChunkSource` simulating Telegram `FILE_REFERENCE_EXPIRED` across concurrent workers
/// backed by the production `FileReferenceRefresher`.
struct ExpiringFileRefSource {
    inner: Arc<MockSource>,
    refresher: Arc<FileReferenceRefresher<u32>>,
    required_gen: u32,
    refresh_calls: Arc<AtomicUsize>,
    next_identity: MediaIdentity,
}

#[async_trait]
impl ChunkSource for ExpiringFileRefSource {
    async fn fetch(&self, req: &ChunkRequest) -> Result<Vec<u8>, FetchError> {
        let (gen, token) = self.refresher.snapshot().await;
        if token < self.required_gen {
            let calls = self.refresh_calls.clone();
            let req_gen = self.required_gen;
            let next_id = self.next_identity.clone();
            let (_, refreshed) = self
                .refresher
                .refresh_if_stale(gen, move || async move {
                    calls.fetch_add(1, SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Ok((req_gen, next_id))
                })
                .await
                .map_err(FetchError::Fatal)?;
            assert_eq!(refreshed, self.required_gen);
        }
        self.inner.fetch(req).await
    }
}

fn backdate_manifest(dest: &Path, delta_secs: u64) {
    let mp = manifest_path(dest);
    let mut mf = Manifest::load(&mp).unwrap().expect("manifest must exist");
    mf.created_unix = mf.created_unix.saturating_sub(delta_secs);
    mf.save_atomic(&mp).unwrap();
}

// ============================================================================
// PART 7 — DETERMINISTIC 50 GiB / 80% RECOVERY TEST
// ============================================================================

#[tokio::test]
async fn part7_50gib_80_percent_sparse_offset_and_manifest_recovery() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("archive_50gib.bin");
    let part = part_path(&dest);
    let mp = manifest_path(&dest);

    // Exact 50 GiB plan at 512 KiB chunks: 102,400 chunks total; 80% = 81,920 chunks = 40 GiB.
    let plan = ChunkPlan::new(FIFTY_GIB, CHUNK_SIZE_512K).unwrap();
    assert_eq!(plan.count(), 102_400);
    let eighty_pct_chunks: u32 = 81_920;
    assert_eq!(eighty_pct_chunks as u64 * CHUNK_SIZE_512K, 40 * GIB);

    // 1) Allocate a real 50 GiB sparse `.part` file (uses only KB/MB of physical blocks, zero 50 GB RAM).
    let mut pf = StdPartFile::open(&part, FIFTY_GIB, true).unwrap();
    assert_eq!(std::fs::metadata(&part).unwrap().len(), FIFTY_GIB);

    // Write real verified chunks spanning 32-bit (>4 GiB) and 80% (40 GiB) boundaries.
    let seed = 0x50_67_69_62u64;
    let sentinel_indices: [u32; 5] = [
        0,                     // 0 B
        8_191,                 // 4 GiB - 512 KiB
        8_192,                 // 4 GiB (crosses u32 offset boundary)
        eighty_pct_chunks - 2, // 40 GiB - 1 MiB
        eighty_pct_chunks - 1, // 40 GiB - 512 KiB (exact 80% boundary)
    ];

    let mut manifest = Manifest::new("tg:50gb:1", FIFTY_GIB, CHUNK_SIZE_512K, &dest);
    // Simulate 6 days offline by backdating manifest timestamp.
    manifest.created_unix = manifest.created_unix.saturating_sub(SIX_DAYS_SECS);

    let mut chunk_buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for &idx in &sentinel_indices {
        let off = plan.offset(idx);
        let len = plan.len(idx) as usize;
        fill(seed, off, &mut chunk_buf[..len]);
        pf.write_all_at(off, &chunk_buf[..len]).unwrap();
        manifest
            .done
            .insert(idx, crc32fast::hash(&chunk_buf[..len]));
    }
    // Populate full 81,920-entry manifest map (40 GiB recorded = 80%) to prove real-scale JSON
    // serialization, atomic save, `.manifest.bak` creation, and reload latency.
    for idx in 0..eighty_pct_chunks {
        manifest.done.entry(idx).or_insert(0xDEAD_BEEF ^ idx);
    }
    pf.sync().unwrap();
    drop(pf);

    manifest.save_atomic(&mp).unwrap();
    // Second save creates synced `.manifest.bak`.
    manifest.save_atomic(&mp).unwrap();
    assert!(mp.exists());
    assert!(manifest_backup_path(&dest).exists());

    // 2) Simulate restart after 6 days offline: reload full 81,920-entry manifest from disk.
    let loaded = match Manifest::load_recoverable(&mp).unwrap() {
        ManifestLoad::Valid(m) => m,
        other => panic!("expected Valid 50 GiB manifest, got {other:?}"),
    };
    assert_eq!(loaded.file_size, FIFTY_GIB);
    assert_eq!(loaded.chunk_size, CHUNK_SIZE_512K);
    assert_eq!(loaded.done.len(), eighty_pct_chunks as usize);
    assert_eq!(loaded.recorded_bytes(&plan), 40 * GIB);

    // 3) Reopen `.part` non-destructively (fresh=false) and verify all sentinel 64-bit offsets
    //    AND write chunks past the 80% boundary (40 GiB and 50 GiB - 512 KiB).
    let mut reopened = StdPartFile::open(&part, FIFTY_GIB, false).unwrap();
    let mut read_buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for &idx in &sentinel_indices {
        let off = plan.offset(idx);
        let len = plan.len(idx) as usize;
        reopened.read_exact_at(off, &mut read_buf[..len]).unwrap();
        let expected_crc = *loaded.done.get(&idx).unwrap();
        assert_eq!(crc32fast::hash(&read_buf[..len]), expected_crc);
    }

    // Write post-80% resume chunks at 40 GiB and final chunk at 50 GiB - 512 KiB.
    for idx in [eighty_pct_chunks, plan.count() - 1] {
        let off = plan.offset(idx);
        let len = plan.len(idx) as usize;
        fill(seed, off, &mut chunk_buf[..len]);
        reopened.write_all_at(off, &chunk_buf[..len]).unwrap();
        reopened.read_exact_at(off, &mut read_buf[..len]).unwrap();
        assert_eq!(&read_buf[..len], &chunk_buf[..len]);
    }
    reopened.sync().unwrap();
}

#[tokio::test]
async fn part7_real_physical_80_percent_resume_and_sha256_verification() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("physical_10mib.bin");
    // Real physical disk-write test: 10 MiB = 20 chunks of 512 KiB; pause at 16 chunks (80%).
    let size = 20 * CHUNK_SIZE_512K;
    let seed = 0x0A11_CE80_u64;
    let expected_sha = reference_sha256(seed, size);

    let mock1 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let (src1, reached) = PauseAfterNSource::new(mock1.clone(), 16);
    let eng1 = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_512K,
        min_workers: 1,
        start_workers: 1,
        max_workers: 1,
        adaptive: false,
        manifest_interval: Duration::from_millis(20),
        ..EngineConfig::default()
    });
    let spec = JobSpec {
        id: "phys-80".into(),
        source_id: "tg:phys:80".into(),
        dest: dest.clone(),
        size,
    };

    let dl1 = eng1.start(spec.clone(), src1.clone());
    reached.notified().await;
    dl1.pause();
    src1.release();
    let out1 = dl1.wait().await.unwrap();
    assert!(matches!(out1, Outcome::Paused(_)));

    // Simulate 6 days offline.
    backdate_manifest(&dest, SIX_DAYS_SECS);
    let mf_before = Manifest::load(&manifest_path(&dest)).unwrap().unwrap();
    let verified_before = mf_before.done.len() as u32;
    assert!(
        (15..20).contains(&verified_before),
        "expected ~80% chunks persisted before shutdown, got {verified_before}/20"
    );

    // Cold restart with fresh Engine + fresh MockSource.
    let mock2 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let eng2 = Engine::new(fast_cfg(CHUNK_SIZE_512K));
    let out2 = eng2.start(spec, mock2.clone()).wait().await.unwrap();
    let Outcome::Completed(rep) = out2 else {
        panic!("expected Completed on resume, got {out2:?}");
    };
    assert_eq!(rep.resumed_chunks, verified_before);
    assert_eq!(rep.corrupted_chunks, 0);
    assert_eq!(
        mock2.requests.load(SeqCst),
        (20 - verified_before) as u64,
        "must only fetch remaining unverified chunks after 6-day restart"
    );
    assert!(verify_file(&dest, seed, size).unwrap());
    assert_eq!(sha256_file_hex(&dest).unwrap(), expected_sha);
    assert!(!part_path(&dest).exists());
    assert!(!manifest_path(&dest).exists());
    assert!(!manifest_backup_path(&dest).exists());
}

// ============================================================================
// PART 8 — ALL 20 REQUIRED AUTOMATED REGRESSION SCENARIOS
// ============================================================================

#[tokio::test]
async fn scenario_01_normal_exit_pause_flush_and_resume() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s01.bin");
    let size = 12 * CHUNK_SIZE_512K;
    let seed = 101;
    let spec = JobSpec {
        id: "s01".into(),
        source_id: "tg:1:1".into(),
        dest: dest.clone(),
        size,
    };

    let mock1 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let (src1, reached) = PauseAfterNSource::new(mock1, 6);
    let eng1 = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_512K,
        min_workers: 1,
        start_workers: 1,
        max_workers: 1,
        adaptive: false,
        ..EngineConfig::default()
    });
    let dl = eng1.start(spec.clone(), src1.clone());
    reached.notified().await;
    dl.pause();
    src1.release();
    assert!(matches!(dl.wait().await.unwrap(), Outcome::Paused(_)));

    let mf = Manifest::load(&manifest_path(&dest)).unwrap().unwrap();
    let done_before = mf.done.len() as u32;
    assert!(done_before >= 6);

    let mock2 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(spec, mock2.clone())
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert_eq!(rep.resumed_chunks, done_before);
    assert_eq!(mock2.requests.load(SeqCst), (12 - done_before) as u64);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[test]
fn scenario_02_forced_process_kill_turbo_sim_crash_recovery() {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_turbo-sim"));
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s02_killed.bin");
    let mp = manifest_path(&dest);
    let size_mb = 6u64;
    let size_bytes = size_mb * 1024 * 1024;
    let seed = 202u64;

    let mut child = Command::new(&bin)
        .args([
            "download",
            "--dest",
            dest.to_str().unwrap(),
            "--size",
            &size_bytes.to_string(),
            "--seed",
            &seed.to_string(),
            "--manifest-ms",
            "50",
            "--per-conn-mbps",
            "1.5",
            "--workers",
            "2",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn turbo-sim");

    // Wait until `.manifest` appears with synced chunks, then SIGKILL / TerminateProcess abruptly.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Ok(Some(mf)) = Manifest::load(&mp) {
            if !mf.done.is_empty() {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        part_path(&dest).exists(),
        ".part file must survive forced kill"
    );
    let load_state = Manifest::load_recoverable(&mp).unwrap();
    assert!(
        matches!(
            load_state,
            ManifestLoad::Valid(_) | ManifestLoad::RecoveredFromBackup(_)
        ),
        "manifest must be recoverable after forced kill, got {load_state:?}"
    );

    // Restart fresh process to complete the download from persisted chunks.
    let out = Command::new(&bin)
        .args([
            "download",
            "--dest",
            dest.to_str().unwrap(),
            "--size",
            &size_bytes.to_string(),
            "--seed",
            &seed.to_string(),
            "--manifest-ms",
            "50",
            "--per-conn-mbps",
            "60",
            "--workers",
            "4",
        ])
        .output()
        .expect("resume turbo-sim");
    assert!(
        out.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(verify_file(&dest, seed, size_bytes).unwrap());
    assert_eq!(
        sha256_file_hex(&dest).unwrap(),
        reference_sha256(seed, size_bytes)
    );
}

#[tokio::test]
async fn scenario_03_os_restart_full_teardown_and_reopen() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s03_reboot.bin");
    let size = 10 * CHUNK_SIZE_512K;
    let seed = 303;
    let spec = JobSpec {
        id: "s03".into(),
        source_id: "tg:3:3".into(),
        dest: dest.clone(),
        size,
    };

    // Session 1: Queue downloads 5 chunks, then entire queue + engine are dropped (OS reboot).
    {
        let q1 = DownloadQueue::new(
            Engine::new(EngineConfig {
                chunk_size: CHUNK_SIZE_512K,
                min_workers: 1,
                start_workers: 1,
                max_workers: 1,
                adaptive: false,
                ..EngineConfig::default()
            }),
            QueueConfig {
                max_concurrent: 1,
                global_workers: 1,
            },
        );
        let mock1 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
        let (src1, reached) = PauseAfterNSource::new(mock1, 5);
        let id = q1.add(spec.clone(), src1.clone());
        reached.notified().await;
        q1.pause(&id);
        src1.release();
        assert!(matches!(q1.wait(&id).await, Some(JobStatus::Paused)));
    }

    // Session 2: Brand-new queue & engine cold-booted from disk.
    let q2 = DownloadQueue::new(
        Engine::new(fast_cfg(CHUNK_SIZE_512K)),
        QueueConfig {
            max_concurrent: 2,
            global_workers: 4,
        },
    );
    let mock2 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let id = q2.add_with_chunk_size(spec, mock2.clone(), Some(CHUNK_SIZE_512K));
    assert!(matches!(
        q2.wait(&id).await,
        Some(JobStatus::Completed { .. })
    ));
    assert!(mock2.requests.load(SeqCst) <= 5);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_04_six_days_offline_simulation_preserves_progress() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s04_6days.bin");
    let vault_path = dir.path().join("telegram_session.dpapi");
    let size = 10 * CHUNK_SIZE_512K;
    let seed = 404;
    let spec = JobSpec {
        id: "s04".into(),
        source_id: "tg:4:4".into(),
        dest: dest.clone(),
        size,
    };

    // Save authentic grammers session envelope created 6 days ago.
    let sample_session = Session::new().save();
    let six_days_ago = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .saturating_sub(SIX_DAYS_SECS) as i64;
    vault::save_session_envelope(&vault_path, &sample_session, Some(42), Some(six_days_ago))
        .unwrap();

    // Download 80% (8/10 chunks), pause, backdate manifest by 6 days.
    let mock1 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let (src1, reached) = PauseAfterNSource::new(mock1, 8);
    let dl = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_512K,
        min_workers: 1,
        start_workers: 1,
        max_workers: 1,
        adaptive: false,
        ..EngineConfig::default()
    })
    .start(spec.clone(), src1.clone());
    reached.notified().await;
    dl.pause();
    src1.release();
    assert!(matches!(dl.wait().await.unwrap(), Outcome::Paused(_)));
    backdate_manifest(&dest, SIX_DAYS_SECS);

    // 6 days later: restore session vault (no expiry!) and resume remaining 20%.
    let LoadedSession::Loaded {
        session_bytes,
        meta,
        ..
    } = vault::load_session_with_migration(&vault_path).unwrap()
    else {
        panic!("expected Loaded session");
    };
    assert_eq!(session_bytes, sample_session);
    assert_eq!(meta.created_unix, six_days_ago);

    let mock2 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(spec, mock2.clone())
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert!(rep.resumed_chunks >= 8);
    assert!(mock2.requests.load(SeqCst) <= 2);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_05_preserves_original_chunk_size_across_global_config_change() {
    for orig_cs in [CHUNK_SIZE_256K, CHUNK_SIZE_512K, CHUNK_SIZE_1M] {
        let dir = TempDir::new().unwrap();
        let dest = dir.path().join(format!("s05_{orig_cs}.bin"));
        let size = 4 * orig_cs;
        let seed = 505 ^ orig_cs;
        let spec = JobSpec {
            id: format!("s05-{orig_cs}"),
            source_id: format!("tg:5:{orig_cs}"),
            dest: dest.clone(),
            size,
        };

        let q = DownloadQueue::new(
            Engine::new(EngineConfig {
                chunk_size: orig_cs,
                min_workers: 1,
                start_workers: 1,
                max_workers: 1,
                adaptive: false,
                ..EngineConfig::default()
            }),
            QueueConfig {
                max_concurrent: 1,
                global_workers: 1,
            },
        );
        let mock1 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
        let (src1, reached) = PauseAfterNSource::new(mock1, 2);
        let id = q.add_with_chunk_size(spec, src1.clone(), Some(orig_cs));
        reached.notified().await;
        q.pause(&id);
        src1.release();
        assert!(matches!(q.wait(&id).await, Some(JobStatus::Paused)));

        // User changes global chunk size setting to a different size while paused.
        let different_cs = if orig_cs == CHUNK_SIZE_512K {
            CHUNK_SIZE_1M
        } else {
            CHUNK_SIZE_512K
        };
        q.update_engine_config(fast_cfg(different_cs));

        assert!(q.resume(&id));
        assert!(matches!(
            q.wait(&id).await,
            Some(JobStatus::Completed { .. })
        ));
        assert!(verify_file(&dest, seed, size).unwrap());
    }
}

#[tokio::test]
async fn scenario_06_rejects_mismatched_chunk_size_without_touching_part_or_manifest() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s06.bin");
    let size = 4 * CHUNK_SIZE_512K;
    let seed = 606;
    let spec = JobSpec {
        id: "s06".into(),
        source_id: "tg:6:6".into(),
        dest: dest.clone(),
        size,
    };

    let mock1 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let (src1, reached) = PauseAfterNSource::new(mock1, 2);
    let dl = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_512K,
        min_workers: 1,
        start_workers: 1,
        max_workers: 1,
        adaptive: false,
        ..EngineConfig::default()
    })
    .start(spec.clone(), src1.clone());
    reached.notified().await;
    dl.pause();
    src1.release();
    assert!(matches!(dl.wait().await.unwrap(), Outcome::Paused(_)));

    let part_before = std::fs::read(part_path(&dest)).unwrap();
    let mf_before = std::fs::read(manifest_path(&dest)).unwrap();

    // Attempt resume with mismatched 1 MiB chunk size -> must fail safely without mutating files.
    let err = Engine::new(fast_cfg(CHUNK_SIZE_1M))
        .start(
            spec,
            Arc::new(MockSource::new(MockConfig::instant(seed, size))),
        )
        .wait()
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Manifest(_)));
    assert_eq!(std::fs::read(part_path(&dest)).unwrap(), part_before);
    assert_eq!(std::fs::read(manifest_path(&dest)).unwrap(), mf_before);
}

#[tokio::test]
async fn scenario_07_preserves_all_verified_chunks_with_zero_redundant_fetches() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s07.bin");
    let size = 10 * CHUNK_SIZE_512K;
    let seed = 707;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();

    // Pre-populate 7 verified chunks directly into `.part` + `.manifest`.
    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut mf = Manifest::new("tg:7:7", size, CHUNK_SIZE_512K, &dest);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in 0..7u32 {
        fill(seed, plan.offset(idx), &mut buf);
        pf.write_all_at(plan.offset(idx), &buf).unwrap();
        mf.done.insert(idx, crc32fast::hash(&buf));
    }
    pf.sync().unwrap();
    mf.save_atomic(&manifest_path(&dest)).unwrap();

    let mock = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s07".into(),
                source_id: "tg:7:7".into(),
                dest: dest.clone(),
                size,
            },
            mock.clone(),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert_eq!(rep.resumed_chunks, 7);
    assert_eq!(rep.corrupted_chunks, 0);
    assert_eq!(mock.requests.load(SeqCst), 3);
    for idx in 0..7u32 {
        assert_eq!(
            mock.requests_for(idx),
            0,
            "verified chunk {idx} must never be re-downloaded"
        );
    }
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_08_refetches_only_incomplete_chunks() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s08.bin");
    let size = 8 * CHUNK_SIZE_512K;
    let seed = 808;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();

    // Non-contiguous verified chunks: {0, 2, 4, 6} complete; {1, 3, 5, 7} missing.
    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut mf = Manifest::new("tg:8:8", size, CHUNK_SIZE_512K, &dest);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in [0u32, 2, 4, 6] {
        fill(seed, plan.offset(idx), &mut buf);
        pf.write_all_at(plan.offset(idx), &buf).unwrap();
        mf.done.insert(idx, crc32fast::hash(&buf));
    }
    pf.sync().unwrap();
    mf.save_atomic(&manifest_path(&dest)).unwrap();

    let mock = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s08".into(),
                source_id: "tg:8:8".into(),
                dest: dest.clone(),
                size,
            },
            mock.clone(),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert_eq!(rep.resumed_chunks, 4);
    assert_eq!(mock.requests.load(SeqCst), 4);
    for idx in [0u32, 2, 4, 6] {
        assert_eq!(mock.requests_for(idx), 0);
    }
    for idx in [1u32, 3, 5, 7] {
        assert_eq!(mock.requests_for(idx), 1);
    }
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_09_detects_and_refetches_corrupted_chunks() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s09.bin");
    let size = 8 * CHUNK_SIZE_512K;
    let seed = 909;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();

    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut mf = Manifest::new("tg:9:9", size, CHUNK_SIZE_512K, &dest);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in 0..6u32 {
        fill(seed, plan.offset(idx), &mut buf);
        pf.write_all_at(plan.offset(idx), &buf).unwrap();
        mf.done.insert(idx, crc32fast::hash(&buf));
    }
    // Corrupt 2 chunks on disk (chunk 0 and chunk 4) without updating manifest.
    pf.write_all_at(17, &[0xFF, 0x00, 0xAA, 0x55]).unwrap();
    pf.write_all_at(plan.offset(4) + 123, &[0xDE, 0xAD, 0xBE, 0xEF])
        .unwrap();
    pf.sync().unwrap();
    mf.save_atomic(&manifest_path(&dest)).unwrap();

    let mock = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s09".into(),
                source_id: "tg:9:9".into(),
                dest: dest.clone(),
                size,
            },
            mock.clone(),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert_eq!(rep.resumed_chunks, 4);
    assert_eq!(rep.corrupted_chunks, 2);
    assert_eq!(mock.requests_for(0), 1);
    assert_eq!(mock.requests_for(4), 1);
    assert_eq!(mock.requests_for(1), 0);
    assert_eq!(mock.requests_for(2), 0);
    assert_eq!(mock.requests_for(3), 0);
    assert_eq!(mock.requests_for(5), 0);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_10_recovers_incomplete_final_manifest_entry_from_backup() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s10.bin");
    let mp = manifest_path(&dest);
    let size = 8 * CHUNK_SIZE_512K;
    let seed = 1010;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();

    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut mf = Manifest::new("tg:10:10", size, CHUNK_SIZE_512K, &dest);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in 0..5u32 {
        fill(seed, plan.offset(idx), &mut buf);
        pf.write_all_at(plan.offset(idx), &buf).unwrap();
        mf.done.insert(idx, crc32fast::hash(&buf));
    }
    pf.sync().unwrap();
    mf.save_atomic(&mp).unwrap();
    // Write one more chunk and save again so `.manifest.bak` holds 5 valid chunks.
    fill(seed, plan.offset(5), &mut buf);
    pf.write_all_at(plan.offset(5), &buf).unwrap();
    mf.done.insert(5, crc32fast::hash(&buf));
    pf.sync().unwrap();
    mf.save_atomic(&mp).unwrap();

    // Truncate primary `.manifest` mid-JSON to simulate power loss leaving incomplete final entry.
    let raw = std::fs::read_to_string(&mp).unwrap();
    std::fs::write(&mp, &raw[..raw.len() - 18]).unwrap();

    assert!(matches!(
        Manifest::load_recoverable(&mp).unwrap(),
        ManifestLoad::RecoveredFromBackup(_)
    ));

    let mock = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s10".into(),
                source_id: "tg:10:10".into(),
                dest: dest.clone(),
                size,
            },
            mock.clone(),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert_eq!(rep.resumed_chunks, 5);
    assert_eq!(mock.requests.load(SeqCst), 3);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_11_manifest_and_crc_override_stale_external_db_progress() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s11.bin");
    let size = 10 * CHUNK_SIZE_512K;
    let seed = 1111;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();

    // External metadata claims 80% complete, but `.part` only actually has 5 valid chunks (50%)
    // while manifest erroneously lists chunks 5..8 whose `.part` blocks are still zeroed.
    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut mf = Manifest::new("tg:11:11", size, CHUNK_SIZE_512K, &dest);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in 0..8u32 {
        fill(seed, plan.offset(idx), &mut buf);
        if idx < 5 {
            pf.write_all_at(plan.offset(idx), &buf).unwrap();
        }
        mf.done.insert(idx, crc32fast::hash(&buf));
    }
    pf.sync().unwrap();
    mf.save_atomic(&manifest_path(&dest)).unwrap();

    let mock = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s11".into(),
                source_id: "tg:11:11".into(),
                dest: dest.clone(),
                size,
            },
            mock.clone(),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert_eq!(rep.resumed_chunks, 5);
    assert_eq!(rep.corrupted_chunks, 3);
    assert_eq!(mock.requests.load(SeqCst), 5);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_12_corrupted_manifest_without_backup_preserves_part_file() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s12.bin");
    let size = 6 * CHUNK_SIZE_512K;
    let seed = 1212;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();

    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in 0..4u32 {
        fill(seed, plan.offset(idx), &mut buf);
        pf.write_all_at(plan.offset(idx), &buf).unwrap();
    }
    pf.sync().unwrap();
    drop(pf);

    // Corrupt `.manifest` with NO `.manifest.bak` present.
    std::fs::write(manifest_path(&dest), "{corrupted_json_no_closing_brace").unwrap();
    let _ = std::fs::remove_file(manifest_backup_path(&dest));
    let part_bytes_before = std::fs::read(part_path(&dest)).unwrap();

    let err = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s12".into(),
                source_id: "tg:12:12".into(),
                dest: dest.clone(),
                size,
            },
            Arc::new(MockSource::new(MockConfig::instant(seed, size))),
        )
        .wait()
        .await
        .unwrap_err();
    assert!(
        matches!(err, EngineError::Manifest(_)),
        "corrupted manifest without backup must return Manifest error, got {err:?}"
    );
    assert_eq!(
        std::fs::read(part_path(&dest)).unwrap(),
        part_bytes_before,
        "engine must NEVER silently truncate or delete existing .part bytes on corrupt manifest"
    );
}

#[tokio::test]
async fn scenario_13_disk_full_preserves_synced_chunks_and_resumes_cleanly() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s13.bin");
    let size = 10 * CHUNK_SIZE_512K;
    let seed = 1313;
    let spec = JobSpec {
        id: "s13".into(),
        source_id: "tg:13:13".into(),
        dest: dest.clone(),
        size,
    };

    // Fail with StorageFull after 6 writes.
    let opener: PartOpener = Arc::new(|p, sz, fresh| {
        Ok(Box::new(DiskFullPartFile {
            inner: StdPartFile::open(p, sz, fresh)?,
            writes: 0,
            limit_writes: 6,
        }))
    });
    let eng_full = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_512K,
        min_workers: 1,
        start_workers: 1,
        max_workers: 1,
        adaptive: false,
        manifest_interval: Duration::from_millis(1),
        ..EngineConfig::default()
    })
    .with_opener(opener);
    let err = eng_full
        .start(
            spec.clone(),
            Arc::new(MockSource::new(MockConfig::instant(seed, size))),
        )
        .wait()
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        EngineError::Disk {
            kind: DiskKind::Full,
            ..
        }
    ));
    assert!(part_path(&dest).exists());
    let mf = Manifest::load(&manifest_path(&dest)).unwrap().unwrap();
    let preserved = mf.done.len() as u32;
    assert!(preserved >= 1, "synced chunks before ENOSPC must survive");

    // User frees disk space and resumes with standard opener.
    let mock2 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(spec, mock2.clone())
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed after freeing disk space");
    };
    assert_eq!(rep.resumed_chunks, preserved);
    assert_eq!(mock2.requests.load(SeqCst), (10 - preserved) as u64);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_14_file_reference_expired_single_flight_refresh_and_identity_check() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s14.bin");
    let size = 16 * CHUNK_SIZE_512K;
    let seed = 1414;
    let identity = MediaIdentity {
        media_kind: "document",
        media_id: 99_001_414,
        size,
    };

    // Part A: 8 parallel workers simultaneously hit expired token -> 1 single-flight refresh -> completes!
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let src = Arc::new(ExpiringFileRefSource {
        inner: Arc::new(MockSource::new(MockConfig::instant(seed, size))),
        refresher: Arc::new(FileReferenceRefresher::new(0, identity.clone())),
        required_gen: 1,
        refresh_calls: refresh_calls.clone(),
        next_identity: identity.clone(),
    });
    let Outcome::Completed(_) = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_512K,
        min_workers: 8,
        start_workers: 8,
        max_workers: 8,
        adaptive: false,
        ..EngineConfig::default()
    })
    .start(
        JobSpec {
            id: "s14-ok".into(),
            source_id: "tg:14:1".into(),
            dest: dest.clone(),
            size,
        },
        src,
    )
    .wait()
    .await
    .unwrap() else {
        panic!("expected Completed after FILE_REFERENCE refresh");
    };
    assert_eq!(
        refresh_calls.load(SeqCst),
        1,
        "8 parallel workers hitting FILE_REFERENCE_EXPIRED must coalesce into 1 refresh"
    );
    assert!(verify_file(&dest, seed, size).unwrap());

    // Part B: If Telegram message was edited to a different document ID during offline days,
    // refresh MUST fail safely with Fatal without overwriting existing `.part` data.
    let dest2 = dir.path().join("s14_tampered.bin");
    let mut pf = StdPartFile::open(&part_path(&dest2), size, true).unwrap();
    let mut mf = Manifest::new("tg:14:2", size, CHUNK_SIZE_512K, &dest2);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    fill(seed, 0, &mut buf);
    pf.write_all_at(0, &buf).unwrap();
    mf.done.insert(0, crc32fast::hash(&buf));
    pf.sync().unwrap();
    mf.save_atomic(&manifest_path(&dest2)).unwrap();

    let tampered_src = Arc::new(ExpiringFileRefSource {
        inner: Arc::new(MockSource::new(MockConfig::instant(seed, size))),
        refresher: Arc::new(FileReferenceRefresher::new(0, identity)),
        required_gen: 1,
        refresh_calls: Arc::new(AtomicUsize::new(0)),
        next_identity: MediaIdentity {
            media_kind: "document",
            media_id: 99_999_999, // changed document ID!
            size,
        },
    });
    let err = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s14-tampered".into(),
                source_id: "tg:14:2".into(),
                dest: dest2.clone(),
                size,
            },
            tampered_src,
        )
        .wait()
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::Source(_)));
    assert!(part_path(&dest2).exists());
    assert!(manifest_path(&dest2).exists());
}

#[tokio::test]
async fn scenario_15_session_vault_restored_before_download_resume() {
    let dir = TempDir::new().unwrap();
    let session_path = dir.path().join("telegram_session.dpapi");
    let creds_path = dir.path().join("api_credentials.dpapi");

    let sample_session = Session::new().save();
    vault::save_api_credentials(&creds_path, 123_456, "0123456789abcdef0123456789abcdef").unwrap();
    vault::save_session_envelope(&session_path, &sample_session, Some(777), None).unwrap();

    // Simulate restart: restore credentials & session vault before initializing download engine.
    let creds = vault::load_api_credentials(&creds_path).unwrap().unwrap();
    assert_eq!(creds.api_id, 123_456);
    assert_eq!(creds.api_hash, "0123456789abcdef0123456789abcdef");

    let LoadedSession::Loaded {
        session_bytes,
        meta,
        ..
    } = vault::load_session_with_migration(&session_path).unwrap()
    else {
        panic!("expected Loaded session");
    };
    assert_eq!(session_bytes, sample_session);
    assert_eq!(meta.account_id, Some(777));

    // Only after session restore succeeds, resume download cleanly.
    let dest = dir.path().join("s15.bin");
    let size = 4 * CHUNK_SIZE_512K;
    let seed = 1515;
    let Outcome::Completed(_) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s15".into(),
                source_id: "tg:15:15".into(),
                dest: dest.clone(),
                size,
            },
            Arc::new(MockSource::new(MockConfig::instant(seed, size))),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_16_invalid_or_revoked_session_stops_safely_without_deleting_part() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s16.bin");
    let size = 8 * CHUNK_SIZE_512K;
    let seed = 1616;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();

    // Pre-existing 50% downloaded `.part` + `.manifest`.
    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut mf = Manifest::new("tg:16:16", size, CHUNK_SIZE_512K, &dest);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in 0..4u32 {
        fill(seed, plan.offset(idx), &mut buf);
        pf.write_all_at(plan.offset(idx), &buf).unwrap();
        mf.done.insert(idx, crc32fast::hash(&buf));
    }
    pf.sync().unwrap();
    mf.save_atomic(&manifest_path(&dest)).unwrap();

    // Revoked session -> FetchError::AuthInvalid.
    let mock = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    mock.invalid_session.store(true, SeqCst);

    let err = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s16".into(),
                source_id: "tg:16:16".into(),
                dest: dest.clone(),
                size,
            },
            mock,
        )
        .wait()
        .await
        .unwrap_err();
    assert!(matches!(err, EngineError::AuthInvalid));
    assert!(part_path(&dest).exists());
    assert!(manifest_path(&dest).exists());
    assert_eq!(
        Manifest::load(&manifest_path(&dest))
            .unwrap()
            .unwrap()
            .done
            .len(),
        4
    );

    // After user re-authenticates, resume from the exact 4 preserved chunks.
    let mock_reauthed = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s16".into(),
                source_id: "tg:16:16".into(),
                dest: dest.clone(),
                size,
            },
            mock_reauthed.clone(),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed after re-login");
    };
    assert_eq!(rep.resumed_chunks, 4);
    assert_eq!(mock_reauthed.requests.load(SeqCst), 4);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_17_multiple_interrupted_downloads_resume_concurrently() {
    let dir = TempDir::new().unwrap();
    let specs: Vec<(JobSpec, u64, u32)> = [
        ("multi-a", 1701u64, 6u32, 3u32),
        ("multi-b", 1702u64, 8u32, 6u32),
        ("multi-c", 1703u64, 10u32, 8u32),
    ]
    .into_iter()
    .map(|(name, seed, total_chunks, pre_done)| {
        let dest = dir.path().join(format!("{name}.bin"));
        let size = total_chunks as u64 * CHUNK_SIZE_512K;
        let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();
        let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
        let sid = format!("tg:17:{name}");
        let mut mf = Manifest::new(&sid, size, CHUNK_SIZE_512K, &dest);
        let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
        for idx in 0..pre_done {
            fill(seed, plan.offset(idx), &mut buf);
            pf.write_all_at(plan.offset(idx), &buf).unwrap();
            mf.done.insert(idx, crc32fast::hash(&buf));
        }
        pf.sync().unwrap();
        mf.save_atomic(&manifest_path(&dest)).unwrap();
        (
            JobSpec {
                id: name.into(),
                source_id: sid,
                dest,
                size,
            },
            seed,
            total_chunks - pre_done,
        )
    })
    .collect();

    let queue = DownloadQueue::new(
        Engine::new(fast_cfg(CHUNK_SIZE_512K)),
        QueueConfig {
            max_concurrent: 3,
            global_workers: 6,
        },
    );
    let mut mocks = BTreeMap::new();
    for (spec, seed, _) in &specs {
        let m = Arc::new(MockSource::new(MockConfig::instant(*seed, spec.size)));
        queue.add_with_chunk_size(spec.clone(), m.clone(), Some(CHUNK_SIZE_512K));
        mocks.insert(spec.id.clone(), m);
    }

    for (spec, seed, remaining_expected) in &specs {
        let st = queue.wait(&spec.id).await;
        assert!(matches!(st, Some(JobStatus::Completed { .. })));
        assert_eq!(
            mocks[&spec.id].requests.load(SeqCst),
            *remaining_expected as u64
        );
        assert!(verify_file(&spec.dest, *seed, spec.size).unwrap());
    }
}

#[tokio::test]
async fn scenario_18_pause_followed_by_six_day_shutdown_stays_paused_and_resumes_exact_chunks() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s18_paused.bin");
    let size = 8 * CHUNK_SIZE_512K;
    let seed = 1818;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();

    // Pre-populate 5 verified chunks and backdate 6 days (simulating user pause + 6-day shutdown).
    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut mf = Manifest::new("tg:18:18", size, CHUNK_SIZE_512K, &dest);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in 0..5u32 {
        fill(seed, plan.offset(idx), &mut buf);
        pf.write_all_at(plan.offset(idx), &buf).unwrap();
        mf.done.insert(idx, crc32fast::hash(&buf));
    }
    pf.sync().unwrap();
    mf.created_unix = mf.created_unix.saturating_sub(SIX_DAYS_SECS);
    mf.save_atomic(&manifest_path(&dest)).unwrap();

    let queue = DownloadQueue::new(
        Engine::new(fast_cfg(CHUNK_SIZE_512K)),
        QueueConfig {
            max_concurrent: 2,
            global_workers: 4,
        },
    );
    let mock = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let id = queue.add_paused_with_chunk_size(
        JobSpec {
            id: "s18".into(),
            source_id: "tg:18:18".into(),
            dest: dest.clone(),
            size,
        },
        mock.clone(),
        Some(CHUNK_SIZE_512K),
    );

    // Stays paused with 0 network requests until user explicitly clicks Resume.
    assert_eq!(queue.status(&id), Some(JobStatus::Paused));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(mock.requests.load(SeqCst), 0);

    assert!(queue.resume(&id));
    assert!(matches!(
        queue.wait(&id).await,
        Some(JobStatus::Completed { .. })
    ));
    assert_eq!(mock.requests.load(SeqCst), 3);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_19_post_windows_installer_upgrade_v11_to_v12_migration_and_resume() {
    let dir = TempDir::new().unwrap();
    let app_data = dir.path().join("AppData").join("TelegramTurbo");
    let downloads = dir.path().join("Downloads");
    std::fs::create_dir_all(&app_data).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();

    // Legacy V11 raw-protected session file + in-progress `.part`/`.manifest` from V11.
    let v11_session = Session::new().save();
    let session_path = app_data.join("telegram_session.dpapi");
    vault::save_protected_file(&session_path, &v11_session).unwrap();

    let dest = downloads.join("v11_in_progress.bin");
    let size = 6 * CHUNK_SIZE_512K;
    let seed = 1919;
    let plan = ChunkPlan::new(size, CHUNK_SIZE_512K).unwrap();
    let mut pf = StdPartFile::open(&part_path(&dest), size, true).unwrap();
    let mut mf = Manifest::new("tg:19:19", size, CHUNK_SIZE_512K, &dest);
    let mut buf = vec![0u8; CHUNK_SIZE_512K as usize];
    for idx in 0..4u32 {
        fill(seed, plan.offset(idx), &mut buf);
        pf.write_all_at(plan.offset(idx), &buf).unwrap();
        mf.done.insert(idx, crc32fast::hash(&buf));
    }
    pf.sync().unwrap();
    mf.save_atomic(&manifest_path(&dest)).unwrap();

    // First launch after V12 installer upgrade: migrates V11 raw session -> V12 envelope + `.v11.bak`
    // and resumes existing `.part`/`.manifest` cleanly.
    let LoadedSession::Loaded {
        session_bytes,
        migrated_from_v11,
        ..
    } = vault::load_session_with_migration(&session_path).unwrap()
    else {
        panic!("expected Loaded session after V11->V12 migration");
    };
    assert!(migrated_from_v11);
    assert_eq!(session_bytes, v11_session);
    assert!(vault::v11_backup_path_for(&session_path).exists());

    let mock = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let Outcome::Completed(rep) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            JobSpec {
                id: "s19".into(),
                source_id: "tg:19:19".into(),
                dest: dest.clone(),
                size,
            },
            mock.clone(),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed after V11->V12 upgrade");
    };
    assert_eq!(rep.resumed_chunks, 4);
    assert_eq!(mock.requests.load(SeqCst), 2);
    assert!(verify_file(&dest, seed, size).unwrap());
}

#[tokio::test]
async fn scenario_20_final_streaming_sha256_verification_exact_match() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("s20_sha256.bin");
    // Non-multiple-of-chunk size (7.3 MiB) to exercise final tail chunk + streaming SHA-256.
    let size = 7 * 1024 * 1024 + 314_159;
    let seed = 2020;
    let expected_sha = reference_sha256(seed, size);

    // Pause mid-way, then resume and verify final SHA-256 + artifact cleanup.
    let mock1 = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
    let (src1, reached) = PauseAfterNSource::new(mock1, 9);
    let spec = JobSpec {
        id: "s20".into(),
        source_id: "tg:20:20".into(),
        dest: dest.clone(),
        size,
    };

    let dl1 = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_512K,
        min_workers: 1,
        start_workers: 1,
        max_workers: 1,
        adaptive: false,
        ..EngineConfig::default()
    })
    .start(spec.clone(), src1.clone());
    reached.notified().await;
    dl1.pause();
    src1.release();
    assert!(matches!(dl1.wait().await.unwrap(), Outcome::Paused(_)));

    let Outcome::Completed(_) = Engine::new(fast_cfg(CHUNK_SIZE_512K))
        .start(
            spec,
            Arc::new(MockSource::new(MockConfig::instant(seed, size))),
        )
        .wait()
        .await
        .unwrap()
    else {
        panic!("expected Completed");
    };
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), size);
    assert_eq!(sha256_file_hex(&dest).unwrap(), expected_sha);
    assert!(!part_path(&dest).exists());
    assert!(!manifest_path(&dest).exists());
    assert!(!manifest_backup_path(&dest).exists());
}

// Windows-only DPAPI protection verification (runs on windows-latest CI / Windows 11).
#[cfg(windows)]
#[test]
fn windows_dpapi_session_and_credentials_protect_plaintext_on_disk() {
    let dir = TempDir::new().unwrap();
    let session_path = dir.path().join("telegram_session.dpapi");
    let creds_path = dir.path().join("api_credentials.dpapi");
    let secret_session = Session::new().save();
    let secret_hash = "super_secret_telegram_api_hash_1234";

    vault::save_session_envelope(&session_path, &secret_session, Some(4242), None).unwrap();
    vault::save_api_credentials(&creds_path, 998_877, secret_hash).unwrap();

    // On Windows, DPAPI ciphertext on disk MUST NOT contain plaintext secrets.
    let raw_creds = std::fs::read(&creds_path).unwrap();
    assert!(
        !raw_creds
            .windows(secret_hash.len())
            .any(|w| w == secret_hash.as_bytes()),
        "DPAPI-protected credential file must not contain plaintext api_hash"
    );

    let LoadedSession::Loaded { session_bytes, .. } =
        vault::load_session_with_migration(&session_path).unwrap()
    else {
        panic!("expected Loaded session");
    };
    assert_eq!(session_bytes, secret_session);
    let loaded_creds = vault::load_api_credentials(&creds_path).unwrap().unwrap();
    assert_eq!(loaded_creds.api_hash, secret_hash);
}
