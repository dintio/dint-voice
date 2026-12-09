//! Text redaction for log lines, panic messages and settings.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::Value;

/// Marker that replaces redacted values.
pub const REDACTED: &str = "‹redacted›";

struct Rule {
    re: Regex,
    /// Capture group kept as prefix (e.g. `Bearer `, `api_key=`), or 0 for none.
    keep: usize,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let r = |pat: &str, keep: usize| Rule { re: Regex::new(pat).expect("valid redaction regex"), keep };
    vec![
        // PEM private keys.
        r(r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----", 0),
        // Authorization: Bearer / Basic.
        r(r"(?i)(\b(?:bearer|basic)\s+)[A-Za-z0-9\-._~+/]+=*", 1),
        // JWTs.
        r(r"\beyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}", 0),
        // Well-known API key formats.
        r(r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{16,}", 0),
        r(r"\b(?:ghp|gho|ghu|ghs|ghr|github_pat)_[A-Za-z0-9_]{20,}", 0),
        r(r"\bxox[abprs]-[A-Za-z0-9-]{10,}", 0),
        r(r"\bAKIA[0-9A-Z]{16}\b", 0),
        r(r"\bAIza[0-9A-Za-z_-]{35}\b", 0),
        r(r"\bhf_[A-Za-z0-9]{20,}", 0),
        // key=value / "key": "value" for secret-ish keys.
        r(
            r#"(?i)((?:api[_-]?key|apikey|access[_-]?token|refresh[_-]?token|auth[_-]?token|token|secret|client[_-]?secret|password|passwd|pwd|dsn|pairing[_-]?code)["']?\s*[:=]\s*["']?)[^\s"',;&}]+"#,
            1,
        ),
        // Credentials in URLs: scheme://user:pass@host.
        r(r"(?i)(\b[a-z][a-z0-9+.-]*://)[^/\s:@]+:[^/\s@]+@", 1),
        // E-mail addresses.
        r(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b", 0),
    ]
});

/// Redacts API keys, bearer tokens, JWTs, secrets in `key=value` pairs, URL
/// credentials and e-mail addresses. Idempotent.
pub fn redact_text(input: &str) -> String {
    let mut out = input.to_string();
    for rule in RULES.iter() {
        if !rule.re.is_match(&out) {
            continue;
        }
        out = rule
            .re
            .replace_all(&out, |c: &Captures<'_>| {
                let prefix = if rule.keep > 0 { c.get(rule.keep).map_or("", |m| m.as_str()) } else { "" };
                // Don't re-redact our own marker.
                if c[0].ends_with(REDACTED) {
                    return c[0].to_string();
                }
                format!("{prefix}{REDACTED}")
            })
            .into_owned();
    }
    out
}

/// Replaces the home directory with `~` (forward and backslash forms).
pub fn redact_home(input: &str, home: Option<&std::path::Path>) -> String {
    let Some(home) = home.and_then(|h| h.to_str()).filter(|h| h.len() > 1) else {
        return input.to_string();
    };
    let home = home.trim_end_matches(['/', '\\']);
    let mut out = input.replace(home, "~");
    let alt = home.replace('\\', "/");
    if alt != home {
        out = out.replace(&alt, "~");
    }
    out
}

const SECRET_KEY_PARTS: &[&str] =
    &["key", "token", "secret", "password", "passwd", "dsn", "credential", "auth", "cookie", "pairing"];

fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    // `keyboard`, `hotkey`, `shortcut_key` style settings are not secrets.
    if k.contains("hotkey") || k.contains("keyboard") || k.contains("shortcut") || k.ends_with("_keys") {
        return false;
    }
    SECRET_KEY_PARTS.iter().any(|p| k.contains(p))
}

/// Settings JSON without secrets: values of secret-looking keys become
/// [`REDACTED`], every remaining string goes through [`redact_text`] and
/// [`redact_home`].
pub fn redact_settings(value: &Value, home: Option<&std::path::Path>) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if is_secret_key(k) && !v.is_null() && !v.is_boolean() {
                        Value::String(REDACTED.into())
                    } else {
                        redact_settings(v, home)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|v| redact_settings(v, home)).collect()),
        Value::String(s) => Value::String(redact_home(&redact_text(s), home)),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_tokens_keys_and_emails() {
        let cases = [
            ("Authorization: Bearer abc.DEF-123_xyz", "Authorization: Bearer ‹redacted›"),
            ("key sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA end", "key ‹redacted› end"),
            ("openai sk-proj-abcdefghijklmnop1234", "openai ‹redacted›"),
            ("gh ghp_abcdefghijklmnopqrstuvwxyz0123", "gh ‹redacted›"),
            ("mail bartel@example.com now", "mail ‹redacted› now"),
            ("api_key=hunter2&x=1", "api_key=‹redacted›&x=1"),
            (r#"{"access_token": "abc123"}"#, r#"{"access_token": "‹redacted›"}"#),
            ("https://user:pa55@host/x", "https://‹redacted›host/x"),
            ("aws AKIAABCDEFGHIJKLMNOP", "aws ‹redacted›"),
            ("jwt eyJhbGciOi.eyJzdWIiOiIx.SflKxwRJSMeK", "jwt ‹redacted›"),
            ("dsn=https://abc@o1.ingest.sentry.io/1", "dsn=‹redacted›"),
        ];
        for (input, want) in cases {
            assert_eq!(redact_text(input), want, "input: {input}");
        }
    }

    #[test]
    fn leaves_normal_text_alone() {
        let s = "dictation finished len=42 model=parakeet-ultra-q8 id=0190a6b2-0000-7000-8000-000000000000";
        assert_eq!(redact_text(s), s);
        assert_eq!(redact_text("tokens=12 max_tokens=5 tokenizer ok"), "tokens=12 max_tokens=5 tokenizer ok");
        assert_eq!(redact_text("token=abc"), "token=‹redacted›");
    }

    #[test]
    fn idempotent() {
        let once = redact_text("Bearer abcdef api_key=xyz me@x.io");
        assert_eq!(redact_text(&once), once);
    }

    #[test]
    fn home_is_replaced() {
        let home = std::path::Path::new("/Users/alice");
        assert_eq!(redact_home("/Users/alice/Library/x.log", Some(home)), "~/Library/x.log");
        let win = std::path::Path::new(r"C:\Users\alice");
        assert_eq!(redact_home(r"C:\Users\alice\AppData", Some(win)), r"~\AppData");
    }

    #[test]
    fn settings_without_secrets() {
        let v = serde_json::json!({
            "llm": {"provider": "openai", "api_key": "sk-proj-abcdefghijklmnopqrstu", "model": "gpt"},
            "diagnostics": {"crash_reports": {"enabled": true, "dsn": "https://k@sentry/1"}},
            "shortcuts": {"hotkey": "Alt+Space"},
            "sync": {"pairing_code": "1234-5678", "path": "/Users/alice/Sync"},
            "notes": "contact me@x.io",
        });
        let r = redact_settings(&v, Some(std::path::Path::new("/Users/alice")));
        let s = r.to_string();
        assert!(!s.contains("sk-proj"));
        assert!(!s.contains("sentry"));
        assert!(!s.contains("1234-5678"));
        assert!(!s.contains("me@x.io"));
        assert_eq!(r["shortcuts"]["hotkey"], "Alt+Space");
        assert_eq!(r["llm"]["model"], "gpt");
        assert_eq!(r["diagnostics"]["crash_reports"]["enabled"], true);
        assert_eq!(r["sync"]["path"], "~/Sync");
    }
}
