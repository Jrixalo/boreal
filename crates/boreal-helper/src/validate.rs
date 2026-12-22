// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Zero-trust input validators and safe FD staging for `boreal-helper`.
//!
//! Every untrusted argument crossing `dev.boreal.Helper1` is validated against
//! strict allowlists here before any filesystem write or subprocess execution.

use ini::{Ini, ParseOption};
use regex::Regex;
use rustix::fs::{FileType, Mode, fchmod, fstat, statvfs};
use rustix::io::pread;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::fd::BorrowedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use thiserror::Error;
use uuid::Uuid;

/// Maximum permitted raw `.repo` INI payload (64 KiB).
pub const MAX_REPO_INI_BYTES: usize = 64 * 1024;

/// Default maximum permitted staged RPM size (1 GiB).
pub const DEFAULT_MAX_RPM_BYTES: u64 = 1024 * 1024 * 1024;

/// Standard 4-byte RPM v3/v4 lead magic (`0xED 0xAB 0xEE 0xDB`).
pub const RPM_LEAD_MAGIC: [u8; 4] = [0xed, 0xab, 0xee, 0xdb];

/// Allowed local GPG keyring prefix on Fedora 45 (`boreal_core::paths::FEDORA_GPG_DIR`).
const ALLOWED_LOCAL_GPGKEY_PREFIX: &str = "file:///usr/share/pki/rpm-gpg/";

/// Allowed keys inside a sanitized third-party `.repo` section.
const ALLOWED_REPO_KEYS: &[&str] = &[
    "name",
    "baseurl",
    "metalink",
    "mirrorlist",
    "gpgcheck",
    "gpgkey",
    "enabled",
    "metadata_expire",
];

/// Known `containers-transports(5)` and URI schemes forbidden in `bootc switch` refs.
const FORBIDDEN_OCI_TRANSPORTS: &[&str] = &[
    "oci-archive:",
    "oci:",
    "dir:",
    "docker-daemon:",
    "docker-archive:",
    "docker:",
    "containers-storage:",
    "ostree:",
    "sif:",
    "tarball:",
    "http:",
    "https:",
    "file:",
];

static COPR_SPEC_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(@?[a-zA-Z0-9][a-zA-Z0-9._-]*)/([a-zA-Z0-9][a-zA-Z0-9._-]*)\z")
        .expect("valid COPR regex")
});

static REPO_SLUG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z0-9][a-z0-9._-]{0,47}\z").expect("valid slug regex"));

static REPO_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}\z").expect("valid repo id regex")
});

static GPG_KEY_FILENAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[a-zA-Z0-9][a-zA-Z0-9._+-]{0,127}\z").expect("valid gpgkey filename regex")
});

static METADATA_EXPIRE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A([0-9]{1,12}[smhd]?|never)\z").expect("valid expire regex"));

static OCI_HOST_LABEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\z").expect("valid host label regex")
});

static OCI_REPO_SEG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[a-z0-9]+([._-][a-z0-9]+)*\z").expect("valid oci repo segment regex")
});

static OCI_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[a-zA-Z0-9_][a-zA-Z0-9._-]{0,127}\z").expect("valid tag regex")
});

static SHA256_LOWER_HEX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[0-9a-f]{64}\z").expect("valid sha256 regex"));

/// Structured validation failures returned by zero-trust validators.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ValidationError {
    #[error(
        "invalid COPR spec `{0}`: must match `(@?owner)/project` without path traversal or shell characters"
    )]
    InvalidCoprSpec(String),

    #[error("repository INI payload exceeds 64 KiB limit ({actual} bytes) or is empty")]
    RepoSizeInvalid { actual: usize },

    #[error("repository INI payload is not valid UTF-8 or contains forbidden control bytes")]
    InvalidUtf8OrControl,

    #[error("invalid repository slug `{0}`: must match ^[a-z0-9][a-z0-9._-]{{0,47}}$")]
    InvalidSlug(String),

    #[error("invalid repository ID `{0}`")]
    InvalidRepoId(String),

    #[error("failed to parse repository INI: {0}")]
    IniParseError(String),

    #[error("repository INI must contain exactly one section (found {found})")]
    InvalidSectionCount { found: usize },

    #[error("repository INI must not contain keys outside a section")]
    SectionlessKeysForbidden,

    #[error("repository ID `{0}` collides with an existing configured repository")]
    RepoIdCollision(String),

    #[error("duplicate key `{0}` in repository INI")]
    DuplicateRepoKey(String),

    #[error("disabling GPG signature verification (`gpgcheck={0}`) is forbidden")]
    ForbiddenGpgCheckDisabled(String),

    #[error("disabling TLS verification (`sslverify={0}`) is forbidden")]
    ForbiddenSslVerifyDisabled(String),

    #[error("repository INI key `{0}` is not in the strict allowlist")]
    ForbiddenRepoKey(String),

    #[error("repository INI must explicitly set `gpgcheck=1`")]
    MissingGpgCheck,

    #[error("repository INI must include a non-empty `name`")]
    MissingRepoName,

    #[error(
        "repository INI must specify at least one HTTPS `baseurl`, `metalink`, or `mirrorlist`"
    )]
    MissingRepoUrl,

    #[error("invalid value for repository key `{key}`: {reason}")]
    InvalidRepoValue { key: String, reason: String },

    #[error("repository URL `{0}` must use https:// with a valid host and no path traversal")]
    InsecureRepoUrl(String),

    #[error("gpgkey `{0}` must use https:// or file:///usr/share/pki/rpm-gpg/<file>")]
    InvalidGpgKey(String),

    #[error("forbidden OCI transport prefix in image reference `{0}`")]
    ForbiddenOciTransport(String),

    #[error("invalid OCI image reference `{0}`: expected registry/repo(:tag|@sha256:hex)")]
    InvalidOciImageRef(String),

    #[error("invalid systemd-sysext action `{0}`: allowed values are merge, unmerge, refresh")]
    InvalidSysextAction(String),

    #[error("RPM file descriptor must refer to a regular file (S_ISREG)")]
    RpmNotRegularFile,

    #[error("RPM size {size} bytes is invalid (must be 4..={max_bytes} bytes)")]
    RpmSizeInvalid { size: u64, max_bytes: u64 },

    #[error("file does not start with valid RPM lead magic (0xed 0xab 0xee 0xdb)")]
    RpmInvalidMagic,

    #[error("expected SHA-256 must be a 64-character hexadecimal string")]
    InvalidSha256Hex,

    #[error("staged RPM SHA-256 mismatch (expected {expected}, got {actual})")]
    RpmSha256Mismatch { expected: String, actual: String },

    #[error(
        "insufficient free disk space in staging directory (need {needed} bytes, available {available} bytes)"
    )]
    InsufficientDiskSpace { needed: u64, available: u64 },

    #[error("staging I/O error: {0}")]
    Io(String),
}

impl From<ValidationError> for zbus::fdo::Error {
    fn from(err: ValidationError) -> Self {
        match err {
            ValidationError::Io(_) | ValidationError::InsufficientDiskSpace { .. } => {
                zbus::fdo::Error::Failed(err.to_string())
            }
            _ => zbus::fdo::Error::InvalidArgs(err.to_string()),
        }
    }
}

/// Validate a COPR `owner/project` or `@group/project` specification.
///
/// Enforces `^(@?[a-zA-Z0-9][a-zA-Z0-9._-]*)/([a-zA-Z0-9][a-zA-Z0-9._-]*)$`,
/// rejecting `.`, `..`, NUL, whitespace, shell metacharacters, and leading `-`,
/// while allowing `@group/project` and versioned names like `user/my-pkg_1.0`.
pub fn validate_copr_spec(spec: &str) -> Result<(&str, &str), ValidationError> {
    if spec.is_empty()
        || spec.len() > 200
        || spec.contains('\0')
        || spec.contains("..")
        || spec.chars().any(char::is_whitespace)
    {
        return Err(ValidationError::InvalidCoprSpec(spec.to_string()));
    }

    let Some(caps) = COPR_SPEC_RE.captures(spec) else {
        return Err(ValidationError::InvalidCoprSpec(spec.to_string()));
    };

    let owner = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let project = caps.get(2).map(|m| m.as_str()).unwrap_or("");

    let owner_bare = owner.strip_prefix('@').unwrap_or(owner);
    if owner_bare == "."
        || owner_bare == ".."
        || project == "."
        || project == ".."
        || owner_bare.contains("..")
        || project.contains("..")
    {
        return Err(ValidationError::InvalidCoprSpec(spec.to_string()));
    }

    Ok((owner, project))
}

/// Validate a repository slug (`^[a-z0-9][a-z0-9._-]{0,47}$`) and return its canonical
/// filename `boreal-<slug>.repo`.
pub fn repo_filename_for_slug(slug: &str) -> Result<String, ValidationError> {
    if !REPO_SLUG_RE.is_match(slug) || slug.contains("..") {
        return Err(ValidationError::InvalidSlug(slug.to_string()));
    }
    Ok(format!("boreal-{slug}.repo"))
}

/// Validate a standalone repository ID (`[repo_id]`).
pub fn validate_repo_id(repo_id: &str) -> Result<&str, ValidationError> {
    if !REPO_ID_RE.is_match(repo_id) || repo_id.contains("..") {
        return Err(ValidationError::InvalidRepoId(repo_id.to_string()));
    }
    Ok(repo_id)
}

/// Strictly validate and sanitize a raw `.repo` INI payload.
///
/// Returns `Ok((repo_id, canonical_ini))` on success, where `repo_id` is the single
/// validated section name and `canonical_ini` is the freshly emitted, allowlist-only
/// INI file content ready to write to `boreal-<slug>.repo`.
pub fn validate_and_sanitize_repo_ini(
    raw: &[u8],
    slug: &str,
    existing_repo_ids: &[String],
) -> Result<(String, String), ValidationError> {
    if raw.is_empty() || raw.len() > MAX_REPO_INI_BYTES {
        return Err(ValidationError::RepoSizeInvalid { actual: raw.len() });
    }

    // Validate slug up front so callers always enforce `boreal-<slug>.repo`.
    let _filename = repo_filename_for_slug(slug)?;

    let text = std::str::from_utf8(raw).map_err(|_| ValidationError::InvalidUtf8OrControl)?;
    if text
        .bytes()
        .any(|b| b == 0 || b == 0x7f || (b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t')))
    {
        return Err(ValidationError::InvalidUtf8OrControl);
    }

    // Count raw `[section]` headers BEFORE `rust-ini` parsing so duplicate identical
    // section headers (e.g., two `[myrepo]` blocks) cannot be silently merged.
    let mut raw_section_headers = 0usize;
    let mut seen_first_section = false;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') {
            if !trimmed.ends_with(']') {
                return Err(ValidationError::IniParseError(
                    "malformed section header".to_string(),
                ));
            }
            raw_section_headers += 1;
            seen_first_section = true;
        } else if !seen_first_section {
            return Err(ValidationError::SectionlessKeysForbidden);
        }
    }
    if raw_section_headers != 1 {
        return Err(ValidationError::InvalidSectionCount {
            found: raw_section_headers,
        });
    }

    let parse_opt = ParseOption {
        enabled_quote: false,
        enabled_escape: false,
        enabled_indented_mutiline_value: false,
        enabled_preserve_key_leading_whitespace: false,
    };
    let parsed = Ini::load_from_str_opt(text, parse_opt)
        .map_err(|e| ValidationError::IniParseError(e.to_string()))?;

    if !parsed.general_section().is_empty() {
        return Err(ValidationError::SectionlessKeysForbidden);
    }

    let sections: Vec<(&str, &ini::Properties)> = parsed
        .iter()
        .filter_map(|(sec, props)| sec.map(|s| (s, props)))
        .collect();
    if sections.len() != 1 {
        return Err(ValidationError::InvalidSectionCount {
            found: sections.len(),
        });
    }

    let (raw_repo_id, props) = sections[0];
    let repo_id = validate_repo_id(raw_repo_id.trim())?.to_string();

    // Reject collisions with any existing repo ID (case-insensitive to block `[Fedora]` shadowing `[fedora]`).
    let repo_id_lower = repo_id.to_ascii_lowercase();
    if existing_repo_ids
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&repo_id_lower))
    {
        return Err(ValidationError::RepoIdCollision(repo_id));
    }

    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut sanitized: BTreeMap<String, String> = BTreeMap::new();

    for (raw_key, raw_val) in props.iter() {
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();

        if val.contains('\n') || val.contains('\r') || val.contains('\0') {
            return Err(ValidationError::InvalidUtf8OrControl);
        }

        if !seen_keys.insert(key.clone()) {
            return Err(ValidationError::DuplicateRepoKey(key));
        }

        if key == "sslverify" {
            if is_false_bool(val) {
                return Err(ValidationError::ForbiddenSslVerifyDisabled(val.to_string()));
            }
            return Err(ValidationError::ForbiddenRepoKey(key));
        }

        if !ALLOWED_REPO_KEYS.contains(&key.as_str()) {
            return Err(ValidationError::ForbiddenRepoKey(key));
        }

        match key.as_str() {
            "name" => {
                if val.is_empty() || val.len() > 256 || val.starts_with('[') {
                    return Err(ValidationError::InvalidRepoValue {
                        key,
                        reason: "must be 1..=256 printable chars and not start with `[`"
                            .to_string(),
                    });
                }
                sanitized.insert(key, val.to_string());
            }
            "gpgcheck" => {
                if is_false_bool(val) {
                    return Err(ValidationError::ForbiddenGpgCheckDisabled(val.to_string()));
                }
                if !is_true_bool(val) {
                    return Err(ValidationError::InvalidRepoValue {
                        key,
                        reason: "must be `1`".to_string(),
                    });
                }
                sanitized.insert(key, "1".to_string());
            }
            "enabled" => {
                let normalized = if is_true_bool(val) {
                    "1"
                } else if is_false_bool(val) {
                    "0"
                } else {
                    return Err(ValidationError::InvalidRepoValue {
                        key,
                        reason: "must be boolean (`0` or `1`)".to_string(),
                    });
                };
                sanitized.insert(key, normalized.to_string());
            }
            "baseurl" => {
                let urls: Vec<&str> = val
                    .split(|c: char| c.is_ascii_whitespace() || c == ',')
                    .filter(|s| !s.is_empty())
                    .collect();
                if urls.is_empty() {
                    return Err(ValidationError::InvalidRepoValue {
                        key,
                        reason: "must contain at least one https:// URL".to_string(),
                    });
                }
                for u in &urls {
                    validate_https_repo_url(u)?;
                }
                sanitized.insert(key, urls.join(" "));
            }
            "metalink" | "mirrorlist" => {
                if val.contains(|c: char| c.is_ascii_whitespace() || c == ',') {
                    return Err(ValidationError::InsecureRepoUrl(val.to_string()));
                }
                validate_https_repo_url(val)?;
                sanitized.insert(key, val.to_string());
            }
            "gpgkey" => {
                let keys: Vec<&str> = val
                    .split(|c: char| c.is_ascii_whitespace() || c == ',')
                    .filter(|s| !s.is_empty())
                    .collect();
                if keys.is_empty() {
                    return Err(ValidationError::InvalidGpgKey(val.to_string()));
                }
                for k in &keys {
                    validate_gpgkey_entry(k)?;
                }
                sanitized.insert(key, keys.join(" "));
            }
            "metadata_expire" => {
                if !METADATA_EXPIRE_RE.is_match(val) {
                    return Err(ValidationError::InvalidRepoValue {
                        key,
                        reason: "must match dnf duration syntax (e.g., 6h, 1d, 3600, never)"
                            .to_string(),
                    });
                }
                sanitized.insert(key, val.to_string());
            }
            _ => unreachable!("key already checked against allowlist"),
        }
    }

    if !sanitized.contains_key("name") {
        return Err(ValidationError::MissingRepoName);
    }
    if sanitized.get("gpgcheck").map(String::as_str) != Some("1") {
        return Err(ValidationError::MissingGpgCheck);
    }
    if !sanitized.contains_key("baseurl")
        && !sanitized.contains_key("metalink")
        && !sanitized.contains_key("mirrorlist")
    {
        return Err(ValidationError::MissingRepoUrl);
    }

    // Emit canonical sanitized INI in deterministic key order.
    let mut out = String::new();
    out.push('[');
    out.push_str(&repo_id);
    out.push_str("]\n");
    for key in [
        "name",
        "baseurl",
        "metalink",
        "mirrorlist",
        "enabled",
        "gpgcheck",
        "gpgkey",
        "metadata_expire",
    ] {
        if let Some(val) = sanitized.get(key) {
            out.push_str(key);
            out.push('=');
            out.push_str(val);
            out.push('\n');
        }
    }

    Ok((repo_id, out))
}

fn is_true_bool(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

fn is_false_bool(v: &str) -> bool {
    matches!(
        v.to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn validate_https_repo_url(raw: &str) -> Result<(), ValidationError> {
    let Some(rest) = raw.strip_prefix("https://") else {
        return Err(ValidationError::InsecureRepoUrl(raw.to_string()));
    };
    if rest.is_empty()
        || raw.len() > 2048
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ValidationError::InsecureRepoUrl(raw.to_string()));
    }

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let path_and_query = &rest[authority_end..];

    // Reject empty authority or embedded credentials (`user@host`).
    if authority.is_empty() || authority.contains('@') {
        return Err(ValidationError::InsecureRepoUrl(raw.to_string()));
    }

    validate_registry_or_host_authority(authority, false)
        .map_err(|_| ValidationError::InsecureRepoUrl(raw.to_string()))?;

    // Reject path traversal sequences in the URL path.
    let path_only = path_and_query.split(['?', '#']).next().unwrap_or("");
    if path_only.split('/').any(|seg| seg == "..")
        || path_only.to_ascii_lowercase().contains("%2e%2e")
        || path_only.contains('\\')
    {
        return Err(ValidationError::InsecureRepoUrl(raw.to_string()));
    }

    Ok(())
}

fn validate_gpgkey_entry(raw: &str) -> Result<(), ValidationError> {
    if raw.starts_with("https://") {
        validate_https_repo_url(raw).map_err(|_| ValidationError::InvalidGpgKey(raw.to_string()))
    } else if let Some(filename) = raw.strip_prefix(ALLOWED_LOCAL_GPGKEY_PREFIX) {
        if filename.is_empty()
            || filename.contains("..")
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains('%')
            || !GPG_KEY_FILENAME_RE.is_match(filename)
        {
            return Err(ValidationError::InvalidGpgKey(raw.to_string()));
        }
        Ok(())
    } else {
        Err(ValidationError::InvalidGpgKey(raw.to_string()))
    }
}

/// Validate an OCI container image reference for `bootc switch --transport registry -- <ref>`.
///
/// Explicitly rejects all `containers-transports` prefixes (`oci-archive:`, `dir:`,
/// `docker-daemon:`, `containers-storage:`, etc.), leading `-`, whitespace, and `..`,
/// requiring clean `registry/repo(:tag|@sha256:hex)` syntax.
pub fn validate_oci_image_ref(image_ref: &str) -> Result<String, ValidationError> {
    if image_ref.is_empty()
        || image_ref.len() > 512
        || image_ref.starts_with('-')
        || image_ref.contains("..")
        || image_ref.contains('\\')
        || image_ref
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
    }

    let lower = image_ref.to_ascii_lowercase();
    for transport in FORBIDDEN_OCI_TRANSPORTS {
        if lower.starts_with(transport) {
            return Err(ValidationError::ForbiddenOciTransport(
                image_ref.to_string(),
            ));
        }
    }

    let Some((registry, rest)) = image_ref.split_once('/') else {
        return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
    };

    if registry.is_empty() || rest.is_empty() {
        return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
    }

    validate_registry_or_host_authority(registry, true)
        .map_err(|_| ValidationError::InvalidOciImageRef(image_ref.to_string()))?;

    // Separate optional `@sha256:<64hex>` digest first.
    let (repo_and_opt_tag, has_digest) = if let Some((left, digest)) = rest.split_once('@') {
        if digest.contains('@') {
            return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
        }
        let Some(hex_digest) = digest.strip_prefix("sha256:") else {
            return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
        };
        if !SHA256_LOWER_HEX_RE.is_match(hex_digest) {
            return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
        }
        (left, true)
    } else {
        (rest, false)
    };

    // Separate optional `:tag`.
    let (repo_path, has_tag) = if let Some((left, tag)) = repo_and_opt_tag.split_once(':') {
        if tag.contains(':') || tag.contains("..") || !OCI_TAG_RE.is_match(tag) {
            return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
        }
        (left, true)
    } else {
        (repo_and_opt_tag, false)
    };

    if !has_tag && !has_digest {
        return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
    }

    let segments: Vec<&str> = repo_path.split('/').collect();
    if segments.is_empty() || segments.len() > 8 {
        return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
    }
    for seg in segments {
        if !OCI_REPO_SEG_RE.is_match(seg) {
            return Err(ValidationError::InvalidOciImageRef(image_ref.to_string()));
        }
    }

    Ok(image_ref.to_string())
}

fn validate_registry_or_host_authority(authority: &str, allow_localhost: bool) -> Result<(), ()> {
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => {
            if p.contains(':')
                || p.is_empty()
                || p.len() > 5
                || !p.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(());
            }
            let parsed_port: u16 = p.parse().map_err(|_| ())?;
            if parsed_port == 0 {
                return Err(());
            }
            (h, Some(parsed_port))
        }
        None => (authority, None),
    };

    if host.is_empty() || host.len() > 253 {
        return Err(());
    }

    if host.eq_ignore_ascii_case("localhost") {
        return if allow_localhost || port.is_some() {
            Ok(())
        } else {
            Err(())
        };
    }

    // Require FQDN with at least one dot so bare transport names can never parse as a host.
    if !host.contains('.') {
        return Err(());
    }

    for label in host.split('.') {
        if label.is_empty() || !OCI_HOST_LABEL_RE.is_match(label) {
            return Err(());
        }
    }

    Ok(())
}

/// Strictly validate `systemd-sysext` action against `{merge, unmerge, refresh}`.
pub fn validate_sysext_action(action: &str) -> Result<&'static str, ValidationError> {
    match action {
        "merge" => Ok("merge"),
        "unmerge" => Ok("unmerge"),
        "refresh" => Ok("refresh"),
        _ => Err(ValidationError::InvalidSysextAction(action.to_string())),
    }
}

/// RAII guard that unconditionally unlinks a partially staged file unless disarmed.
struct UnlinkOnDrop {
    path: Option<PathBuf>,
}

impl UnlinkOnDrop {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) -> PathBuf {
        self.path.take().expect("guard not yet disarmed")
    }
}

impl Drop for UnlinkOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn decode_sha256_hex(expected_sha256: &str) -> Result<[u8; 32], ValidationError> {
    if expected_sha256.len() != 64 || !expected_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ValidationError::InvalidSha256Hex);
    }
    let decoded = hex::decode(expected_sha256).map_err(|_| ValidationError::InvalidSha256Hex)?;
    let arr: [u8; 32] = decoded
        .try_into()
        .map_err(|_| ValidationError::InvalidSha256Hex)?;
    Ok(arr)
}

/// Safely validate a caller-supplied RPM file descriptor and stream it into `stage_dir/<uuid>.rpm`.
///
/// Security invariants:
/// - Verifies `fstat(fd)` is a regular file (`S_ISREG` via `FileType::RegularFile`).
/// - Enforces `4 <= size <= max_bytes` both from `fstat()` AND live while streaming (blocking TOCTOU growth).
/// - Checks `statvfs(stage_dir)` free space before copying.
/// - Verifies RPM lead magic (`\xed\xab\xee\xdb`) BEFORE creating any destination file.
/// - Streams via `pread()` from offset `0` (does not depend on caller's FD seek offset).
/// - Computes SHA-256 on the fly and checks constant-time equality against `expected_sha256`.
/// - Creates destination with `O_CREAT | O_EXCL` (`create_new(true)`) and sets exact mode `0640` via `fchmod`.
/// - Unlinks destination immediately on any I/O, size, or SHA-256 mismatch error.
pub fn validate_rpm_fd_and_stage(
    fd: BorrowedFd<'_>,
    expected_sha256: &str,
    stage_dir: &Path,
    max_bytes: u64,
) -> Result<PathBuf, ValidationError> {
    let expected_bytes = decode_sha256_hex(expected_sha256)?;
    let expected_lower = expected_sha256.to_ascii_lowercase();

    let st = fstat(fd).map_err(|e| ValidationError::Io(format!("fstat failed: {e}")))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(ValidationError::RpmNotRegularFile);
    }

    let reported_size = u64::try_from(st.st_size)
        .map_err(|_| ValidationError::RpmSizeInvalid { size: 0, max_bytes })?;
    if reported_size < RPM_LEAD_MAGIC.len() as u64 || reported_size > max_bytes {
        return Err(ValidationError::RpmSizeInvalid {
            size: reported_size,
            max_bytes,
        });
    }

    let vfs = statvfs(stage_dir).map_err(|e| {
        ValidationError::Io(format!("statvfs({}) failed: {e}", stage_dir.display()))
    })?;
    let block_size = if vfs.f_frsize > 0 {
        vfs.f_frsize
    } else {
        vfs.f_bsize
    };
    let available = u128::from(vfs.f_bavail).saturating_mul(u128::from(block_size));
    if available < u128::from(reported_size) {
        return Err(ValidationError::InsufficientDiskSpace {
            needed: reported_size,
            available: u64::try_from(available).unwrap_or(u64::MAX),
        });
    }

    // Read first chunk via pread(offset=0) and verify RPM lead magic before touching disk.
    let mut buf = vec![0u8; 64 * 1024];
    let first_read = pread_exact_or_eof(fd, &mut buf, 0)?;
    if first_read < RPM_LEAD_MAGIC.len() || buf[..4] != RPM_LEAD_MAGIC {
        return Err(ValidationError::RpmInvalidMagic);
    }

    let dest_path = stage_dir.join(format!("{}.rpm", Uuid::now_v7()));
    let mut dest_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o640)
        .open(&dest_path)
        .map_err(|e| ValidationError::Io(format!("create staged rpm failed: {e}")))?;

    let mut guard = UnlinkOnDrop::new(dest_path);

    // Enforce exact 0640 regardless of process umask.
    fchmod(&dest_file, Mode::from_raw_mode(0o640))
        .map_err(|e| ValidationError::Io(format!("fchmod(0640) failed: {e}")))?;

    let mut hasher = Sha256::new();
    let mut total_read: u64 = 0;

    // Process the already-read initial chunk.
    total_read = total_read.saturating_add(first_read as u64);
    if total_read > max_bytes {
        return Err(ValidationError::RpmSizeInvalid {
            size: total_read,
            max_bytes,
        });
    }
    hasher.update(&buf[..first_read]);
    dest_file
        .write_all(&buf[..first_read])
        .map_err(|e| ValidationError::Io(format!("write staged rpm failed: {e}")))?;

    // Stream remaining bytes via pread(), enforcing live max_bytes bound against TOCTOU growth.
    loop {
        let remaining = max_bytes.saturating_sub(total_read);
        if remaining == 0 {
            // Probe 1 byte past max_bytes to ensure the file did not grow past the cap.
            let mut probe = [0u8; 1];
            let extra = pread_retry(fd, &mut probe, total_read)?;
            if extra > 0 {
                return Err(ValidationError::RpmSizeInvalid {
                    size: total_read.saturating_add(1),
                    max_bytes,
                });
            }
            break;
        }

        let to_read = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        let n = pread_retry(fd, &mut buf[..to_read], total_read)?;
        if n == 0 {
            break;
        }

        total_read = total_read.saturating_add(n as u64);
        hasher.update(&buf[..n]);
        dest_file
            .write_all(&buf[..n])
            .map_err(|e| ValidationError::Io(format!("write staged rpm failed: {e}")))?;
    }

    let actual_digest: [u8; 32] = hasher.finalize().into();
    if !ct_eq_32(&actual_digest, &expected_bytes) {
        return Err(ValidationError::RpmSha256Mismatch {
            expected: expected_lower,
            actual: hex::encode(actual_digest),
        });
    }

    dest_file
        .sync_all()
        .map_err(|e| ValidationError::Io(format!("sync staged rpm failed: {e}")))?;

    Ok(guard.disarm())
}

fn pread_retry(fd: BorrowedFd<'_>, buf: &mut [u8], offset: u64) -> Result<usize, ValidationError> {
    loop {
        match pread(fd, &mut *buf, offset) {
            Ok(n) => return Ok(n),
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(ValidationError::Io(format!("pread failed: {e}"))),
        }
    }
}

fn pread_exact_or_eof(
    fd: BorrowedFd<'_>,
    buf: &mut [u8],
    start_offset: u64,
) -> Result<usize, ValidationError> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = pread_retry(fd, &mut buf[filled..], start_offset + filled as u64)?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Seek;
    use std::os::fd::AsFd;
    use std::os::unix::fs::PermissionsExt;

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("boreal-helper-{prefix}-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // ==================== COPR validation tests ====================

    #[test]
    fn copr_accepts_valid_user_and_group_specs() {
        assert_eq!(
            validate_copr_spec("@copr/project"),
            Ok(("@copr", "project"))
        );
        assert_eq!(
            validate_copr_spec("user/my-pkg_1.0"),
            Ok(("user", "my-pkg_1.0"))
        );
        assert_eq!(
            validate_copr_spec("@fedora-llvm-team/llvm-snapshots_20.1"),
            Ok(("@fedora-llvm-team", "llvm-snapshots_20.1"))
        );
    }

    #[test]
    fn copr_rejects_red_team_attacks() {
        let attacks = [
            "../..",
            "../evil",
            "owner/..",
            "./evil",
            "owner/.",
            "owner/a..b",
            "@../evil",
            "-y/evil",
            "owner/-evil",
            "@-group/proj",
            "a/b;id",
            "a/b && id",
            "a/b|cat",
            "a/b$(id)",
            "a/b\0",
            "a/b\n",
            "a/b ",
            " a/b",
            "a/b/c",
            "",
            "/",
            "owner/",
            "/project",
            "@/project",
        ];
        for attack in attacks {
            assert!(
                validate_copr_spec(attack).is_err(),
                "COPR attack `{attack:?}` MUST be rejected"
            );
        }
    }

    // ==================== Repo INI validation tests ====================

    #[test]
    fn repo_ini_accepts_valid_https_and_fedora_gpgkey() {
        let raw = br#"
# Comment should be stripped cleanly
[example-thirdparty]
name = Example Third-Party Repo ($releasever)
baseurl = https://packages.example.com/fedora/$releasever/$basearch/
enabled = 1
gpgcheck = 1
gpgkey = https://packages.example.com/RPM-GPG-KEY-example file:///usr/share/pki/rpm-gpg/RPM-GPG-KEY-fedora-45-primary
metadata_expire = 6h
"#;
        let existing = vec!["fedora".to_string(), "updates".to_string()];
        let (repo_id, canonical) =
            validate_and_sanitize_repo_ini(raw, "example-1.0", &existing).expect("valid repo INI");

        assert_eq!(repo_id, "example-thirdparty");
        assert_eq!(
            repo_filename_for_slug("example-1.0").unwrap(),
            "boreal-example-1.0.repo"
        );
        assert!(canonical.starts_with("[example-thirdparty]\n"));
        assert!(canonical.contains("gpgcheck=1\n"));
        assert!(canonical.contains("enabled=1\n"));
        assert!(canonical.contains("metadata_expire=6h\n"));
        assert!(!canonical.contains('#'));
    }

    #[test]
    fn repo_ini_rejects_sslverify_zero() {
        let raw = b"[myrepo]\nname=Test\nbaseurl=https://example.com/\ngpgcheck=1\nsslverify=0\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw, "myrepo", &[]),
            Err(ValidationError::ForbiddenSslVerifyDisabled("0".to_string()))
        );
    }

    #[test]
    fn repo_ini_rejects_gpgcheck_zero_and_missing_gpgcheck() {
        let raw_zero = b"[myrepo]\nname=Test\nbaseurl=https://example.com/\ngpgcheck=0\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_zero, "myrepo", &[]),
            Err(ValidationError::ForbiddenGpgCheckDisabled("0".to_string()))
        );

        let raw_missing = b"[myrepo]\nname=Test\nbaseurl=https://example.com/\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_missing, "myrepo", &[]),
            Err(ValidationError::MissingGpgCheck)
        );

        let raw_dup =
            b"[myrepo]\nname=Test\nbaseurl=https://example.com/\ngpgcheck=1\ngpgcheck=0\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_dup, "myrepo", &[]),
            Err(ValidationError::DuplicateRepoKey("gpgcheck".to_string()))
        );
    }

    #[test]
    fn repo_ini_rejects_existing_repo_id_collision_and_multisection() {
        let existing = vec!["fedora".to_string(), "updates".to_string()];

        let raw_collision = b"[fedora]\nname=Shadow\nbaseurl=https://evil.example/\ngpgcheck=1\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_collision, "shadow", &existing),
            Err(ValidationError::RepoIdCollision("fedora".to_string()))
        );

        let raw_case_collision =
            b"[Fedora]\nname=Shadow\nbaseurl=https://evil.example/\ngpgcheck=1\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_case_collision, "shadow", &existing),
            Err(ValidationError::RepoIdCollision("Fedora".to_string()))
        );

        let raw_multi = b"[repo-a]\nname=A\nbaseurl=https://a.example/\ngpgcheck=1\n\n[repo-b]\nname=B\nbaseurl=https://b.example/\ngpgcheck=1\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_multi, "multi", &existing),
            Err(ValidationError::InvalidSectionCount { found: 2 })
        );

        let raw_dup_same =
            b"[repo-a]\nname=A\nbaseurl=https://a.example/\ngpgcheck=1\n[repo-a]\nsslverify=0\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_dup_same, "dup", &existing),
            Err(ValidationError::InvalidSectionCount { found: 2 })
        );
    }

    #[test]
    fn repo_ini_rejects_http_url_home_gpgkey_and_priority_shadowing() {
        let raw_http = b"[myrepo]\nname=Test\nbaseurl=http://insecure.example/\ngpgcheck=1\n";
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_http, "myrepo", &[]),
            Err(ValidationError::InsecureRepoUrl(_))
        ));

        let raw_mixed_http =
            b"[myrepo]\nname=Test\nbaseurl=https://good.example/ http://evil.example/\ngpgcheck=1\n";
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_mixed_http, "myrepo", &[]),
            Err(ValidationError::InsecureRepoUrl(_))
        ));

        let raw_home_gpg = b"[myrepo]\nname=Test\nbaseurl=https://example.com/\ngpgcheck=1\ngpgkey=file:///home/user/evil.asc\n";
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_home_gpg, "myrepo", &[]),
            Err(ValidationError::InvalidGpgKey(_))
        ));

        let raw_traversal_gpg = b"[myrepo]\nname=Test\nbaseurl=https://example.com/\ngpgcheck=1\ngpgkey=file:///usr/share/pki/rpm-gpg/../../etc/shadow\n";
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_traversal_gpg, "myrepo", &[]),
            Err(ValidationError::InvalidGpgKey(_))
        ));

        let raw_priority =
            b"[myrepo]\nname=Test\nbaseurl=https://example.com/\ngpgcheck=1\npriority=1\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_priority, "myrepo", &[]),
            Err(ValidationError::ForbiddenRepoKey("priority".to_string()))
        );

        let raw_oversize = vec![b'a'; MAX_REPO_INI_BYTES + 1];
        assert_eq!(
            validate_and_sanitize_repo_ini(&raw_oversize, "myrepo", &[]),
            Err(ValidationError::RepoSizeInvalid {
                actual: MAX_REPO_INI_BYTES + 1
            })
        );

        let raw_ok = b"[myrepo]\nname=Test\nbaseurl=https://example.com/\ngpgcheck=1\n";
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_ok, "../escape", &[]),
            Err(ValidationError::InvalidSlug(_))
        ));
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_ok, "UPPER", &[]),
            Err(ValidationError::InvalidSlug(_))
        ));
    }

    #[test]
    fn repo_ini_rejects_smuggling_sectionless_keys_utf8_nul_and_multiline_injection() {
        // Sectionless key before section header.
        let raw_sectionless =
            b"sslverify=0\n[myrepo]\nname=Test\nbaseurl=https://example.com/\ngpgcheck=1\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_sectionless, "myrepo", &[]),
            Err(ValidationError::SectionlessKeysForbidden)
        );

        // Indented multiline smuggling must be parsed as an error or rejected key, never merged into newline.
        let raw_multiline =
            b"[myrepo]\nname=Safe\n  sslverify=0\nbaseurl=https://example.com/\ngpgcheck=1\n";
        assert!(validate_and_sanitize_repo_ini(raw_multiline, "myrepo", &[]).is_err());

        // Quoted backslash-n escape must NOT turn into an actual newline in canonical output.
        let raw_escaped = br#"[myrepo]
name="Safe\nsslverify=0"
metalink=https://mirrors.example.com/metalink?repo=f45&arch=$basearch
gpgcheck=1
gpgkey=https://mirrors.example.com/key.gpg
"#;
        let (_, canonical) =
            validate_and_sanitize_repo_ini(raw_escaped, "metalink-repo", &[]).unwrap();
        assert!(!canonical.lines().any(|l| l.starts_with("sslverify")));
        assert!(
            canonical.contains(
                "metalink=https://mirrors.example.com/metalink?repo=f45&arch=$basearch\n"
            )
        );

        // Invalid UTF-8 and NUL byte rejection.
        let raw_bad_utf8 = b"[myrepo]\nname=\xff\xfe\nbaseurl=https://example.com/\ngpgcheck=1\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_bad_utf8, "myrepo", &[]),
            Err(ValidationError::InvalidUtf8OrControl)
        );

        let raw_nul = b"[myrepo]\nname=ok\0evil\nbaseurl=https://example.com/\ngpgcheck=1\n";
        assert_eq!(
            validate_and_sanitize_repo_ini(raw_nul, "myrepo", &[]),
            Err(ValidationError::InvalidUtf8OrControl)
        );

        // Bad gpgkey under /etc/pki/rpm-gpg (must be /usr/share/pki/rpm-gpg/*) & encoded traversal.
        let raw_etc_gpg = b"[myrepo]\nname=T\nbaseurl=https://example.com/\ngpgcheck=1\ngpgkey=file:///etc/pki/rpm-gpg/key\n";
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_etc_gpg, "myrepo", &[]),
            Err(ValidationError::InvalidGpgKey(_))
        ));

        let raw_pct_gpg = b"[myrepo]\nname=T\nbaseurl=https://example.com/\ngpgcheck=1\ngpgkey=file:///usr/share/pki/rpm-gpg/%2e%2e\n";
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_pct_gpg, "myrepo", &[]),
            Err(ValidationError::InvalidGpgKey(_))
        ));

        // Bad metadata_expire injection.
        let raw_bad_exp =
            b"[myrepo]\nname=T\nbaseurl=https://example.com/\ngpgcheck=1\nmetadata_expire=6h;id\n";
        assert!(matches!(
            validate_and_sanitize_repo_ini(raw_bad_exp, "myrepo", &[]),
            Err(ValidationError::InvalidRepoValue { .. })
        ));
    }

    // ==================== OCI image ref validation tests ====================

    #[test]
    fn oci_image_ref_accepts_clean_registry_refs() {
        let valid = [
            "quay.io/fedora/fedora-silverblue:45",
            "ghcr.io/ublue-os/bazzite:stable",
            "registry.fedoraproject.org/fedora-bootc:45",
            "quay.io/fedora/fedora-silverblue@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "quay.io/fedora/fedora-silverblue:45@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "localhost:5000/myorg/custom-os:v1.2_rc1",
        ];
        for r in valid {
            assert_eq!(validate_oci_image_ref(r).as_deref(), Ok(r));
        }
    }

    #[test]
    fn oci_image_ref_rejects_transport_smuggling_and_flags() {
        let attacks = [
            "oci-archive:/tmp/evil.tar",
            "OCI-ARCHIVE:/tmp/evil.tar",
            "dir:/tmp/x",
            "docker-daemon:fedora:45",
            "containers-storage:quay.io/fedora/fedora-silverblue:45",
            "docker://quay.io/fedora/fedora-silverblue:45",
            "file:///tmp/evil.tar",
            "--help",
            "-v",
            "--transport=dir:/tmp/x",
            "quay.io/fedora/../evil:45",
            "quay.io/fedora/silverblue:45 --extra",
            "quay.io/fedora/silverblue",
            "quay.io/fedora/silverblue@sha256:deadbeef",
            "quay.io/fedora/silverblue@md5:0123456789abcdef0123456789abcdef",
            "bare-image:45",
            "",
        ];
        for attack in attacks {
            assert!(
                validate_oci_image_ref(attack).is_err(),
                "OCI attack `{attack}` MUST be rejected"
            );
        }
    }

    // ==================== systemd-sysext validation tests ====================

    #[test]
    fn sysext_action_allowlist_is_strict() {
        assert_eq!(validate_sysext_action("merge"), Ok("merge"));
        assert_eq!(validate_sysext_action("unmerge"), Ok("unmerge"));
        assert_eq!(validate_sysext_action("refresh"), Ok("refresh"));
        for bad in [
            "",
            "status",
            "MERGE",
            "merge --force",
            "refresh\n",
            "--help",
        ] {
            assert!(validate_sysext_action(bad).is_err());
        }
    }

    // ==================== RPM FD staging tests ====================

    #[test]
    fn rpm_fd_staging_accepts_valid_magic_and_matching_sha256() {
        let tmp = TestTempDir::new("rpm-ok");
        let src_path = tmp.path().join("input.rpm");
        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let mut payload = Vec::from(RPM_LEAD_MAGIC);
        payload.extend_from_slice(b"synthetic-rpm-header-and-payload-bytes-for-unit-test");
        std::fs::write(&src_path, &payload).unwrap();

        let expected_sha = hex::encode(Sha256::digest(&payload));

        // Intentionally seek caller FD away from 0 to prove pread ignores caller offset.
        let mut src_file = File::open(&src_path).unwrap();
        src_file.seek(std::io::SeekFrom::Start(12)).unwrap();

        let staged = validate_rpm_fd_and_stage(
            src_file.as_fd(),
            &expected_sha,
            &stage_dir,
            DEFAULT_MAX_RPM_BYTES,
        )
        .expect("valid RPM should stage cleanly");

        assert!(staged.exists());
        assert_eq!(staged.parent(), Some(stage_dir.as_path()));
        assert_eq!(staged.extension().and_then(|e| e.to_str()), Some("rpm"));
        assert_eq!(std::fs::read(&staged).unwrap(), payload);

        let mode = std::fs::metadata(&staged).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
    }

    #[test]
    fn rpm_fd_staging_rejects_non_rpm_magic_without_leaving_files() {
        let tmp = TestTempDir::new("rpm-magic");
        let src_path = tmp.path().join("not-an-rpm.bin");
        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let payload = b"\x7fELFnot-an-rpm-file-contents";
        std::fs::write(&src_path, payload).unwrap();
        let sha = hex::encode(Sha256::digest(payload));
        let src_file = File::open(&src_path).unwrap();

        let err =
            validate_rpm_fd_and_stage(src_file.as_fd(), &sha, &stage_dir, DEFAULT_MAX_RPM_BYTES)
                .unwrap_err();
        assert_eq!(err, ValidationError::RpmInvalidMagic);
        assert_eq!(std::fs::read_dir(&stage_dir).unwrap().count(), 0);
    }

    #[test]
    fn rpm_fd_staging_rejects_sha256_mismatch_and_cleans_up_temp_file() {
        let tmp = TestTempDir::new("rpm-sha");
        let src_path = tmp.path().join("tampered.rpm");
        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let mut payload = Vec::from(RPM_LEAD_MAGIC);
        payload.extend_from_slice(b"legit-magic-wrong-hash");
        std::fs::write(&src_path, &payload).unwrap();

        let wrong_sha = "0".repeat(64);
        let src_file = File::open(&src_path).unwrap();

        let err = validate_rpm_fd_and_stage(
            src_file.as_fd(),
            &wrong_sha,
            &stage_dir,
            DEFAULT_MAX_RPM_BYTES,
        )
        .unwrap_err();
        assert!(matches!(err, ValidationError::RpmSha256Mismatch { .. }));
        // Verify temp file was immediately unlinked.
        assert_eq!(std::fs::read_dir(&stage_dir).unwrap().count(), 0);
    }

    #[test]
    fn rpm_fd_staging_rejects_non_regular_fd_and_oversize() {
        let tmp = TestTempDir::new("rpm-pipe");
        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let (read_end, _write_end) = rustix::pipe::pipe().unwrap();
        let dummy_sha = "a".repeat(64);
        let err = validate_rpm_fd_and_stage(
            read_end.as_fd(),
            &dummy_sha,
            &stage_dir,
            DEFAULT_MAX_RPM_BYTES,
        )
        .unwrap_err();
        assert_eq!(err, ValidationError::RpmNotRegularFile);

        let src_path = tmp.path().join("too-big.rpm");
        let mut payload = Vec::from(RPM_LEAD_MAGIC);
        payload.extend_from_slice(&[0u8; 64]);
        std::fs::write(&src_path, &payload).unwrap();
        let sha = hex::encode(Sha256::digest(&payload));
        let src_file = File::open(&src_path).unwrap();

        let err = validate_rpm_fd_and_stage(src_file.as_fd(), &sha, &stage_dir, 32).unwrap_err();
        assert!(matches!(err, ValidationError::RpmSizeInvalid { .. }));
        assert_eq!(std::fs::read_dir(&stage_dir).unwrap().count(), 0);
    }
}
