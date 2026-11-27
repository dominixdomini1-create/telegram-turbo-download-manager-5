//! Typed command/event protocol between the GUI shell and the engine (newline-delimited JSON).
//!
//! Commands are validated strictly: unknown fields are rejected and destinations must stay inside
//! the configured download root.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::Progress;
use crate::queue::JobStatus;
use crate::sanitize::{safe_join, sanitize_filename};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Hello {
        protocol: u32,
    },
    AddDownload {
        id: String,
        source_id: String,
        file_name: String,
        subdir: Option<String>,
        size: u64,
    },
    Pause {
        id: String,
    },
    Resume {
        id: String,
    },
    Cancel {
        id: String,
    },
    Ping,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Welcome {
        protocol: u32,
        engine_version: &'static str,
    },
    Progress {
        id: String,
        progress: Progress,
    },
    Status {
        id: String,
        status: JobStatus,
    },
    FloodWait {
        id: String,
        seconds: f64,
        message: String,
    },
    Error {
        id: Option<String>,
        code: String,
        message: String,
    },
    Pong,
}

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("malformed message: {0}")]
    Malformed(String),
    #[error("protocol version {0} is not supported")]
    Version(u32),
    #[error("destination is outside the download folder")]
    PathEscape,
}

pub fn decode_command(line: &str) -> Result<Command, IpcError> {
    if line.len() > 64 * 1024 {
        return Err(IpcError::Malformed("message too large".into()));
    }
    let c: Command = serde_json::from_str(line).map_err(|e| IpcError::Malformed(e.to_string()))?;
    if let Command::Hello { protocol } = &c {
        if *protocol != PROTOCOL_VERSION {
            return Err(IpcError::Version(*protocol));
        }
    }
    Ok(c)
}

pub fn encode_event(e: &Event) -> String {
    let mut s = serde_json::to_string(e)
        .unwrap_or_else(|_| "{\"type\":\"error\",\"code\":\"encode\"}".into());
    s.push('\n');
    s
}

/// Resolve the final path for an `AddDownload`: sanitized name, optional sanitized sub-folder,
/// guaranteed to be under `root`.
pub fn resolve_destination(
    root: &Path,
    subdir: Option<&str>,
    file_name: &str,
) -> Result<PathBuf, IpcError> {
    let mut rel = PathBuf::new();
    if let Some(sd) = subdir {
        for part in sd.split(['/', '\\']).filter(|p| !p.is_empty()) {
            rel.push(sanitize_filename(part));
        }
    }
    rel.push(sanitize_filename(file_name));
    safe_join(root, &rel).ok_or(IpcError::PathEscape)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_roundtrip_and_reject_unknown_fields() {
        let c = Command::AddDownload {
            id: "1".into(),
            source_id: "c:1:2".into(),
            file_name: "a.zip".into(),
            subdir: None,
            size: 5,
        };
        let s = serde_json::to_string(&c).unwrap();
        assert_eq!(decode_command(&s).unwrap(), c);
        assert!(decode_command(r#"{"type":"pause","id":"1","extra":true}"#).is_err());
        assert!(decode_command(r#"{"type":"format_disk"}"#).is_err());
        assert!(matches!(
            decode_command(r#"{"type":"hello","protocol":99}"#),
            Err(IpcError::Version(99))
        ));
        assert!(decode_command(&"x".repeat(70_000)).is_err());
    }

    #[test]
    fn events_are_single_line_json() {
        let l = encode_event(&Event::Pong);
        assert_eq!(l, "{\"type\":\"pong\"}\n");
    }

    #[test]
    fn destination_cannot_escape_root() {
        let root = Path::new("/dl");
        let p = resolve_destination(root, Some("../../etc"), "../passwd").unwrap();
        assert!(p.starts_with(root));
        assert_eq!(p.file_name().unwrap(), "passwd");
        let p = resolve_destination(root, Some("Chat/2026"), "con.txt").unwrap();
        assert_eq!(p, Path::new("/dl/Chat/2026/_con.txt"));
    }
}
