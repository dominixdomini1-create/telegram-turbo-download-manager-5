//! Clean-room TDL-parity export, filter, and forward dry-run models (MIT/Apache-2.0).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportFilter {
    #[serde(default)]
    pub min_id: Option<i32>,
    #[serde(default)]
    pub max_id: Option<i32>,
    #[serde(default)]
    pub since_unix: Option<i64>,
    #[serde(default)]
    pub until_unix: Option<i64>,
    /// Allowed media kinds (`document`, `video`, `audio`, `photo`, `archive`, `text`).
    /// Empty means allow all.
    #[serde(default)]
    pub media_types: Vec<String>,
    /// Case-insensitive substring filter on filename or message text.
    #[serde(default)]
    pub query: Option<String>,
    /// File extensions to exclude (e.g. `["tmp", "exe"]`).
    #[serde(default)]
    pub exclude_extensions: Vec<String>,
    #[serde(default)]
    pub max_messages: Option<usize>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportedMessage {
    pub id: i32,
    pub date_unix: i64,
    pub sender_id: Option<i64>,
    pub text: String,
    pub media_kind: String,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
    pub grouped_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportChatResult {
    pub chat_id: i64,
    pub chat_title: String,
    pub exported_at_unix: i64,
    pub dry_run: bool,
    pub output_path: Option<String>,
    pub scanned_messages: usize,
    pub matched_messages: usize,
    pub total_media_bytes: u64,
    pub messages: Vec<ExportedMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportedMember {
    pub id: i64,
    pub first_name: String,
    pub last_name: Option<String>,
    pub username: Option<String>,
    pub is_bot: bool,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportMembersResult {
    pub chat_id: i64,
    pub chat_title: String,
    pub exported_at_unix: i64,
    pub dry_run: bool,
    pub output_path: Option<String>,
    pub total_members: usize,
    pub members: Vec<ExportedMember>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadResult {
    pub chat_id: i64,
    pub uploaded_files: usize,
    pub total_bytes: u64,
    pub sent_message_ids: Vec<i32>,
    pub as_album: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForwardResult {
    pub source_chat_id: i64,
    pub destination_chat_id: i64,
    pub message_ids: Vec<i32>,
    pub drop_author: bool,
    pub dry_run: bool,
    pub forwarded_count: usize,
    pub preview_summary: String,
}

/// Evaluates whether an exported message matches the given filter criteria.
pub fn matches_export_filter(msg: &ExportedMessage, filter: &ExportFilter) -> bool {
    if let Some(min_id) = filter.min_id {
        if msg.id < min_id {
            return false;
        }
    }
    if let Some(max_id) = filter.max_id {
        if msg.id > max_id {
            return false;
        }
    }
    if let Some(since) = filter.since_unix {
        if msg.date_unix < since {
            return false;
        }
    }
    if let Some(until) = filter.until_unix {
        if msg.date_unix > until {
            return false;
        }
    }
    if !filter.media_types.is_empty() {
        let kind_lower = msg.media_kind.to_ascii_lowercase();
        if !filter
            .media_types
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&kind_lower))
        {
            return false;
        }
    }
    if !filter.exclude_extensions.is_empty() {
        if let Some(ref fname) = msg.filename {
            if let Some(ext) = Path::new(fname).extension().and_then(|e| e.to_str()) {
                if filter
                    .exclude_extensions
                    .iter()
                    .any(|x| x.trim_start_matches('.').eq_ignore_ascii_case(ext))
                {
                    return false;
                }
            }
        }
    }
    if let Some(ref q) = filter.query {
        let needle = q.trim().to_ascii_lowercase();
        if !needle.is_empty() {
            let in_text = msg.text.to_ascii_lowercase().contains(&needle);
            let in_file = msg
                .filename
                .as_deref()
                .map(|f| f.to_ascii_lowercase().contains(&needle))
                .unwrap_or(false);
            if !in_text && !in_file {
                return false;
            }
        }
    }
    true
}

/// Classifies a Telegram document/photo/text message into a normalized media category.
pub fn classify_media_kind(
    is_photo: bool,
    mime_type: Option<&str>,
    filename: Option<&str>,
) -> String {
    if is_photo {
        return "photo".to_string();
    }
    let mime = mime_type.unwrap_or("").to_ascii_lowercase();
    let lower_name = filename.unwrap_or("").to_ascii_lowercase();
    if mime.starts_with("video/")
        || lower_name.ends_with(".mp4")
        || lower_name.ends_with(".mkv")
        || lower_name.ends_with(".webm")
        || lower_name.ends_with(".mov")
    {
        return "video".to_string();
    }
    if mime.starts_with("audio/")
        || lower_name.ends_with(".mp3")
        || lower_name.ends_with(".flac")
        || lower_name.ends_with(".ogg")
        || lower_name.ends_with(".wav")
        || lower_name.ends_with(".m4a")
    {
        return "audio".to_string();
    }
    if mime.contains("zip")
        || mime.contains("rar")
        || mime.contains("7z")
        || mime.contains("tar")
        || lower_name.ends_with(".zip")
        || lower_name.ends_with(".rar")
        || lower_name.ends_with(".7z")
        || lower_name.ends_with(".tar.gz")
    {
        return "archive".to_string();
    }
    if mime.starts_with("image/") {
        return "photo".to_string();
    }
    if mime_type.is_some() || filename.is_some() {
        "document".to_string()
    } else {
        "text".to_string()
    }
}

/// Atomically writes a JSON export document to disk (`write tmp` -> `sync_all` -> `rename`).
pub fn write_json_export_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp_path = Path::new(&tmp);
    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(tmp_path)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    if fs::rename(tmp_path, path).is_err() {
        let _ = fs::remove_file(path);
        fs::rename(tmp_path, path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_msg(
        id: i32,
        date_unix: i64,
        media_kind: &str,
        filename: Option<&str>,
    ) -> ExportedMessage {
        ExportedMessage {
            id,
            date_unix,
            sender_id: Some(42),
            text: format!("Caption for {id}"),
            media_kind: media_kind.into(),
            filename: filename.map(str::to_string),
            mime_type: Some("video/mp4".into()),
            size: Some(10_000),
            grouped_id: None,
        }
    }

    #[test]
    fn filters_by_id_date_type_extension_and_query() {
        let m1 = sample_msg(10, 1_700_000_000, "video", Some("lecture_01.mp4"));
        let m2 = sample_msg(20, 1_710_000_000, "archive", Some("notes.zip"));
        let m3 = sample_msg(30, 1_720_000_000, "video", Some("draft.tmp"));

        let filter = ExportFilter {
            min_id: Some(5),
            max_id: Some(35),
            since_unix: Some(1_699_000_000),
            until_unix: Some(1_725_000_000),
            media_types: vec!["video".into()],
            query: Some("lecture".into()),
            exclude_extensions: vec!["tmp".into()],
            ..Default::default()
        };

        assert!(matches_export_filter(&m1, &filter));
        assert!(!matches_export_filter(&m2, &filter));
        assert!(!matches_export_filter(&m3, &filter));
    }

    #[test]
    fn classifies_media_kinds_accurately() {
        assert_eq!(classify_media_kind(true, None, None), "photo");
        assert_eq!(
            classify_media_kind(false, Some("video/x-matroska"), Some("clip.mkv")),
            "video"
        );
        assert_eq!(
            classify_media_kind(false, Some("audio/flac"), Some("song.flac")),
            "audio"
        );
        assert_eq!(
            classify_media_kind(false, Some("application/zip"), Some("pack.zip")),
            "archive"
        );
        assert_eq!(
            classify_media_kind(false, Some("application/pdf"), Some("manual.pdf")),
            "document"
        );
        assert_eq!(classify_media_kind(false, None, None), "text");
    }
}
