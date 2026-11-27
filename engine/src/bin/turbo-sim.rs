//! `turbo-sim`: runs the real engine against the SIMULATED source.
//!
//!   turbo-sim download --dest P --size N --seed S [--workers W | --adaptive MAX] [--link-mbps X]
//!                      [--per-conn-mbps Y] [--latency-ms L] [--manifest-ms M]   (prints JSON report)
//!   turbo-sim verify   --path P --size N --seed S
//!   turbo-sim bench    [--sizes-mb 100,500] [--workers 2,4,8,12,16] [--link-mbps 14] [--per-conn-mbps 2]
//!                      [--latency-ms 60] [--out FILE]                           (prints Markdown)
//!
//! Results are SIMULATED and say nothing about real Telegram throughput.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use turbo_engine::engine::{Engine, EngineConfig, JobSpec, Outcome};
use turbo_engine::mock::{verify_file, MockConfig, MockSource};

fn args() -> (String, HashMap<String, String>) {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().unwrap_or_default();
    let mut m = HashMap::new();
    while let Some(k) = it.next() {
        if let Some(k) = k.strip_prefix("--") {
            m.insert(k.to_string(), it.next().unwrap_or_default());
        }
    }
    (cmd, m)
}

fn num<T: std::str::FromStr>(m: &HashMap<String, String>, k: &str, d: T) -> T {
    m.get(k).and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn mock_cfg(m: &HashMap<String, String>, seed: u64, size: u64) -> MockConfig {
    MockConfig {
        seed,
        size,
        latency: Duration::from_millis(num(m, "latency-ms", 0u64)),
        per_conn_bps: m
            .get("per-conn-mbps")
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| (v * 1e6) as u64),
        link_bps: m
            .get("link-mbps")
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| (v * 1e6) as u64),
        file_dc: None,
    }
}

#[tokio::main]
async fn main() {
    let (cmd, m) = args();
    match cmd.as_str() {
        "download" => {
            let size: u64 = num(&m, "size", 64 << 20);
            let seed: u64 = num(&m, "seed", 1);
            let mut cfg = if let Some(max) = m.get("adaptive").and_then(|v| v.parse::<usize>().ok())
            {
                EngineConfig {
                    max_workers: max,
                    start_workers: num(&m, "start", 2usize),
                    adapt_interval: Duration::from_millis(num(&m, "adapt-ms", 3000u64)),
                    ..EngineConfig::default()
                }
            } else {
                EngineConfig::fixed_workers(num(&m, "workers", 4usize))
            };
            cfg.manifest_interval = Duration::from_millis(num(&m, "manifest-ms", 750u64));
            let dest = PathBuf::from(m.get("dest").expect("--dest required"));
            let src = Arc::new(MockSource::new(mock_cfg(&m, seed, size)));
            let spec = JobSpec {
                id: "sim".into(),
                source_id: format!("sim:{seed}:{size}"),
                dest,
                size,
            };
            let dl = Engine::new(cfg).start(spec, src.clone());
            if m.contains_key("trace") {
                let mut rx = dl.subscribe();
                tokio::spawn(async move {
                    while rx.changed().await.is_ok() {
                        let p = rx.borrow().clone();
                        eprintln!(
                            "trace: done={:.1}MB inst={:.1}MB/s target={} active={}",
                            p.done_bytes as f64 / 1e6,
                            p.instant_bps / 1e6,
                            p.workers_target,
                            p.workers_active
                        );
                        tokio::time::sleep(Duration::from_millis(900)).await;
                    }
                });
            }
            match dl.wait().await {
                Ok(Outcome::Completed(r)) => println!("{}", serde_json::to_string(&r).unwrap()),
                Ok(other) => {
                    eprintln!("unexpected outcome: {other:?}");
                    std::process::exit(3)
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(2)
                }
            }
        }
        "verify" => {
            let path = PathBuf::from(m.get("path").expect("--path required"));
            let ok = verify_file(&path, num(&m, "seed", 1), num(&m, "size", 0)).unwrap_or(false);
            println!("{}", if ok { "OK" } else { "MISMATCH" });
            std::process::exit(if ok { 0 } else { 1 });
        }
        "bench" => bench(&m).await,
        _ => {
            eprintln!("usage: turbo-sim <download|verify|bench> [--key value]...");
            std::process::exit(64);
        }
    }
}

async fn bench(m: &HashMap<String, String>) {
    let sizes: Vec<u64> = m
        .get("sizes-mb")
        .map(|s| s.as_str())
        .unwrap_or("100")
        .split(',')
        .filter_map(|v| v.parse().ok())
        .collect();
    let workers: Vec<usize> = m
        .get("workers")
        .map(|s| s.as_str())
        .unwrap_or("2,4,8,12,16")
        .split(',')
        .filter_map(|v| v.parse().ok())
        .collect();
    let link: f64 = num(m, "link-mbps", 14.0);
    let conn: f64 = num(m, "per-conn-mbps", 2.0);
    let lat: u64 = num(m, "latency-ms", 60);
    let dir = std::env::temp_dir().join(format!("turbo-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");

    let mut out = String::new();
    out.push_str("# Simulated benchmark (NOT real Telegram)\n\n");
    out.push_str(&format!(
        "Real engine code, simulated source: shared link cap **{link} MB/s**, per-connection cap **{conn} MB/s**, latency **{lat} ms**, 512 KiB chunks.\n\
         This measures scheduler/adaptive-controller/disk behaviour, not Telegram. Machine: {} logical CPUs.\n\n",
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0)
    ));
    out.push_str("| Size MB | Mode | Avg MB/s | Peak MB/s | Time s | Disk write MB/s | Requests | Retries | Final workers | Verified |\n|---|---|---|---|---|---|---|---|---|---|\n");

    let mut modes: Vec<(String, EngineConfig)> = workers
        .iter()
        .map(|&w| (format!("{w} workers"), EngineConfig::fixed_workers(w)))
        .collect();
    let max = workers.iter().copied().max().unwrap_or(16);
    modes.push((
        format!("adaptive (max {max})"),
        EngineConfig {
            max_workers: max,
            adapt_interval: Duration::from_secs(2),
            ..EngineConfig::default()
        },
    ));

    let remembered: usize = num(m, "remembered", 8usize).min(max);
    modes.push((
        format!("adaptive, remembered start {remembered}"),
        EngineConfig {
            start_workers: remembered,
            max_workers: max,
            adapt_interval: Duration::from_secs(2),
            ..EngineConfig::default()
        },
    ));

    for &mb in &sizes {
        let size = mb * 1024 * 1024;
        for (name, cfg) in &modes {
            let seed = 99;
            let dest = dir.join(format!("f-{mb}-{}.bin", name.replace(' ', "_")));
            let mut mc = MockConfig {
                seed,
                size,
                latency: Duration::from_millis(lat),
                per_conn_bps: Some((conn * 1e6) as u64),
                link_bps: Some((link * 1e6) as u64),
                file_dc: None,
            };
            mc.size = size;
            let src = Arc::new(MockSource::new(mc));
            let spec = JobSpec {
                id: "b".into(),
                source_id: format!("b:{mb}"),
                dest: dest.clone(),
                size,
            };
            match Engine::new(cfg.clone()).start(spec, src).wait().await {
                Ok(Outcome::Completed(r)) => {
                    let ok = verify_file(&dest, seed, size).unwrap_or(false);
                    out.push_str(&format!(
                        "| {mb} | {name} | {:.2} | {:.2} | {:.1} | {:.0} | {} | {} | {} | {} |\n",
                        r.avg_bps / 1e6,
                        r.peak_bps / 1e6,
                        r.elapsed_secs,
                        r.disk_write_mbps,
                        r.requests,
                        r.retries,
                        r.final_workers,
                        if ok { "yes" } else { "NO" }
                    ));
                    let _ = std::fs::remove_file(&dest);
                }
                other => out.push_str(&format!("| {mb} | {name} | failed: {other:?} |||||||||\n")),
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("{out}");
    if let Some(p) = m.get("out") {
        std::fs::write(p, &out).expect("write report");
    }
}
