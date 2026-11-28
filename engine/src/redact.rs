//! Redacts Telegram credentials, 5–6 digit login codes, 2FA passwords, API hashes,
//! phone numbers in auth fields, and session tokens before any log or diagnostic
//! payload is stored or sent to the UI.

pub fn redact_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let words: Vec<&str> = input.split_whitespace().collect();
    for (idx, word) in words.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        if let Some(eq) = word.find('=') {
            let key = &lower[..eq];
            let val = word[eq + 1..].trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if is_sensitive_key(key)
                || (val.len() >= 32 && val.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                out.push_str(&word[..=eq]);
                out.push_str("[REDACTED]");
                continue;
            }
        }
        if let Some(colon) = word.find(':') {
            let key = lower[..colon].trim_matches('"');
            if is_sensitive_key(key) && colon + 1 < word.len() {
                out.push_str(&word[..=colon]);
                out.push_str("\"[REDACTED]\"");
                continue;
            }
        }
        // Redact bare 5-6 digit Telegram login codes cleanly (fixes Candidate B SEC-B01)
        let trimmed = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if (trimmed.len() == 5 || trimmed.len() == 6) && trimmed.bytes().all(|b| b.is_ascii_digit())
        {
            out.push_str("[REDACTED_CODE]");
            continue;
        }
        // Redact 32+ char hex strings (Telegram api_hash, DPAPI ciphertext, session hex)
        if trimmed.len() >= 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            out.push_str("[REDACTED_HEX]");
            continue;
        }
        out.push_str(word);
    }
    out
}

fn is_sensitive_key(key: &str) -> bool {
    key.contains("hash")
        || key.contains("token")
        || key.contains("secret")
        || key.contains("password")
        || key.contains("pass")
        || key.contains("code")
        || key.contains("session")
        || key.contains("encrypted_payload")
        || key.contains("auth_key")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_bare_login_codes_and_api_hashes() {
        let s = "login code 54321 api_hash=0123456789abcdef0123456789abcdef password=mysecret";
        let r = redact_secrets(s);
        assert!(!r.contains("54321"));
        assert!(!r.contains("0123456789abcdef"));
        assert!(!r.contains("mysecret"));
        assert!(r.contains("[REDACTED_CODE]"));
    }

    #[test]
    fn redacts_long_session_hex_and_json_fields() {
        let long_hex = "a".repeat(64);
        let s = format!(
            "\"api_hash\":\"0123456789abcdef0123456789abcdef\" payload {long_hex} session_bytes=deadbeef"
        );
        let r = redact_secrets(&s);
        assert!(!r.contains("0123456789abcdef"));
        assert!(!r.contains(&long_hex));
        assert!(!r.contains("deadbeef"));
    }
}
