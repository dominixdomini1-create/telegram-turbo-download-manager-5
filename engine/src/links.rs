//! Clean-room Telegram link/username parser, directory organizer, and stripped-JPEG
//! thumbnail expander (zero AGPL-3.0 code; MIT/Apache-2.0 clean-room Rust).

use std::path::{Path, PathBuf};

use crate::sanitize::sanitize_filename;

/// Parsed target from a user-entered `@username`, `t.me/...` channel link, or direct message link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramTarget {
    /// `@username` or `https://t.me/<username>` (open channel/chat directly)
    Username { username: String },
    /// `https://t.me/<username>/<message_id>` (direct message download)
    PublicMessage { username: String, message_id: i32 },
    /// `https://t.me/c/<internal_channel_id>/<message_id>` (private channel/supergroup message)
    PrivateMessage { channel_id: i64, message_id: i32 },
}

/// Parses `@username`, `t.me/<username>`, `t.me/<username>/<msg_id>`,
/// `t.me/c/<channel_id>/<msg_id>`, and `t.me/c/<channel_id>/<topic_id>/<msg_id>` links.
pub fn parse_telegram_target(raw: &str) -> Result<TelegramTarget, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a @username or t.me link".into());
    }

    // Handle bare @username
    if let Some(rest) = trimmed.strip_prefix('@') {
        let user = clean_username(rest)?;
        return Ok(TelegramTarget::Username { username: user });
    }

    // Strip protocol and known Telegram domains
    let lower = trimmed.to_ascii_lowercase();
    let stripped = if let Some(after) = strip_telegram_host(trimmed, &lower) {
        after
    } else if !trimmed.contains('/') && !trimmed.contains('.') {
        // Bare username without '@'
        let user = clean_username(trimmed)?;
        return Ok(TelegramTarget::Username { username: user });
    } else {
        return Err(
            "Unsupported link format. Use @username, t.me/<channel>, t.me/<channel>/<msg_id>, or t.me/c/<id>/<msg_id>."
                .into(),
        );
    };

    // Strip query string and fragment
    let path_only = stripped
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_matches('/');

    let segments: Vec<&str> = path_only.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Err("Telegram link is missing a channel username or message ID".into());
    }

    // Private channel link: t.me/c/<channel_id>/<msg_id> or t.me/c/<channel_id>/<topic_id>/<msg_id>
    if segments[0].eq_ignore_ascii_case("c") {
        if segments.len() < 3 {
            return Err(
                "Private channel link must include channel ID and message ID (t.me/c/<id>/<msg_id>)"
                    .into(),
            );
        }
        let channel_id: i64 = segments[1]
            .parse()
            .map_err(|_| "Invalid private channel ID in t.me/c/ link".to_string())?;
        let msg_seg = segments.last().copied().unwrap_or("");
        let message_id: i32 = msg_seg
            .parse()
            .map_err(|_| "Invalid message ID in t.me/c/ link".to_string())?;
        if channel_id <= 0 || message_id <= 0 {
            return Err("Channel ID and message ID must be positive integers".into());
        }
        return Ok(TelegramTarget::PrivateMessage {
            channel_id,
            message_id,
        });
    }

    // Public channel link: t.me/<username> or t.me/<username>/<msg_id> or t.me/s/<username>/<msg_id>
    let (user_seg, rest_segs) = if segments[0].eq_ignore_ascii_case("s") && segments.len() >= 2 {
        (segments[1], &segments[2..])
    } else {
        (segments[0], &segments[1..])
    };

    let username = clean_username(user_seg)?;
    if rest_segs.is_empty() {
        return Ok(TelegramTarget::Username { username });
    }

    let msg_seg = rest_segs.last().copied().unwrap_or("");
    let message_id: i32 = msg_seg
        .parse()
        .map_err(|_| format!("Invalid message ID '{msg_seg}' in Telegram link"))?;
    if message_id <= 0 {
        return Err("Message ID must be a positive integer".into());
    }
    Ok(TelegramTarget::PublicMessage {
        username,
        message_id,
    })
}

fn strip_telegram_host<'a>(original: &'a str, lower: &str) -> Option<&'a str> {
    let prefixes = [
        "https://t.me/",
        "http://t.me/",
        "https://telegram.me/",
        "http://telegram.me/",
        "https://telegram.dog/",
        "http://telegram.dog/",
        "t.me/",
        "telegram.me/",
        "telegram.dog/",
    ];
    for p in prefixes {
        if lower.starts_with(p) {
            return Some(&original[p.len()..]);
        }
    }
    None
}

fn clean_username(raw: &str) -> Result<String, String> {
    let u = raw.trim().trim_start_matches('@');
    if u.len() < 3 || u.len() > 64 {
        return Err(format!("Invalid Telegram username '{raw}'"));
    }
    if !u.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(format!("Username '{raw}' contains unsupported characters"));
    }
    Ok(u.to_string())
}

/// Builds a safe, path-traversal-proof destination file path.
/// When `organize_by_channel` is true, organizes downloads into:
/// `<base_dir>/<sanitized_channel>/<YYYY-MM>/<sanitized_filename>`.
/// When false, preserves V11 flat layout: `<base_dir>/<sanitized_filename>`.
pub fn build_download_destination(
    base_dir: &Path,
    channel_title: Option<&str>,
    date_unix: i64,
    filename: &str,
    organize_by_channel: bool,
) -> PathBuf {
    let safe_file = sanitize_filename(filename);
    if !organize_by_channel {
        return base_dir.join(safe_file);
    }

    let safe_channel = channel_title
        .map(sanitize_folder_segment)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Telegram".to_string());
    let ym = format_year_month_utc(date_unix);
    base_dir.join(safe_channel).join(ym).join(safe_file)
}

pub fn sanitize_folder_segment(raw: &str) -> String {
    let cleaned = sanitize_filename(raw);
    let trimmed = cleaned.trim_matches(['.', ' ', '_']);
    if trimmed.is_empty() {
        "Telegram".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

/// Formats a Unix timestamp (seconds) as `YYYY-MM` in UTC without extra dependencies.
pub fn format_year_month_utc(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return "unknown-date".to_string();
    }
    let days = unix_secs.div_euclid(86_400);
    // Howard Hinnant's civil-from-days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}")
}

/// Standard Telegram stripped-thumbnail JPEG header (per Telegram MTProto docs for
/// `photoStrippedSize`, format type `0x01`, height at byte 1, width at byte 2).
const STRIPPED_JPEG_HEADER: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
    0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x28, 0x1c, 0x1e, 0x23, 0x1e, 0x19, 0x28,
    0x23, 0x21, 0x23, 0x2d, 0x2b, 0x28, 0x30, 0x3c, 0x64, 0x41, 0x3c, 0x37, 0x37, 0x3c, 0x7b, 0x58,
    0x5d, 0x49, 0x64, 0x91, 0x80, 0x99, 0x96, 0x8f, 0x80, 0x8c, 0x8a, 0xa0, 0xb4, 0xe6, 0xc3, 0xa0,
    0xaa, 0xda, 0xad, 0x8a, 0x8c, 0xc8, 0xff, 0xcb, 0xda, 0xee, 0xf5, 0xff, 0xff, 0xff, 0x9b, 0xc1,
    0xff, 0xff, 0xff, 0xfa, 0xff, 0xe6, 0xfd, 0xff, 0xf8, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x2b, 0x2d,
    0x2d, 0x3c, 0x35, 0x3c, 0x76, 0x41, 0x41, 0x76, 0xf8, 0xa5, 0x8c, 0xa5, 0xf8, 0xf8, 0xf8, 0xf8,
    0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8,
    0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8,
    0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xf8, 0xff, 0xc0,
    0x00, 0x11, 0x08, 0x00, 0x00, 0x00, 0x00, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
    0x01, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
    0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
    0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
    0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23,
    0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17,
    0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a,
    0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a,
    0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
    0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
    0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5,
    0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1,
    0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00,
    0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
    0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
    0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15,
    0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27,
    0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
    0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6,
    0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4,
    0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9,
    0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00,
];

/// Expands Telegram `PhotoStrippedSize` bytes into a full standard JPEG payload.
pub fn expand_stripped_jpeg(stripped: &[u8]) -> Option<Vec<u8>> {
    if stripped.len() < 4 || stripped[0] != 0x01 {
        return None;
    }
    let mut out = Vec::with_capacity(STRIPPED_JPEG_HEADER.len() + stripped.len() + 2);
    out.extend_from_slice(STRIPPED_JPEG_HEADER);
    // Patch SOF0 height (byte 164) and width (byte 166)
    out[164] = stripped[1];
    out[166] = stripped[2];
    out.extend_from_slice(&stripped[3..]);
    out.push(0xff);
    out.push(0xd9);
    Some(out)
}

/// Encodes raw bytes as RFC 4648 base64 (zero extra crate dependencies).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn jpeg_bytes_to_data_url(jpeg: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", encode_base64(jpeg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_supported_telegram_links_and_usernames() {
        assert_eq!(
            parse_telegram_target("@durov").unwrap(),
            TelegramTarget::Username {
                username: "durov".into()
            }
        );
        assert_eq!(
            parse_telegram_target("https://t.me/rust_lang").unwrap(),
            TelegramTarget::Username {
                username: "rust_lang".into()
            }
        );
        assert_eq!(
            parse_telegram_target("https://t.me/rust_lang/4201?single").unwrap(),
            TelegramTarget::PublicMessage {
                username: "rust_lang".into(),
                message_id: 4201
            }
        );
        assert_eq!(
            parse_telegram_target("https://t.me/s/telegram/99").unwrap(),
            TelegramTarget::PublicMessage {
                username: "telegram".into(),
                message_id: 99
            }
        );
        assert_eq!(
            parse_telegram_target("https://t.me/c/1987654321/512").unwrap(),
            TelegramTarget::PrivateMessage {
                channel_id: 1_987_654_321,
                message_id: 512
            }
        );
        assert_eq!(
            parse_telegram_target("t.me/c/1987654321/10/513").unwrap(),
            TelegramTarget::PrivateMessage {
                channel_id: 1_987_654_321,
                message_id: 513
            }
        );
        assert!(parse_telegram_target("https://evil.example/foo/123").is_err());
        assert!(parse_telegram_target("t.me/c/123").is_err());
    }

    #[test]
    fn builds_safe_organized_and_flat_download_paths() {
        let base = Path::new("/downloads");
        let flat =
            build_download_destination(base, Some("My Channel"), 1_735_689_600, "a.mkv", false);
        assert_eq!(flat, PathBuf::from("/downloads/a.mkv"));

        // 2025-01-01T00:00:00Z = 1735689600
        let organized = build_download_destination(
            base,
            Some("../Evil:Channel/Name"),
            1_735_689_600,
            "../../secret.mp4",
            true,
        );
        assert!(organized.starts_with(base));
        assert!(organized.to_string_lossy().contains("2025-01"));
        assert!(!organized.to_string_lossy().contains(".."));
    }

    #[test]
    fn expands_stripped_jpeg_and_encodes_base64() {
        let stripped = vec![0x01, 20, 40, 0xaa, 0xbb, 0xcc];
        let jpg = expand_stripped_jpeg(&stripped).unwrap();
        assert_eq!(&jpg[0..2], &[0xff, 0xd8]);
        assert_eq!(jpg[164], 20);
        assert_eq!(jpg[166], 40);
        assert_eq!(&jpg[jpg.len() - 2..], &[0xff, 0xd9]);
        assert!(expand_stripped_jpeg(&[0x02, 10, 10, 0x00]).is_none());

        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");
        assert_eq!(encode_base64(b"hi"), "aGk=");
        assert_eq!(encode_base64(b"abc"), "YWJj");
    }
}
