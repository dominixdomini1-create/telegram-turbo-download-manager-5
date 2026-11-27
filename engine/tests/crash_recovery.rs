//! Crash recovery with a REAL process kill: the `turbo-sim` binary is started, hard-killed
//! (SIGKILL / TerminateProcess) while downloading, then restarted. The restart must resume from
//! the manifest and must not re-download recorded chunks.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use turbo_engine::manifest::{manifest_path, part_path, Manifest};
use turbo_engine::mock::verify_file;

const EXE: &str = env!("CARGO_BIN_EXE_turbo-sim");
const SIZE: u64 = 64 * 1024 * 1024;
const SEED: u64 = 5;
const CHUNKS: u64 = SIZE / (512 * 1024);

fn base_args(dest: &Path) -> Vec<String> {
    [
        "download",
        "--dest",
        dest.to_str().unwrap(),
        "--size",
        &SIZE.to_string(),
        "--seed",
        &SEED.to_string(),
        "--workers",
        "4",
        "--manifest-ms",
        "50",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[test]
fn kill_9_mid_download_then_resume_completes_with_correct_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("crash.bin");

    let mut args = base_args(&dest);
    args.extend(["--link-mbps", "16", "--per-conn-mbps", "4"].map(String::from));
    let mut child = Command::new(EXE)
        .args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let start = Instant::now();
    loop {
        if let Ok(Some(m)) = Manifest::load(&manifest_path(&dest)) {
            if m.done.len() >= 20 {
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "download never made progress"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    child.kill().unwrap(); // hard kill: no destructors, no graceful shutdown
    child.wait().unwrap();

    assert!(
        !dest.exists(),
        "an interrupted download must not look finished"
    );
    assert!(part_path(&dest).exists());
    let recorded = Manifest::load(&manifest_path(&dest))
        .unwrap()
        .expect("manifest survives the crash")
        .done
        .len() as u64;
    assert!(recorded >= 20 && recorded < CHUNKS, "recorded={recorded}");

    let mut args = base_args(&dest);
    args.extend(["--link-mbps", "200"].map(String::from));
    let out = Command::new(EXE).args(&args).output().unwrap();
    assert!(
        out.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();

    assert_eq!(
        rep["corrupted_chunks"], 0,
        "chunks are synced before they are recorded"
    );
    assert_eq!(rep["resumed_chunks"].as_u64().unwrap(), recorded);
    assert_eq!(
        rep["requests"].as_u64().unwrap(),
        CHUNKS - recorded,
        "only the missing chunks were requested"
    );
    assert!(
        verify_file(&dest, SEED, SIZE).unwrap(),
        "final file is byte-exact"
    );
    assert!(!part_path(&dest).exists() && !manifest_path(&dest).exists());
}

#[test]
fn repeated_crashes_still_converge() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("multi.bin");
    for round in 0..3 {
        let mut args = base_args(&dest);
        args.extend(["--link-mbps", "24", "--per-conn-mbps", "6"].map(String::from));
        let mut child = Command::new(EXE)
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let target = 12 * (round + 1);
        let start = Instant::now();
        loop {
            let n = Manifest::load(&manifest_path(&dest))
                .ok()
                .flatten()
                .map_or(0, |m| m.done.len());
            if n >= target || start.elapsed() > Duration::from_secs(30) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let out = Command::new(EXE).args(base_args(&dest)).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(verify_file(&dest, SEED, SIZE).unwrap());
}
