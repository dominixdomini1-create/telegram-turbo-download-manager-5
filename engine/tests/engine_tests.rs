//! Integration tests: the real engine against the simulated source (see `mock.rs`).

use std::io;
use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use std::time::{Duration, Instant};

use turbo_engine::engine::{Engine, EngineConfig, JobSpec, Outcome, Report};
use turbo_engine::error::{DiskKind, EngineError};
use turbo_engine::manifest::{manifest_path, part_path, Manifest};
use turbo_engine::mock::{verify_file, MockConfig, MockSource};
use turbo_engine::partfile::{PartFile, PartOpener, StdPartFile};
use turbo_engine::queue::{DownloadQueue, JobStatus, QueueConfig};
use turbo_engine::source::FetchError;

const MIB: u64 = 1024 * 1024;
const CHUNK: u64 = 512 * 1024;

fn spec(dir: &Path, name: &str, size: u64) -> JobSpec {
    JobSpec {
        id: name.into(),
        source_id: format!("test:{name}"),
        dest: dir.join(name),
        size,
    }
}

fn cfg(workers: usize) -> EngineConfig {
    EngineConfig {
        retry_base: Duration::from_millis(5),
        manifest_interval: Duration::from_millis(20),
        progress_interval: Duration::from_millis(50),
        ..EngineConfig::fixed_workers(workers)
    }
}

fn completed(r: Result<Outcome, EngineError>) -> Report {
    match r {
        Ok(Outcome::Completed(rep)) => rep,
        other => panic!("expected Completed, got {other:?}"),
    }
}

fn instant_source(seed: u64, size: u64) -> Arc<MockSource> {
    Arc::new(MockSource::new(MockConfig::instant(seed, size)))
}

fn throttled(seed: u64, size: u64, per_conn_mbps: f64) -> Arc<MockSource> {
    Arc::new(MockSource::new(MockConfig {
        per_conn_bps: Some((per_conn_mbps * 1e6) as u64),
        ..MockConfig::instant(seed, size)
    }))
}

async fn wait_for_progress(dl: &turbo_engine::engine::Download, min_bytes: u64) {
    let start = Instant::now();
    while dl.progress().done_bytes < min_bytes {
        assert!(start.elapsed() < Duration::from_secs(20), "no progress");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/* ---------------------------------------------------------------- basic */

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_and_verifies_file_without_redundant_requests() {
    let dir = tempfile::tempdir().unwrap();
    let size = 5 * MIB + 12345;
    let src = instant_source(11, size);
    let sp = spec(dir.path(), "a.bin", size);
    let rep = completed(
        Engine::new(cfg(4))
            .start(sp.clone(), src.clone())
            .wait()
            .await,
    );
    assert!(verify_file(&sp.dest, 11, size).unwrap());
    assert!(
        !part_path(&sp.dest).exists() && !manifest_path(&sp.dest).exists(),
        "temp files must be gone"
    );
    let chunks = size.div_ceil(CHUNK);
    assert_eq!(rep.requests, chunks, "each chunk requested exactly once");
    assert_eq!(src.distinct_chunks_requested() as u64, chunks);
    assert_eq!(
        src.invalid_requests.load(SeqCst),
        0,
        "all requests obey Telegram offset/limit rules"
    );
    assert_eq!(rep.bytes_this_run, size);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn zero_byte_and_tiny_files() {
    let dir = tempfile::tempdir().unwrap();
    for (name, size) in [
        ("zero.bin", 0u64),
        ("one.bin", 1),
        ("edge.bin", CHUNK),
        ("edge2.bin", CHUNK + 1),
    ] {
        let sp = spec(dir.path(), name, size);
        completed(
            Engine::new(cfg(3))
                .start(sp.clone(), instant_source(2, size))
                .wait()
                .await,
        );
        assert!(verify_file(&sp.dest, 2, size).unwrap(), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallelism_is_real_and_bounded_by_worker_count() {
    for workers in [1usize, 3, 6] {
        let dir = tempfile::tempdir().unwrap();
        let size = 12 * MIB;
        let src = Arc::new(MockSource::new(MockConfig {
            latency: Duration::from_millis(20),
            ..MockConfig::instant(3, size)
        }));
        completed(
            Engine::new(cfg(workers))
                .start(spec(dir.path(), "p.bin", size), src.clone())
                .wait()
                .await,
        );
        let peak = src.max_in_flight.load(SeqCst);
        assert!(peak <= workers, "peak {peak} > workers {workers}");
        assert!(
            peak >= workers.min(2),
            "expected real parallelism, peak {peak}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_download_is_faster_than_single_connection() {
    let size = 8 * MIB;
    let mut times = vec![];
    for workers in [1usize, 4] {
        let dir = tempfile::tempdir().unwrap();
        let src = throttled(4, size, 4.0); // 4 MB/s per connection
        let t = Instant::now();
        completed(
            Engine::new(cfg(workers))
                .start(spec(dir.path(), "s.bin", size), src)
                .wait()
                .await,
        );
        times.push(t.elapsed());
    }
    assert!(
        times[1] * 2 < times[0],
        "1 worker {:?} vs 4 workers {:?}",
        times[0],
        times[1]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refuses_to_overwrite_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let sp = spec(dir.path(), "x.bin", MIB);
    std::fs::write(&sp.dest, b"precious").unwrap();
    let r = Engine::new(cfg(2))
        .start(sp.clone(), instant_source(1, MIB))
        .wait()
        .await;
    assert!(matches!(r, Err(EngineError::DestinationExists(_))));
    assert_eq!(std::fs::read(&sp.dest).unwrap(), b"precious");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejects_invalid_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let bad = EngineConfig {
        chunk_size: 3000,
        ..cfg(2)
    };
    let r = Engine::new(bad)
        .start(spec(dir.path(), "c.bin", MIB), instant_source(1, MIB))
        .wait()
        .await;
    assert!(matches!(r, Err(EngineError::Config(_))));
    let bad = EngineConfig {
        max_workers: 1000,
        start_workers: 2,
        ..EngineConfig::default()
    };
    let r = Engine::new(bad)
        .start(spec(dir.path(), "c2.bin", MIB), instant_source(1, MIB))
        .wait()
        .await;
    assert!(matches!(r, Err(EngineError::Config(_))));
}

/* ------------------------------------------------------- retry / flood / DC */

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_errors_are_retried() {
    let dir = tempfile::tempdir().unwrap();
    let size = 4 * MIB;
    let src = instant_source(5, size);
    src.push_error(FetchError::Transient("connection reset".into()), 6);
    let sp = spec(dir.path(), "r.bin", size);
    let rep = completed(Engine::new(cfg(4)).start(sp.clone(), src).wait().await);
    assert_eq!(rep.retries, 6);
    assert_eq!(rep.failures, 6);
    assert!(verify_file(&sp.dest, 5, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flood_wait_pauses_all_workers_for_server_time_and_preserves_queue() {
    let dir = tempfile::tempdir().unwrap();
    let size = 6 * MIB;
    let src = instant_source(6, size);
    src.push_error(FetchError::FloodWait { seconds: 1 }, 1);
    let sp = spec(dir.path(), "f.bin", size);
    let t = Instant::now();
    let rep = completed(
        Engine::new(cfg(4))
            .start(sp.clone(), src.clone())
            .wait()
            .await,
    );
    assert!(
        t.elapsed() >= Duration::from_millis(1000),
        "waited only {:?}",
        t.elapsed()
    );
    assert_eq!(rep.floods, 1);
    let chunks = size.div_ceil(CHUNK);
    assert_eq!(
        rep.requests,
        chunks + 1,
        "exactly one wasted request: no hammering during the wait"
    );
    // The 1 s pause is visible as one large gap in request timestamps.
    let mut ts = src.timestamps.lock().unwrap().clone();
    ts.sort();
    let max_gap = ts.windows(2).map(|w| w[1] - w[0]).max().unwrap();
    assert!(max_gap >= Duration::from_millis(900), "max gap {max_gap:?}");
    assert!(verify_file(&sp.dest, 6, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flood_wait_beyond_limit_stops_job_but_keeps_state() {
    let dir = tempfile::tempdir().unwrap();
    let src = instant_source(7, 4 * MIB);
    src.push_error(FetchError::FloodWait { seconds: 7200 }, 1);
    let sp = spec(dir.path(), "ff.bin", 4 * MIB);
    let c = EngineConfig {
        max_flood_wait: Duration::from_secs(60),
        ..cfg(2)
    };
    let r = Engine::new(c).start(sp.clone(), src).wait().await;
    assert!(
        matches!(r, Err(EngineError::FloodWaitTooLong { seconds: 7200 })),
        "{r:?}"
    );
    assert!(part_path(&sp.dest).exists() && manifest_path(&sp.dest).exists());
    assert!(!sp.dest.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn file_migrate_authorizes_dc_once_across_many_workers() {
    let dir = tempfile::tempdir().unwrap();
    let size = 8 * MIB;
    let src = Arc::new(MockSource::new(MockConfig {
        file_dc: Some(4),
        latency: Duration::from_millis(5),
        ..MockConfig::instant(8, size)
    }));
    let sp = spec(dir.path(), "dc.bin", size);
    let rep = completed(
        Engine::new(cfg(8))
            .start(sp.clone(), src.clone())
            .wait()
            .await,
    );
    assert_eq!(
        src.ensure_dc_calls.load(SeqCst),
        1,
        "authorization must be imported exactly once"
    );
    assert_eq!(rep.migrations, 1);
    assert!(rep.dc_stats.get(&4).is_some_and(|s| s.requests > 0));
    assert!(verify_file(&sp.dest, 8, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cdn_redirect_is_reported_not_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let src = instant_source(9, 4 * MIB);
    src.cdn.store(true, SeqCst);
    let sp = spec(dir.path(), "cdn.bin", 4 * MIB);
    let r = Engine::new(cfg(4)).start(sp.clone(), src).wait().await;
    assert!(matches!(r, Err(EngineError::CdnUnsupported)), "{r:?}");
    assert!(!sp.dest.exists(), "no (corrupt) final file may exist");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_session_stops_immediately_without_request_storm() {
    let dir = tempfile::tempdir().unwrap();
    let src = instant_source(10, 16 * MIB);
    src.invalid_session.store(true, SeqCst);
    let r = Engine::new(cfg(4))
        .start(spec(dir.path(), "inv.bin", 16 * MIB), src.clone())
        .wait()
        .await;
    assert!(matches!(r, Err(EngineError::AuthInvalid)), "{r:?}");
    assert!(
        src.requests.load(SeqCst) <= 4,
        "requests: {}",
        src.requests.load(SeqCst)
    );
    assert_eq!(EngineError::AuthInvalid.code(), "auth_invalid");
}

/* ------------------------------------------------------------- network loss */

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn survives_temporary_network_loss() {
    let dir = tempfile::tempdir().unwrap();
    let size = 8 * MIB;
    let src = throttled(12, size, 4.0);
    let sp = spec(dir.path(), "net.bin", size);
    let c = EngineConfig {
        max_retries: 12,
        ..cfg(2)
    };
    let dl = Engine::new(c).start(sp.clone(), src.clone());
    tokio::time::sleep(Duration::from_millis(300)).await;
    src.offline.store(true, SeqCst);
    tokio::time::sleep(Duration::from_millis(400)).await;
    src.offline.store(false, SeqCst);
    let rep = completed(dl.wait().await);
    assert!(rep.retries > 0, "outage should have caused retries");
    assert!(verify_file(&sp.dest, 12, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn permanent_outage_fails_chunks_keeps_progress_then_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let size = 4 * MIB;
    let sp = spec(dir.path(), "out.bin", size);
    let src = instant_source(13, size);
    src.offline.store(true, SeqCst);
    let c = EngineConfig {
        max_retries: 2,
        retry_base: Duration::from_millis(1),
        ..cfg(2)
    };
    let r = Engine::new(c).start(sp.clone(), src.clone()).wait().await;
    assert!(
        matches!(r, Err(EngineError::Incomplete { failed }) if failed > 0),
        "{r:?}"
    );
    assert!(!sp.dest.exists());
    assert!(manifest_path(&sp.dest).exists());
    // Network returns: the same job completes.
    src.offline.store(false, SeqCst);
    completed(Engine::new(cfg(2)).start(sp.clone(), src).wait().await);
    assert!(verify_file(&sp.dest, 13, size).unwrap());
}

/* --------------------------------------------------------------- disk faults */

struct FullAfter {
    inner: StdPartFile,
    budget: u64,
    kind: io::ErrorKind,
}
impl PartFile for FullAfter {
    fn write_all_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()> {
        if buf.len() as u64 > self.budget {
            return Err(io::Error::from(self.kind));
        }
        self.budget -= buf.len() as u64;
        self.inner.write_all_at(off, buf)
    }
    fn read_exact_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        self.inner.read_exact_at(off, buf)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.inner.sync()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disk_full_is_reported_and_download_resumes_after_space_is_freed() {
    let dir = tempfile::tempdir().unwrap();
    let size = 8 * MIB;
    let sp = spec(dir.path(), "full.bin", size);
    let opener: PartOpener = Arc::new(|p, s, fresh| {
        Ok(Box::new(FullAfter {
            inner: StdPartFile::open(p, s, fresh)?,
            budget: 5 * CHUNK,
            kind: io::ErrorKind::StorageFull,
        }) as Box<dyn PartFile>)
    });
    let c = EngineConfig {
        manifest_interval: Duration::ZERO,
        ..cfg(2)
    };
    let r = Engine::new(c.clone())
        .with_opener(opener)
        .start(sp.clone(), instant_source(14, size))
        .wait()
        .await;
    match &r {
        Err(
            e @ EngineError::Disk {
                kind: DiskKind::Full,
                ..
            },
        ) => {
            assert_eq!(e.code(), "disk_full");
            assert!(e.user_message().contains("disk is full"));
        }
        other => panic!("expected disk full, got {other:?}"),
    }
    assert!(!sp.dest.exists());
    let saved = Manifest::load(&manifest_path(&sp.dest))
        .unwrap()
        .unwrap()
        .done
        .len();
    assert!(saved >= 4, "synced chunks must be kept, got {saved}");
    let rep = completed(
        Engine::new(c)
            .start(sp.clone(), instant_source(14, size))
            .wait()
            .await,
    );
    assert_eq!(rep.resumed_chunks as usize, saved);
    assert!(verify_file(&sp.dest, 14, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn permission_denied_is_reported_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let sp = spec(dir.path(), "perm.bin", MIB);
    let opener: PartOpener =
        Arc::new(|_, _, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)));
    let r = Engine::new(cfg(2))
        .with_opener(opener)
        .start(sp.clone(), instant_source(1, MIB))
        .wait()
        .await;
    match r {
        Err(
            e @ EngineError::Disk {
                kind: DiskKind::PermissionDenied,
                ..
            },
        ) => assert_eq!(e.code(), "permission_denied"),
        other => panic!("{other:?}"),
    }
    assert!(!sp.dest.exists());
}

/* ------------------------------------------------ pause / resume / cancel */

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_persists_state_and_resume_downloads_only_the_remainder() {
    let dir = tempfile::tempdir().unwrap();
    let size = 16 * MIB;
    let sp = spec(dir.path(), "pr.bin", size);
    let src = throttled(15, size, 4.0);
    let dl = Engine::new(cfg(4)).start(sp.clone(), src);
    wait_for_progress(&dl, 2 * MIB).await;
    dl.pause();
    let rep = match dl.wait().await {
        Ok(Outcome::Paused(r)) => r,
        other => panic!("expected Paused, got {other:?}"),
    };
    assert!(!sp.dest.exists(), "paused file must not be finalized");
    let m = Manifest::load(&manifest_path(&sp.dest))
        .unwrap()
        .expect("manifest");
    let done = m.done.len();
    assert!(done > 0 && (done as u64) < size / CHUNK, "done={done}");
    assert_eq!(
        rep.bytes_this_run / CHUNK,
        done as u64,
        "everything fetched before pausing was persisted"
    );

    let src2 = instant_source(15, size);
    let rep2 = completed(
        Engine::new(cfg(4))
            .start(sp.clone(), src2.clone())
            .wait()
            .await,
    );
    assert_eq!(rep2.resumed_chunks as usize, done);
    assert_eq!(
        src2.distinct_chunks_requested() as u64,
        size / CHUNK - done as u64,
        "resume must not re-download"
    );
    assert!(verify_file(&sp.dest, 15, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn corrupted_chunk_on_disk_is_detected_and_refetched() {
    let dir = tempfile::tempdir().unwrap();
    let size = 8 * MIB;
    let sp = spec(dir.path(), "cor.bin", size);
    let dl = Engine::new(cfg(4)).start(sp.clone(), throttled(16, size, 4.0));
    wait_for_progress(&dl, 2 * MIB).await;
    dl.pause();
    assert!(matches!(dl.wait().await, Ok(Outcome::Paused(_))));
    // Flip bytes inside chunk 0 (always among the first handed out and therefore recorded).
    {
        let mut f = StdPartFile::open(&part_path(&sp.dest), size, false).unwrap();
        f.write_all_at(1000, &[0xAA; 64]).unwrap();
    }
    let src2 = instant_source(16, size);
    let rep = completed(
        Engine::new(cfg(4))
            .start(sp.clone(), src2.clone())
            .wait()
            .await,
    );
    assert_eq!(rep.corrupted_chunks, 1);
    assert_eq!(
        src2.requests_for(0),
        1,
        "the corrupted chunk was downloaded again"
    );
    assert!(verify_file(&sp.dest, 16, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manifest_for_a_different_source_is_never_reused() {
    let dir = tempfile::tempdir().unwrap();
    let size = 4 * MIB;
    let sp = spec(dir.path(), "id.bin", size);
    let dl = Engine::new(cfg(2)).start(sp.clone(), throttled(17, size, 2.0));
    wait_for_progress(&dl, MIB).await;
    dl.pause();
    let _ = dl.wait().await;
    let mut other = sp.clone();
    other.source_id = "test:someone-elses-file".into();
    let src2 = instant_source(18, size);
    let rep = completed(Engine::new(cfg(2)).start(other, src2.clone()).wait().await);
    assert_eq!(rep.resumed_chunks, 0);
    assert!(verify_file(&sp.dest, 18, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_removes_temporary_files() {
    let dir = tempfile::tempdir().unwrap();
    let size = 16 * MIB;
    let sp = spec(dir.path(), "can.bin", size);
    let dl = Engine::new(cfg(4)).start(sp.clone(), throttled(19, size, 1.0));
    wait_for_progress(&dl, MIB / 2).await;
    let t = Instant::now();
    dl.cancel();
    assert!(matches!(dl.wait().await, Ok(Outcome::Cancelled)));
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "cancel must be prompt"
    );
    assert!(
        !sp.dest.exists() && !part_path(&sp.dest).exists() && !manifest_path(&sp.dest).exists()
    );
}

/* ------------------------------------------------------------------ queue */

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_limits_simultaneous_downloads_and_completes_all() {
    let dir = tempfile::tempdir().unwrap();
    let q = DownloadQueue::new(
        Engine::new(EngineConfig {
            max_workers: 4,
            start_workers: 2,
            adaptive: false,
            ..cfg(2)
        }),
        QueueConfig {
            max_concurrent: 2,
            global_workers: 8,
        },
    );
    let size = 2 * MIB;
    let mut ids = vec![];
    for i in 0..6u64 {
        let src = Arc::new(MockSource::new(MockConfig {
            latency: Duration::from_millis(15),
            ..MockConfig::instant(100 + i, size)
        }));
        ids.push(q.add(spec(dir.path(), &format!("q{i}.bin"), size), src));
    }
    for (i, id) in ids.iter().enumerate() {
        let st = q.wait(id).await.unwrap();
        assert!(matches!(st, JobStatus::Completed { .. }), "{st:?}");
        assert!(verify_file(&dir.path().join(format!("q{i}.bin")), 100 + i as u64, size).unwrap());
    }
    assert!(q.peak_running() <= 2, "peak {}", q.peak_running());
    assert!(q.peak_running() >= 2, "should actually run two at once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_pause_resume_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let q = DownloadQueue::new(
        Engine::new(cfg(2)),
        QueueConfig {
            max_concurrent: 2,
            global_workers: 4,
        },
    );
    let size = 8 * MIB;
    let id = q.add(spec(dir.path(), "qp.bin", size), throttled(21, size, 2.0));
    let start = Instant::now();
    while q.progress(&id).map_or(true, |p| p.done_bytes < MIB) {
        assert!(start.elapsed() < Duration::from_secs(15));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    q.pause(&id);
    assert_eq!(q.wait(&id).await.unwrap(), JobStatus::Paused);
    assert!(q.resume(&id));
    // The re-queued job continues from its manifest; swap in a fast source is not possible, so wait.
    let st = q.wait(&id).await.unwrap();
    assert!(matches!(st, JobStatus::Completed { .. }), "{st:?}");
    assert!(verify_file(&dir.path().join("qp.bin"), 21, size).unwrap());

    let id2 = q.add(spec(dir.path(), "qc.bin", size), throttled(22, size, 1.0));
    tokio::time::sleep(Duration::from_millis(200)).await;
    q.cancel(&id2);
    assert_eq!(q.wait(&id2).await.unwrap(), JobStatus::Cancelled);
    assert!(!dir.path().join("qc.bin").exists());
}

/* ------------------------------------------------------- large & adaptive */

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn large_file_128_mib_with_bounded_memory_setup() {
    let dir = tempfile::tempdir().unwrap();
    let size = 128 * MIB + 777;
    let sp = spec(dir.path(), "big.bin", size);
    let c = EngineConfig {
        manifest_interval: Duration::from_millis(250),
        ..cfg(8)
    };
    let rep = completed(
        Engine::new(c)
            .start(sp.clone(), instant_source(23, size))
            .wait()
            .await,
    );
    assert!(verify_file(&sp.dest, 23, size).unwrap());
    assert_eq!(rep.requests, size.div_ceil(CHUNK));
    assert!(
        rep.per_worker_bytes.iter().filter(|&&b| b > 0).count() >= 2,
        "work was shared between workers"
    );
    assert_eq!(rep.per_worker_bytes.iter().sum::<u64>(), size);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adaptive_controller_ramps_up_on_a_per_connection_limited_link() {
    let dir = tempfile::tempdir().unwrap();
    let size = 48 * MIB;
    // 2 MB/s per connection (a 512 KiB chunk takes ~260 ms), 16 MB/s shared link => 8 workers saturate it.
    let src = Arc::new(MockSource::new(MockConfig {
        per_conn_bps: Some(2_000_000),
        link_bps: Some(16_000_000),
        ..MockConfig::instant(24, size)
    }));
    // Epochs must span several chunk round-trips, otherwise throughput samples are too quantized.
    let c = EngineConfig {
        adaptive: true,
        min_workers: 1,
        start_workers: 2,
        max_workers: 12,
        manifest_interval: Duration::from_millis(250),
        adapt_interval: Duration::from_millis(1500),
        progress_interval: Duration::from_millis(100),
        ..cfg(2)
    };
    let sp = spec(dir.path(), "ad.bin", size);
    let t = Instant::now();
    let rep = completed(Engine::new(c).start(sp.clone(), src.clone()).wait().await);
    eprintln!(
        "adaptive: {:?}, final={}, recommended={}, peak_in_flight={}, avg={:.1} MB/s",
        t.elapsed(),
        rep.final_workers,
        rep.recommended_workers,
        src.max_in_flight.load(SeqCst),
        rep.avg_bps / 1e6
    );
    // 2 workers alone would need ~12 s at 4 MB/s; ramping toward the 16 MB/s link is far quicker.
    assert!(
        t.elapsed() < Duration::from_secs(10),
        "took {:?}",
        t.elapsed()
    );
    assert!(
        rep.final_workers >= 4,
        "final workers {}",
        rep.final_workers
    );
    assert!(src.max_in_flight.load(SeqCst) > 4);
    assert!(verify_file(&sp.dest, 24, size).unwrap());
}

/// Regression: workers parked by the controller must exit when the queue drains, even if the
/// worker target never changes again (this used to hang the job after the last byte).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parked_workers_do_not_hang_job_completion() {
    let dir = tempfile::tempdir().unwrap();
    let size = 8 * MIB;
    let src = Arc::new(MockSource::new(MockConfig {
        latency: Duration::from_millis(5),
        ..MockConfig::instant(25, size)
    }));
    let c = EngineConfig {
        adaptive: true,
        min_workers: 1,
        start_workers: 2,
        max_workers: 8,
        adapt_interval: Duration::from_secs(600), // target never changes
        ..cfg(2)
    };
    let sp = spec(dir.path(), "park.bin", size);
    let r = tokio::time::timeout(
        Duration::from_secs(10),
        Engine::new(c).start(sp.clone(), src).wait(),
    )
    .await;
    completed(r.expect("job hung with parked workers"));
    assert!(verify_file(&sp.dest, 25, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn downloads_verify_exact_bytes_across_256k_512k_and_1m_chunk_sizes() {
    use turbo_engine::chunk::{CHUNK_SIZE_1M, CHUNK_SIZE_256K, CHUNK_SIZE_512K};

    let dir = tempfile::tempdir().unwrap();
    let test_sizes: [u64; 4] = [0, 777, 2 * MIB, 3 * MIB + 19_321];
    for (ci, chunk_size) in [CHUNK_SIZE_256K, CHUNK_SIZE_512K, CHUNK_SIZE_1M]
        .into_iter()
        .enumerate()
    {
        for (si, &size) in test_sizes.iter().enumerate() {
            let seed = 100 + (ci as u64) * 10 + (si as u64);
            let src = Arc::new(MockSource::new(MockConfig::instant(seed, size)));
            let c = EngineConfig {
                chunk_size,
                ..cfg(4)
            };
            let name = format!("chunk_{chunk_size}_{size}.bin");
            let sp = spec(dir.path(), &name, size);
            let rep = completed(Engine::new(c).start(sp.clone(), src).wait().await);
            assert_eq!(rep.total_bytes, size);
            assert!(verify_file(&sp.dest, seed, size).unwrap());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changing_global_chunk_size_keeps_resumed_task_safe_and_applies_to_new_tasks() {
    use turbo_engine::chunk::{CHUNK_SIZE_1M, CHUNK_SIZE_512K};
    use turbo_engine::queue::{DownloadQueue, JobStatus, QueueConfig};

    let dir = tempfile::tempdir().unwrap();
    let size = 16 * MIB + 4_096;
    let src1 = Arc::new(MockSource::new(MockConfig {
        latency: Duration::from_millis(80),
        ..MockConfig::instant(71, size)
    }));
    let sp1 = spec(dir.path(), "resume_safe.bin", size);

    let mut base_cfg = cfg(2);
    base_cfg.chunk_size = CHUNK_SIZE_512K;
    base_cfg.manifest_interval = Duration::ZERO;
    base_cfg.per_job_worker_cap = Some(2);
    let queue = DownloadQueue::new(
        Engine::new(base_cfg.clone()),
        QueueConfig {
            max_concurrent: 2,
            global_workers: 6,
        },
    );

    let id1 = queue.add_with_chunk_size(sp1.clone(), src1.clone(), Some(CHUNK_SIZE_512K));
    assert_eq!(queue.job_chunk_size(&id1), Some(CHUNK_SIZE_512K));

    // Wait until at least 1 chunk is durably persisted in the manifest, then pause.
    let mpath1 = manifest_path(&sp1.dest);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(m)) = Manifest::load(&mpath1) {
            if !m.done.is_empty() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    queue.pause(&id1);
    let paused = queue.wait(&id1).await.unwrap();
    assert!(
        matches!(paused, JobStatus::Paused),
        "expected JobStatus::Paused, got {paused:?}"
    );
    let saved_manifest = Manifest::load(&mpath1).unwrap().expect("manifest exists");
    assert_eq!(saved_manifest.chunk_size, CHUNK_SIZE_512K);
    assert!(!saved_manifest.done.is_empty());

    // Change global chunk size setting to 1 MiB for NEW downloads.
    let mut new_cfg = base_cfg.clone();
    new_cfg.chunk_size = CHUNK_SIZE_1M;
    queue.update_engine_config(new_cfg);

    // Enqueue a brand-new download: it must inherit 1 MiB.
    let src2 = Arc::new(MockSource::new(MockConfig::instant(72, 4 * MIB)));
    let sp2 = spec(dir.path(), "new_1m.bin", 4 * MIB);
    let id2 = queue.add(sp2.clone(), src2);
    assert_eq!(queue.job_chunk_size(&id2), Some(CHUNK_SIZE_1M));

    // Resume the paused task: it must retain its original 512 KiB chunk size and finish cleanly.
    assert!(queue.resume(&id1));
    assert_eq!(queue.job_chunk_size(&id1), Some(CHUNK_SIZE_512K));

    let st1 = queue.wait(&id1).await.unwrap();
    let st2 = queue.wait(&id2).await.unwrap();
    assert!(matches!(st1, JobStatus::Completed { .. }), "st1={st1:?}");
    assert!(matches!(st2, JobStatus::Completed { .. }), "st2={st2:?}");
    assert!(verify_file(&sp1.dest, 71, size).unwrap());
    assert!(verify_file(&sp2.dest, 72, 4 * MIB).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resuming_existing_manifest_with_mismatched_chunk_size_returns_manifest_error() {
    use turbo_engine::chunk::{CHUNK_SIZE_1M, CHUNK_SIZE_512K};

    let dir = tempfile::tempdir().unwrap();
    let size = 16 * MIB;
    let src_slow = Arc::new(MockSource::new(MockConfig {
        latency: Duration::from_millis(80),
        ..MockConfig::instant(88, size)
    }));
    let sp = spec(dir.path(), "mismatch.bin", size);

    // Run at 512 KiB (32 chunks, ~1.28s total at 2 workers * 80ms) and flush each chunk
    // immediately so pausing after the first persisted chunk always stops mid-download.
    let dl = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_512K,
        manifest_interval: Duration::ZERO,
        ..cfg(2)
    })
    .start(sp.clone(), src_slow);
    let mpath = manifest_path(&sp.dest);
    let ppath = part_path(&sp.dest);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(m)) = Manifest::load(&mpath) {
            if !m.done.is_empty() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    dl.pause();
    let out = dl.wait().await.unwrap();
    assert!(
        matches!(out, Outcome::Paused(_)),
        "expected Outcome::Paused, got {out:?}"
    );
    assert!(!sp.dest.exists(), "paused file must not be finalized");

    let saved_manifest_bytes = std::fs::read(&mpath).unwrap();
    let saved_manifest = Manifest::load(&mpath).unwrap().expect("manifest exists");
    let saved_done = saved_manifest.done.len();
    assert_eq!(saved_manifest.chunk_size, CHUNK_SIZE_512K);
    assert!(
        saved_done > 0 && (saved_done as u64) < size / CHUNK_SIZE_512K,
        "expected partial manifest, got done={saved_done}"
    );
    assert_eq!(std::fs::metadata(&ppath).unwrap().len(), size);

    // 1. Direct Engine resume with 1 MiB must fail explicitly with EngineError::Manifest.
    let mismatch_res = Engine::new(EngineConfig {
        chunk_size: CHUNK_SIZE_1M,
        ..cfg(2)
    })
    .start(sp.clone(), instant_source(88, size))
    .wait()
    .await;
    let err = match mismatch_res {
        Err(e) => e,
        Ok(other) => panic!("expected EngineError::Manifest, got Ok({other:?})"),
    };
    assert_eq!(err.code(), "manifest");
    let msg = err.user_message();
    assert!(
        msg.contains(&CHUNK_SIZE_512K.to_string()) && msg.contains(&CHUNK_SIZE_1M.to_string()),
        "manifest error message must explain both chunk sizes: {msg}"
    );

    // 2. Through DownloadQueue, a mismatched chunk size must surface JobStatus::Failed { code: "manifest" }.
    let queue = DownloadQueue::new(
        Engine::new(EngineConfig {
            chunk_size: CHUNK_SIZE_1M,
            ..cfg(2)
        }),
        QueueConfig {
            max_concurrent: 2,
            global_workers: 4,
        },
    );
    let qid = queue.add_with_chunk_size(sp.clone(), instant_source(88, size), Some(CHUNK_SIZE_1M));
    let qstatus = queue.wait(&qid).await.unwrap();
    match qstatus {
        JobStatus::Failed { code, message } => {
            assert_eq!(code, "manifest");
            assert!(
                message.contains(&CHUNK_SIZE_512K.to_string())
                    && message.contains(&CHUNK_SIZE_1M.to_string()),
                "queue failure message must preserve mismatch details: {message}"
            );
        }
        other => panic!("expected JobStatus::Failed(manifest), got {other:?}"),
    }

    // 3. Original manifest and partial file must remain untouched and destination unfinalized.
    assert!(!sp.dest.exists());
    assert!(mpath.exists());
    assert!(ppath.exists());
    assert_eq!(
        std::fs::read(&mpath).unwrap(),
        saved_manifest_bytes,
        "manifest bytes must remain intact after rejected mismatched resume"
    );
    assert_eq!(std::fs::metadata(&ppath).unwrap().len(), size);

    // 4. Resuming with the original 512 KiB chunk size must succeed and reuse saved chunks.
    let src_resume = instant_source(88, size);
    let rep = completed(
        Engine::new(EngineConfig {
            chunk_size: CHUNK_SIZE_512K,
            ..cfg(4)
        })
        .start(sp.clone(), src_resume.clone())
        .wait()
        .await,
    );
    assert_eq!(rep.resumed_chunks as usize, saved_done);
    assert_eq!(
        src_resume.distinct_chunks_requested() as u64,
        size / CHUNK_SIZE_512K - saved_done as u64,
        "valid resume must not re-download preserved chunks"
    );
    assert!(verify_file(&sp.dest, 88, size).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fixed_worker_cap_respects_per_job_limit_and_global_budget() {
    use turbo_engine::queue::{DownloadQueue, JobStatus, QueueConfig};

    let dir = tempfile::tempdir().unwrap();
    let size = 8 * MIB;
    let src = Arc::new(MockSource::new(MockConfig {
        latency: Duration::from_millis(15),
        ..MockConfig::instant(91, size)
    }));

    // Global budget is 12, but fixed worker cap per file is 4.
    let fixed_cfg = EngineConfig {
        adaptive: false,
        start_workers: 4,
        min_workers: 1,
        max_workers: 4,
        per_job_worker_cap: Some(4),
        progress_interval: Duration::from_millis(20),
        ..cfg(4)
    };
    let queue = DownloadQueue::new(
        Engine::new(fixed_cfg),
        QueueConfig {
            max_concurrent: 3,
            global_workers: 12,
        },
    );
    let sp = spec(dir.path(), "fixed_cap.bin", size);
    let id = queue.add(sp.clone(), src.clone());
    let st = queue.wait(&id).await.unwrap();
    assert!(matches!(st, JobStatus::Completed { .. }));
    assert!(
        src.max_in_flight.load(SeqCst) <= 4,
        "Fixed mode exceeded per_job_worker_cap=4: saw {}",
        src.max_in_flight.load(SeqCst)
    );
    assert!(verify_file(&sp.dest, 91, size).unwrap());
}
