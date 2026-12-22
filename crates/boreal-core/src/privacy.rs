// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Privacy-preserving diagnostic sanitisation.
//!
//! Diagnostic reports are sanitised by default before preview, copy or save.
//! The sanitiser removes or redacts usernames and home paths, hostnames, IP and
//! MAC addresses, hardware/device identifiers, authentication tokens, API keys,
//! cookies, credentials, sensitive environment values, private repository URLs
//! and sensitive URL query parameters.

use regex::{Captures, Regex};

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid diagnostics redaction regex")
}

fn sanitize_url(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("ssh://")
        || lower.starts_with("git://")
        || lower.starts_with("git+ssh://")
        || lower.starts_with("git@")
    {
        return "[redacted-url]".to_string();
    }
    if let Some((_scheme, rest)) = url.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.contains('@') {
            return "[redacted-url]".to_string();
        }
    }
    let (before_frag, frag) = match url.split_once('#') {
        Some((a, b)) => (a, Some(b)),
        None => (url, None),
    };
    let (base, query) = match before_frag.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (before_frag, None),
    };
    let Some(query) = query else {
        return url.to_string();
    };
    let mut changed = false;
    let params: Vec<String> = query
        .split('&')
        .map(|param| {
            if let Some((key, value)) = param.split_once('=') {
                let key_lc = key.to_ascii_lowercase();
                let sensitive_key = [
                    "token",
                    "key",
                    "secret",
                    "pass",
                    "pwd",
                    "auth",
                    "sig",
                    "session",
                    "sid",
                    "cookie",
                    "credential",
                    "code",
                ]
                .iter()
                .any(|needle| key_lc.contains(needle));
                let token_like = value.len() >= 16
                    && value
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-._~+/=".contains(c))
                    && value.chars().any(|c| c.is_ascii_digit())
                    && value.chars().any(|c| c.is_ascii_alphabetic());
                if sensitive_key || token_like {
                    changed = true;
                    format!("{key}=[redacted]")
                } else {
                    param.to_string()
                }
            } else {
                param.to_string()
            }
        })
        .collect();
    if !changed {
        return url.to_string();
    }
    let mut out = format!("{base}?{}", params.join("&"));
    if let Some(fragment) = frag {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

fn is_sensitive_env_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    matches!(
        key.as_str(),
        "USER" | "USERNAME" | "LOGNAME" | "HOSTNAME" | "EMAIL"
    ) || key.ends_with("TOKEN")
        || key.ends_with("_KEY")
        || key.contains("SECRET")
        || key.contains("PASSWORD")
        || key.contains("PASSWD")
        || key.contains("API_KEY")
        || key.contains("APIKEY")
        || key.contains("PRIVATE_KEY")
        || key.contains("CREDENTIAL")
        || key.contains("COOKIE")
        || key.contains("SESSION")
        || key.starts_with("AWS_")
        || key.starts_with("GH_")
        || key.starts_with("GITHUB_")
        || key.starts_with("OPENAI_")
        || key.starts_with("ANTHROPIC_")
}

/// Sanitise a diagnostic report before it is shown, copied or saved.
///
/// The function is deterministic for a given input string. Placeholders are
/// intentionally obvious (`[redacted]`, `[redacted-url]`, `[redacted-token]`,
/// `[user]`, `[ip]`, `[mac]`, `[email]`, `[id]`) so reviewers can see what was
/// removed without exposing the original value.
pub fn sanitize_diagnostics(input: &str) -> String {
    let mut out = input.replace("\r\n", "\n").replace('\r', "\n");

    // Private repository/remote URL lines are redacted completely.
    let repo_url_line = re(
        r"(?im)^(\s*[A-Za-z0-9_.-]*(?:(?:repo(?:sitory)?|remote)[-_ ]?(?:url|uri)|private[-_ ]?(?:repo|url|uri))\s*[:=]\s*).*$",
    );
    out = repo_url_line
        .replace_all(&out, "${1}[redacted-url]")
        .into_owned();

    // Sensitive key/value lines (hostnames, serials, credentials, cookies, etc.).
    let sensitive_lines = [
        r"(?im)^(\s*(?:hostname|host\s+name|host|nodename|machine[-_ ]?id|boot[-_ ]?id|serial|serial\s+number|serial_number|product\s+serial|board\s+serial|product_uuid|system\s+uuid|hardware\s+uuid|uuid|disk\s+serial)\s*[:=]\s*).*$",
        r"(?im)^(\s*(?:username|user\s+name|user|login|owner|email|e-mail)\s*[:=]\s*).*$",
        r"(?im)^(\s*(?:password|passwd|pwd|token|api[-_ ]?key|apikey|secret|client[-_ ]?secret|access[-_ ]?token|refresh[-_ ]?token|session[-_ ]?id|session|cookie|set-cookie|authorization|proxy-authorization|credential|credentials|private[-_ ]?key|ssh[-_ ]?key|gpg[-_ ]?passphrase|auth[-_ ]?token)\s*[:=]\s*).*$",
    ];
    for pattern in sensitive_lines {
        out = re(pattern).replace_all(&out, "${1}[redacted]").into_owned();
    }

    // Passwords echoed in prompts such as "[sudo] password for alice:".
    let password_for = re(r"(?i)(password\s+for\s+)([^\s:,]+)");
    out = password_for
        .replace_all(&out, "${1}[redacted]")
        .into_owned();

    // SCP-style Git URLs before email redaction.
    let scp_repo = re(r"(?i)\b(?:git|ssh)@[A-Za-z0-9.-]+:[^\s]+");
    out = scp_repo.replace_all(&out, "[redacted-url]").into_owned();

    // URLs: preserve non-sensitive query parameters but redact sensitive values,
    // credentials and non-HTTP(S) repository schemes.
    let url_re = re(r#"(?i)\b(?:https?|ssh|git)://[^\s<>"')]+"#);
    out = url_re
        .replace_all(&out, |caps: &Captures| sanitize_url(&caps[0]))
        .into_owned();

    // Usernames in Unix and Windows home paths.
    let unix_home = re(r#"(?i)(/home/|/Users/|/var/home/)[^/\s:,"']+"#);
    out = unix_home.replace_all(&out, "${1}[user]").into_owned();
    let win_home = re(r#"(?i)([A-Za-z]:\\Users\\)[^\\\s:,"']+"#);
    out = win_home.replace_all(&out, "${1}[user]").into_owned();

    // Email addresses.
    let email = re(r"(?i)\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b");
    out = email.replace_all(&out, "[email]").into_owned();

    // MAC addresses before IP addresses.
    let mac = re(r"(?i)\b(?:[0-9a-f]{2}[:-]){5}[0-9a-f]{2}\b");
    out = mac.replace_all(&out, "[mac]").into_owned();

    // IPv4 addresses.
    let ipv4 = re(r"\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b");
    out = ipv4.replace_all(&out, "[ip]").into_owned();

    // IPv6 addresses (require '::' or at least three colon-separated groups so
    // timestamps such as 02:51:48 are not mistaken for addresses).
    let ipv6_leading = re(r"(?i)(^|[\s\[(])::(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,7})?");
    out = ipv6_leading.replace_all(&out, "${1}[ip]").into_owned();
    let ipv6 = re(
        r"(?i)\b(?:[0-9a-f]{1,4}:){1,7}:(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6})?|\b(?:[0-9a-f]{1,4}:){3,7}[0-9a-f]{1,4}",
    );
    out = ipv6.replace_all(&out, "[ip]").into_owned();

    // UUIDs / device identifiers.
    let uuid = re(r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b");
    out = uuid.replace_all(&out, "[id]").into_owned();

    // Common credential/token shapes.
    let tokens = re(
        r"(?i)\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{16,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{20,}|xox[baprs]-[A-Za-z0-9-]{10,})\b",
    );
    out = tokens.replace_all(&out, "[redacted-token]").into_owned();
    let jwt = re(r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b");
    out = jwt.replace_all(&out, "[redacted-token]").into_owned();
    let auth_scheme = re(r"(?i)\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}");
    out = auth_scheme
        .replace_all(&out, "${1} [redacted]")
        .into_owned();

    // Sensitive KEY=VALUE environment or shell-style assignments.
    let env_assign = re(r"(?m)^(\s*(?:export\s+)?)([A-Z][A-Z0-9_]*)(\s*=\s*)(.*)$");
    out = env_assign
        .replace_all(&out, |caps: &Captures| {
            let key = &caps[2];
            if is_sensitive_env_key(key) {
                format!("{}{}{}[redacted]", &caps[1], key, &caps[3])
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_synthetic_sensitive_diagnostics_but_keeps_useful_fields() {
        let input = "\
boreal-gui 0.3.6
gtk_version: 4.24.2
hostname: jayc-laptop
user: jayc
home: /home/jayc/.cache/boreal
windows_home: C:\\Users\\jayc\\AppData
ipv4: 192.168.1.42
ipv6: fe80::1ff:fe23:4567:890a
mac: aa:bb:cc:dd:ee:ff
serial: ABC123XYZ
machine-id: 0123456789abcdef0123456789abcdef
uuid: 123e4567-e89b-12d3-a456-426614174000
device_ref: 123e4567-e89b-12d3-a456-426614174000
Authorization: Bearer abcdefghijklmnop
cookie: sessionid=verysecretcookie
api_key: sk-abcdefghijklmnop
token_line: ghp_1234567890abcdefghijklmnop
https://user:secret@git.example.com/team/private.git
https://example.org/api?token=supersecret&page=1
https://example.org/browse?q=boreal&page=2
private_repo_url: https://git.example.com/team/secret.git
git@github.com:jrixalo/private-repo.git
contact: jane@example.com
API_KEY=sk-abcdefghijklmnop
USER=jayc
GH_TOKEN=ghp_1234567890abcdefghijklmnop
BOREAL_INTERNAL_ASKPASS_TOKEN=tok_secret_value
[sudo] password for jayc:
catalog_generation: g11
apps_indexed: 57744
color_scheme: Dark
";
        let out = sanitize_diagnostics(input);
        for secret in [
            "jayc-laptop",
            "jayc",
            "192.168.1.42",
            "fe80::",
            "aa:bb:cc:dd:ee:ff",
            "ABC123XYZ",
            "0123456789abcdef0123456789abcdef",
            "123e4567-e89b-12d3-a456-426614174000",
            "abcdefghijklmnop",
            "verysecretcookie",
            "sk-abc",
            "ghp_1234567890",
            "user:secret",
            "supersecret",
            "private-repo.git",
            "jane@example.com",
            "tok_secret_value",
        ] {
            assert!(
                !out.contains(secret),
                "sensitive value {secret:?} leaked in:\n{out}"
            );
        }
        assert!(out.contains("boreal-gui 0.3.6"));
        assert!(out.contains("gtk_version: 4.24.2"));
        assert!(out.contains("catalog_generation: g11"));
        assert!(out.contains("apps_indexed: 57744"));
        assert!(out.contains("color_scheme: Dark"));
        assert!(
            out.contains("page=2"),
            "non-sensitive query params remain useful:\n{out}"
        );
        assert!(out.contains("/home/[user]/.cache/boreal"));
        assert!(out.contains("[redacted-url]"));
        assert!(out.contains("[redacted]"));
        assert!(out.contains("[ip]"));
        assert!(out.contains("[mac]"));
        assert!(out.contains("[email]"));
        assert!(out.contains("[id]"));
    }

    #[test]
    fn does_not_redact_ordinary_timestamps_or_versions() {
        let input = "last_sync_at: 2026-12-23 02:51:48\nversion: 0.3.6\ngeneration: g11\n";
        let out = sanitize_diagnostics(input);
        assert_eq!(out, input);
    }
}
