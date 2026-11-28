//! Positional file I/O abstraction for the `.part` file.
//!
//! A trait is used so tests can inject disk-full and permission faults deterministically.
//! Writers use positional writes (`pwrite` / `seek_write`), so workers never share a seek cursor
//! and two chunks can never overlap.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::Arc;

pub trait PartFile: Send {
    fn write_all_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()>;
    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    /// Flush file data to stable storage.
    fn sync(&mut self) -> io::Result<()>;
}

/// `(path, expected_size, fresh)` -> opened file. `fresh == true` means any existing content
/// must be discarded and the file preallocated to `expected_size`.
pub type PartOpener = Arc<dyn Fn(&Path, u64, bool) -> io::Result<Box<dyn PartFile>> + Send + Sync>;

pub struct StdPartFile {
    file: File,
}

impl StdPartFile {
    pub fn open(path: &Path, size: u64, fresh: bool) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let mut resized = false;
        if fresh {
            file.set_len(0)?;
            resized = true;
        }
        if file.metadata()?.len() != size {
            file.set_len(size)?;
            resized = true;
        }
        if resized {
            file.sync_all()?;
        }
        Ok(Self { file })
    }
}

pub fn default_opener() -> PartOpener {
    Arc::new(|p, size, fresh| Ok(Box::new(StdPartFile::open(p, size, fresh)?) as Box<dyn PartFile>))
}

#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(f, buf, off)
}
#[cfg(windows)]
fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(f, buf, off)
}
#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, off)
}
#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, off)
}

impl PartFile for StdPartFile {
    fn write_all_at(&mut self, mut offset: u64, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = write_at(&self.file, buf, offset)?;
            if n == 0 {
                return Err(io::Error::from(io::ErrorKind::WriteZero));
            }
            buf = &buf[n..];
            offset += n as u64;
        }
        Ok(())
    }

    fn read_exact_at(&mut self, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = read_at(&self.file, buf, offset)?;
            if n == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            let rest = buf;
            buf = &mut rest[n..];
            offset += n as u64;
        }
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
}
