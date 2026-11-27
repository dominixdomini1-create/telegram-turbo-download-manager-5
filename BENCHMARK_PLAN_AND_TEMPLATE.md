# Live Telegram Performance Benchmark Plan (Gate E)

- **Target Machine:** Windows 11 x64, AMD Ryzen 7 PRO 4750U, 16 GB RAM, NVMe SSD, 100–120 Mbps (Theoretical: 12.5–15 MB/s; Practical target: 11–14 MB/s when Telegram/DC permits).
- **Test Matrix:** 100 MB, 500 MB, 1 GB documents × (4, 8, 12 workers) × (1, 2, 3 simultaneous downloads) × (Adaptive vs Fixed mode), using a dedicated Telegram test account.
- **Status:** NOT EXECUTED in offline Linux sandbox. Record real measured results below after Windows build:

| File Size | Mode | Workers | Concurrent | Duration (s) | Avg MB/s | Peak MB/s | Peak RAM (MB) | Retries | SHA-256 |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| 100 MB | Adaptive | 12 | 1 | *TBD* | *TBD* | *TBD* | *TBD* | *TBD* | *TBD* |
| 500 MB | Adaptive | 12 | 1 | *TBD* | *TBD* | *TBD* | *TBD* | *TBD* | *TBD* |
| 1 GB | Adaptive | 12 | 1 | *TBD* | *TBD* | *TBD* | *TBD* | *TBD* | *TBD* |
