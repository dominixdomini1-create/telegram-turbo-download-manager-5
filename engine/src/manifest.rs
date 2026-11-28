//! Persistent crash-safe manifest (`<name>.manifest`) and the per-chunk state table.
//!
//! Invariants that make resume genuine:
//! * A chunk index is written to the manifest **only after** its bytes were `sync`ed to the
//!   `.part` file, together with the CRC-32 of the bytes.
//! * The manifest itself is replaced atomically (write temp, fsync, rename).
//! * On resume, recorded chunks are *unverified* until their CRC is re-checked against the disk
//!   content; mismatching chunks become *corrupted* and are downloaded again.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::chunk::ChunkPlan;
use crate::error::EngineError;
use crate::partfile::PartFile;

pub const MANIFEST_VERSION: u32 = 1;

fn with_suffix(dest: &Path, suffix: &str) -> PathBuf {
    let mut s: OsString = dest.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}
/// `filename.ext` -> `filename.ext.part`
pub fn part_path(dest: &Path) -> PathBuf {
    with_suffix(dest, ".part")
}
/// `filename.ext` -> `filename.ext.manifest`
pub fn manifest_path(dest: &Path) -> PathBuf {
    with_suffix(dest, ".manifest")
}
/// `filename.ext` -> `filename.ext.manifest.bak`
pub fn manifest_backup_path(dest: &Path) -> PathBuf {
    with_suffix(dest, ".manifest.bak")
}
/// `filename.ext` -> `filename.ext.manifest.tmp`
pub fn manifest_temp_path(dest: &Path) -> PathBuf {
    with_suffix(dest, ".manifest.tmp")
}

/// Removes `.manifest`, `.manifest.bak`, and `.manifest.tmp` cleanly on cancel or finalization.
pub fn remove_manifest_files(dest: &Path) {
    let _ = fs::remove_file(manifest_path(dest));
    let _ = fs::remove_file(manifest_backup_path(dest));
    let _ = fs::remove_file(manifest_temp_path(dest));
}

#[derive(Debug, Clone, PartialEq)]
pub enum ManifestLoad {
    /// Neither primary `.manifest` nor `.manifest.bak` exists.
    Missing,
    /// Primary `.manifest` loaded cleanly with a supported version.
    Valid(Manifest),
    /// Primary `.manifest` was missing/corrupted/truncated, but `.manifest.bak` recovered validly.
    RecoveredFromBackup(Manifest),
    /// `.manifest` exists on disk but is corrupted/unreadable and no valid `.manifest.bak` exists.
    Corrupted(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    /// Stable identity of the remote file (e.g. `chat:message:document_id`).
    pub source_id: String,
    pub file_size: u64,
    pub chunk_size: u64,
    pub dest: String,
    pub created_unix: u64,
    /// chunk index -> CRC-32 of its bytes; present only for chunks durably on disk.
    pub done: BTreeMap<u32, u32>,
}

fn parse_valid_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    if bytes.is_empty() {
        return Err("manifest file is empty (0 bytes)".into());
    }
    let m: Manifest = serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON: {e}"))?;
    if m.version != MANIFEST_VERSION {
        return Err(format!(
            "unsupported manifest version {} (supported: {MANIFEST_VERSION})",
            m.version
        ));
    }
    Ok(m)
}

fn write_and_sync_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

impl Manifest {
    pub fn new(source_id: &str, file_size: u64, chunk_size: u64, dest: &Path) -> Self {
        let created_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            version: MANIFEST_VERSION,
            source_id: source_id.to_string(),
            file_size,
            chunk_size,
            dest: dest.display().to_string(),
            created_unix,
            done: BTreeMap::new(),
        }
    }

    pub fn compatible(&self, source_id: &str, file_size: u64, chunk_size: u64) -> bool {
        self.version == MANIFEST_VERSION
            && self.source_id == source_id
            && self.file_size == file_size
            && self.chunk_size == chunk_size
    }

    /// Total bytes represented by recorded chunks in this manifest (unverified until `verify_done`).
    pub fn recorded_bytes(&self, plan: &ChunkPlan) -> u64 {
        self.done
            .keys()
            .filter(|&&i| i < plan.count())
            .map(|&i| plan.len(i))
            .sum()
    }

    /// Loads the manifest with automatic `.bak` fallback and explicit corruption reporting so
    /// callers NEVER silently truncate an existing `.part` file when `.manifest` is damaged.
    pub fn load_recoverable(path: &Path) -> Result<ManifestLoad, EngineError> {
        let bak = with_suffix(path, ".bak");
        match fs::read(path) {
            Ok(bytes) => match parse_valid_manifest(&bytes) {
                Ok(m) => Ok(ManifestLoad::Valid(m)),
                Err(primary_err) => {
                    if let Ok(bak_bytes) = fs::read(&bak) {
                        if let Ok(m) = parse_valid_manifest(&bak_bytes) {
                            return Ok(ManifestLoad::RecoveredFromBackup(m));
                        }
                    }
                    Ok(ManifestLoad::Corrupted(primary_err))
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Ok(bak_bytes) = fs::read(&bak) {
                    if let Ok(m) = parse_valid_manifest(&bak_bytes) {
                        return Ok(ManifestLoad::RecoveredFromBackup(m));
                    }
                }
                Ok(ManifestLoad::Missing)
            }
            Err(e) => Err(EngineError::from_io(e)),
        }
    }

    /// A missing or unparsable manifest yields `Ok(None)` (or recovers from `.bak` if present).
    pub fn load(path: &Path) -> Result<Option<Self>, EngineError> {
        match Self::load_recoverable(path)? {
            ManifestLoad::Valid(m) | ManifestLoad::RecoveredFromBackup(m) => Ok(Some(m)),
            ManifestLoad::Missing | ManifestLoad::Corrupted(_) => Ok(None),
        }
    }

    /// Crash-safe atomic manifest persistence with verified `.bak` preservation and Windows
    /// replace-contention fallback:
    /// 1. Writes JSON to `<path>.tmp` and calls `sync_all()`.
    /// 2. If `<path>` already contains a valid manifest, copies & syncs it to `<path>.bak`.
    /// 3. Renames `<path>.tmp` -> `<path>` (falling back to safe swap via `.bak` on Windows).
    pub fn save_atomic(&self, path: &Path) -> io::Result<()> {
        let tmp = with_suffix(path, ".tmp");
        let bak = with_suffix(path, ".bak");
        let json = serde_json::to_vec(self).map_err(io::Error::other)?;
        write_and_sync_file(&tmp, &json)?;

        let had_valid_primary = match fs::read(path) {
            Ok(existing) if parse_valid_manifest(&existing).is_ok() => {
                write_and_sync_file(&bak, &existing)?;
                true
            }
            _ => false,
        };

        match fs::rename(&tmp, path) {
            Ok(()) => Ok(()),
            Err(first_err) => {
                if had_valid_primary && bak.exists() {
                    let _ = fs::remove_file(path);
                    match fs::rename(&tmp, path) {
                        Ok(()) => Ok(()),
                        Err(second_err) => {
                            let _ = fs::copy(&bak, path);
                            let _ = fs::remove_file(&tmp);
                            Err(second_err)
                        }
                    }
                } else {
                    let _ = fs::remove_file(&tmp);
                    Err(first_err)
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkStatus {
    /// Not downloaded (or interrupted).
    Pending = 0,
    /// Recorded in the manifest but not yet re-checked against the disk this session.
    Unverified = 1,
    /// Written in this session, or re-checked against its CRC.
    Verified = 2,
    /// Exhausted all retries.
    Failed = 3,
    /// On-disk content did not match the recorded CRC.
    Corrupted = 4,
}

#[derive(Debug, Clone)]
pub struct ChunkTable {
    st: Vec<ChunkStatus>,
    counts: [u32; 5],
}

impl ChunkTable {
    pub fn new(n: u32) -> Self {
        let mut counts = [0; 5];
        counts[0] = n;
        Self {
            st: vec![ChunkStatus::Pending; n as usize],
            counts,
        }
    }
    pub fn set(&mut self, i: u32, s: ChunkStatus) {
        let old = self.st[i as usize];
        self.counts[old as usize] -= 1;
        self.counts[s as usize] += 1;
        self.st[i as usize] = s;
    }
    pub fn get(&self, i: u32) -> ChunkStatus {
        self.st[i as usize]
    }
    pub fn count(&self, s: ChunkStatus) -> u32 {
        self.counts[s as usize]
    }
    /// True when every chunk is on disk (verified or recorded).
    pub fn complete(&self) -> bool {
        self.counts[ChunkStatus::Pending as usize]
            + self.counts[ChunkStatus::Failed as usize]
            + self.counts[ChunkStatus::Corrupted as usize]
            == 0
    }
    pub fn needs_download(&self, i: u32) -> bool {
        !matches!(self.get(i), ChunkStatus::Verified | ChunkStatus::Unverified)
    }
}

/// Re-read every chunk recorded in `manifest` and compare CRCs. Mismatches are removed from the
/// manifest and flagged `Corrupted`; matches become `Verified`. Returns the corrupted count.
pub fn verify_done(
    pf: &mut dyn PartFile,
    plan: &ChunkPlan,
    manifest: &mut Manifest,
    table: &mut ChunkTable,
) -> io::Result<u32> {
    let mut buf = vec![0u8; plan.chunk() as usize];
    let mut bad = Vec::new();
    for (&i, &crc) in manifest.done.iter() {
        let len = plan.len(i) as usize;
        let ok = match pf.read_exact_at(plan.offset(i), &mut buf[..len]) {
            Ok(()) => crc32fast::hash(&buf[..len]) == crc,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => false,
            Err(e) => return Err(e),
        };
        if ok {
            table.set(i, ChunkStatus::Verified);
        } else {
            bad.push(i);
        }
    }
    for i in &bad {
        manifest.done.remove(i);
        table.set(*i, ChunkStatus::Corrupted);
    }
    Ok(bad.len() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_naming_convention() {
        let d = Path::new("/x/movie.mkv");
        assert_eq!(part_path(d), PathBuf::from("/x/movie.mkv.part"));
        assert_eq!(manifest_path(d), PathBuf::from("/x/movie.mkv.manifest"));
    }

    #[test]
    fn save_load_roundtrip_and_garbage_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.manifest");
        assert!(Manifest::load(&p).unwrap().is_none());
        let mut m = Manifest::new("s1", 100, 4096, Path::new("a"));
        m.done.insert(3, 0xdead);
        m.save_atomic(&p).unwrap();
        assert_eq!(Manifest::load(&p).unwrap().unwrap(), m);
        assert!(!with_suffix(&p, ".tmp").exists());
        fs::write(&p, b"{not json").unwrap();
        assert!(Manifest::load(&p).unwrap().is_none());
    }

    #[test]
    fn compatibility_checks_identity() {
        let m = Manifest::new("s1", 100, 4096, Path::new("a"));
        assert!(m.compatible("s1", 100, 4096));
        assert!(!m.compatible("s2", 100, 4096));
        assert!(!m.compatible("s1", 101, 4096));
        assert!(!m.compatible("s1", 100, 8192));
    }

    #[test]
    fn table_counts_and_completion() {
        let mut t = ChunkTable::new(3);
        assert!(!t.complete());
        t.set(0, ChunkStatus::Verified);
        t.set(1, ChunkStatus::Unverified);
        t.set(2, ChunkStatus::Failed);
        assert!(!t.complete());
        assert_eq!(t.count(ChunkStatus::Failed), 1);
        t.set(2, ChunkStatus::Verified);
        assert!(t.complete());
        assert_eq!(t.count(ChunkStatus::Pending), 0);
    }
}
