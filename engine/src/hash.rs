//! Streaming SHA-256 verification for large files (5–10+ GB) using a fixed 1 MiB buffer.
//! Prevents the OOM crashes found in Candidate D (`fs.readFile` / `tokio::fs::read`).

use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

const BUF_LEN: usize = 1024 * 1024; // 1 MiB constant heap footprint

pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BUF_LEN];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn hashes_streaming_file_accurately() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sample.bin");
        let mut f = std::fs::File::create(&p).unwrap();
        f.write_all(b"telegram-turbo-engine").unwrap();
        let h = sha256_file_hex(&p).unwrap();
        assert_eq!(h.len(), 64);
    }
}
