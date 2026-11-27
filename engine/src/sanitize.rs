//! Filename sanitizing and path-traversal protection for names that come from Telegram
//! (which are attacker-controlled: any chat participant chooses them).

use std::path::{Component, Path, PathBuf};

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];
const MAX_NAME_BYTES: usize = 180;

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')
}

/// Produce a single, safe Windows/POSIX file name component.
pub fn sanitize_filename(input: &str) -> String {
    // Keep only the last path component, whichever separator was used.
    let base = input.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    s = s
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string();
    if s.is_empty() {
        return "file".into();
    }
    // Windows reserved device names are reserved even with an extension ("con.txt").
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        s.insert(0, '_');
    }
    // Truncate on a char boundary while keeping a short extension.
    if s.len() > MAX_NAME_BYTES {
        let (stem_part, ext) = match s.rfind('.') {
            Some(i) if s.len() - i <= 16 => (s[..i].to_string(), s[i..].to_string()),
            _ => (s.clone(), String::new()),
        };
        let mut cut = MAX_NAME_BYTES - ext.len();
        while !stem_part.is_char_boundary(cut) {
            cut -= 1;
        }
        s = format!("{}{}", &stem_part[..cut], ext);
    }
    s
}

/// Join `relative` under `root`, rejecting anything that could escape it.
pub fn safe_join(root: &Path, relative: &Path) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    for c in relative.components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None, // ParentDir, RootDir, Prefix (C:\)
        }
    }
    out.starts_with(root).then_some(out)
}

/// `name.ext` -> `name (2).ext`, … never overwrites an existing complete file.
pub fn unique_path(dest: &Path) -> PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dest
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    let parent = dest.parent().map(Path::to_path_buf).unwrap_or_default();
    for n in 2..100_000 {
        let c = parent.join(format!("{stem} ({n}){ext}"));
        if !c.exists() {
            return c;
        }
    }
    dest.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_traversal_and_separators() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_filename("..\\..\\Windows\\System32\\evil.dll"),
            "evil.dll"
        );
        assert_eq!(sanitize_filename("C:\\x\\y.txt"), "y.txt");
        assert_eq!(sanitize_filename(".."), "file");
        assert_eq!(sanitize_filename(""), "file");
    }

    #[test]
    fn handles_windows_specials() {
        assert_eq!(sanitize_filename("con.txt"), "_con.txt");
        assert_eq!(sanitize_filename("NUL"), "_NUL");
        assert_eq!(
            sanitize_filename("a<b>c:d\"e|f?g*.mp4"),
            "a_b_c_d_e_f_g_.mp4"
        );
        assert_eq!(sanitize_filename("report. "), "report");
        assert_eq!(sanitize_filename("com10.txt"), "com10.txt");
    }

    #[test]
    fn strips_bidi_override_spoofing() {
        // "invoice\u{202E}fdp.exe" would render as "invoiceexe.pdf"
        assert_eq!(
            sanitize_filename("invoice\u{202E}fdp.exe"),
            "invoicefdp.exe"
        );
    }

    #[test]
    fn truncates_long_names_keeping_extension_and_unicode_boundaries() {
        let name = format!("{}.mkv", "ش".repeat(300));
        let s = sanitize_filename(&name);
        assert!(s.len() <= MAX_NAME_BYTES);
        assert!(s.ends_with(".mkv"));
        assert_eq!(sanitize_filename("ملف تجريبي.pdf"), "ملف تجريبي.pdf");
    }

    #[test]
    fn safe_join_rejects_escape() {
        let root = Path::new("/downloads");
        assert!(safe_join(root, Path::new("a/b.txt")).is_some());
        assert!(safe_join(root, Path::new("../x")).is_none());
        assert!(safe_join(root, Path::new("a/../../x")).is_none());
        assert!(safe_join(root, Path::new("/etc/passwd")).is_none());
    }

    #[test]
    fn unique_path_never_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.txt");
        assert_eq!(unique_path(&p), p);
        std::fs::write(&p, b"x").unwrap();
        assert_eq!(unique_path(&p), d.path().join("a (2).txt"));
    }
}
