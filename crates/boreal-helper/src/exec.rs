// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Hardened subprocess runner with Atomic host gating and global concurrency semaphores.
//!
//! Security invariants:
//! - Hard-rejects ALL `Dnf*` operations whenever `/run/ostree-booted` exists.
//! - Hard-rejects ALL `Bootc*` operations on mutable hosts (`!/run/ostree-booted`).
//! - Enforces a strict concurrency cap (`max 1 mutating job` + `max 1 read-only inspect job`)
//!   to eliminate fork-bomb / OOM denial of service.
//! - Invokes ONLY fixed absolute binary paths with `env_clear()`, fixed `PATH=/usr/sbin:/usr/bin`,
//!   zero shell invocation, and explicit `--` option separators.
//! - Uses verified Fedora 45 `dnf5 history undo` flags (`--skip-unavailable`,
//!   `--ignore-extras`, `--ignore-installed` — NEVER non-existent `--allowerasing`).

use crate::validate::{
    ValidationError, validate_copr_spec, validate_oci_image_ref, validate_sysext_action,
};
use boreal_core::paths::OSTREE_BOOTED_MARKER;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use thiserror::Error;
use tokio::process::Command;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Fixed absolute path to `dnf5`.
pub const DNF5_BIN: &str = "/usr/bin/dnf5";
/// Fixed absolute path to `bootc`.
pub const BOOTC_BIN: &str = "/usr/bin/bootc";
/// Fixed absolute path to `systemd-sysext`.
pub const SYSTEMD_SYSEXT_BIN: &str = "/usr/bin/systemd-sysext";
/// Fixed absolute path to `restorecon`.
pub const RESTORECON_BIN: &str = "/usr/sbin/restorecon";
/// Sanitized `PATH` passed to every child process after `env_clear()`.
pub const SAFE_PATH_ENV: &str = "/usr/sbin:/usr/bin";

/// Protected core system packages that `DnfHistoryRollbackExecute` refuses to erase.
pub const PROTECTED_ROLLBACK_PACKAGES: &[&str] =
    &["systemd", "glibc", "dnf5", "libdnf5", "kernel-core", "rpm"];

/// Concurrency lane for helper operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobLane {
    Mutating,
    ReadOnlyInspect,
}

/// Verified Fedora 45 options for `dnf5 history undo`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DnfHistoryUndoOptions {
    pub skip_unavailable: bool,
    pub ignore_extras: bool,
    pub ignore_installed: bool,
}

/// Immutable, shell-free subprocess specification constructed and checked before execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: &'static str,
    pub args: Vec<String>,
    pub lane: JobLane,
    pub requires_mutable_host: bool,
    pub requires_ostree_host: bool,
}

/// Captured stdout/stderr and exit status from a completed helper subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl ExecOutput {
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }
}

/// Errors produced by host gates, concurrency guards, or subprocess execution.
#[derive(Debug, Error)]
pub enum ExecError {
    #[error(
        "DNF5 helper operation `{op}` is forbidden on Atomic/OSTree hosts ({OSTREE_BOOTED_MARKER} present)"
    )]
    ForbiddenOnAtomicHost { op: &'static str },

    #[error(
        "bootc helper operation `{op}` requires an Atomic/OSTree host ({OSTREE_BOOTED_MARKER} absent)"
    )]
    RequiresAtomicHost { op: &'static str },

    #[error("invalid transaction ID: must be greater than 0")]
    InvalidTxId,

    #[error("helper {lane:?} lane is busy; concurrent limit (1) reached")]
    Busy { lane: JobLane },

    #[error("rollback blocked: would affect protected system package `{package}`")]
    ProtectedPackageBlocked { package: String },

    #[error(transparent)]
    Validation(#[from] ValidationError),

    #[error("failed to execute `{program}`: {source}")]
    Spawn {
        program: &'static str,
        #[source]
        source: std::io::Error,
    },
}

impl From<ExecError> for zbus::fdo::Error {
    fn from(err: ExecError) -> Self {
        match err {
            ExecError::Validation(v) => v.into(),
            ExecError::InvalidTxId => zbus::fdo::Error::InvalidArgs(err.to_string()),
            ExecError::ForbiddenOnAtomicHost { .. } | ExecError::RequiresAtomicHost { .. } => {
                zbus::fdo::Error::NotSupported(err.to_string())
            }
            ExecError::Busy { .. }
            | ExecError::ProtectedPackageBlocked { .. }
            | ExecError::Spawn { .. } => zbus::fdo::Error::Failed(err.to_string()),
        }
    }
}

/// Global concurrency-capped subprocess runner enforcing host-mode gates.
#[derive(Debug, Clone)]
pub struct CommandRunner {
    is_ostree: bool,
    mutating_sem: Arc<Semaphore>,
    inspect_sem: Arc<Semaphore>,
}

impl CommandRunner {
    /// Detect host mode live via `/run/ostree-booted`.
    pub fn detect() -> Self {
        Self::with_host_mode(Path::new(OSTREE_BOOTED_MARKER).exists())
    }

    /// Construct a runner with an explicit `is_ostree` flag (used for deterministic testing).
    pub fn with_host_mode(is_ostree: bool) -> Self {
        Self {
            is_ostree,
            mutating_sem: Arc::new(Semaphore::new(1)),
            inspect_sem: Arc::new(Semaphore::new(1)),
        }
    }

    pub fn is_ostree(&self) -> bool {
        self.is_ostree
    }

    /// Enforce that the host is mutable (non-OSTree) for any `Dnf*` operation.
    pub fn require_mutable_host(&self, op: &'static str) -> Result<(), ExecError> {
        if self.is_ostree {
            Err(ExecError::ForbiddenOnAtomicHost { op })
        } else {
            Ok(())
        }
    }

    /// Enforce that the host is Atomic/OSTree for any `Bootc*` operation.
    pub fn require_ostree_host(&self, op: &'static str) -> Result<(), ExecError> {
        if !self.is_ostree {
            Err(ExecError::RequiresAtomicHost { op })
        } else {
            Ok(())
        }
    }

    /// Try to acquire the single concurrency slot for the requested lane without queuing.
    pub fn try_acquire_lane(&self, lane: JobLane) -> Result<OwnedSemaphorePermit, ExecError> {
        let sem = match lane {
            JobLane::Mutating => Arc::clone(&self.mutating_sem),
            JobLane::ReadOnlyInspect => Arc::clone(&self.inspect_sem),
        };
        sem.try_acquire_owned()
            .map_err(|_| ExecError::Busy { lane })
    }

    /// Check host-mode preconditions for a `CommandSpec`.
    pub fn check_host_gate(&self, spec: &CommandSpec, op: &'static str) -> Result<(), ExecError> {
        if spec.requires_mutable_host {
            self.require_mutable_host(op)?;
        }
        if spec.requires_ostree_host {
            self.require_ostree_host(op)?;
        }
        Ok(())
    }

    /// Execute a pre-validated `CommandSpec` while holding a caller-acquired lane permit.
    pub async fn run_with_permit(
        &self,
        spec: &CommandSpec,
        op: &'static str,
        _permit: &OwnedSemaphorePermit,
    ) -> Result<ExecOutput, ExecError> {
        self.check_host_gate(spec, op)?;
        spawn_sanitized(spec.program, &spec.args).await
    }

    /// Acquire the appropriate lane permit, enforce host gates, and execute `spec`.
    pub async fn run(&self, spec: &CommandSpec, op: &'static str) -> Result<ExecOutput, ExecError> {
        self.check_host_gate(spec, op)?;
        let permit = self.try_acquire_lane(spec.lane)?;
        self.run_with_permit(spec, op, &permit).await
    }

    /// Best-effort `restorecon -- <path>` if `/usr/sbin/restorecon` exists.
    pub async fn best_effort_restorecon(&self, path: &Path) {
        if !Path::new(RESTORECON_BIN).exists() {
            return;
        }
        let Some(path_str) = path.to_str() else {
            return;
        };
        let args = vec!["--".to_string(), path_str.to_string()];
        let _ = spawn_sanitized(RESTORECON_BIN, &args).await;
    }
}

/// Build `dnf5 --assumeno history undo -- <tx_id>` (read-only inspect lane).
pub fn build_dnf_history_undo_plan(tx_id: u64) -> Result<CommandSpec, ExecError> {
    if tx_id == 0 {
        return Err(ExecError::InvalidTxId);
    }
    Ok(CommandSpec {
        program: DNF5_BIN,
        args: vec![
            "--assumeno".to_string(),
            "history".to_string(),
            "undo".to_string(),
            "--".to_string(),
            tx_id.to_string(),
        ],
        lane: JobLane::ReadOnlyInspect,
        requires_mutable_host: true,
        requires_ostree_host: false,
    })
}

/// Build `dnf5 -y history undo [--skip-unavailable] [--ignore-extras] [--ignore-installed] -- <tx_id>`.
///
/// Strictly uses verified Fedora 45 `dnf5` flags (never non-existent `--allowerasing`).
pub fn build_dnf_history_undo_execute(
    tx_id: u64,
    opts: DnfHistoryUndoOptions,
) -> Result<CommandSpec, ExecError> {
    if tx_id == 0 {
        return Err(ExecError::InvalidTxId);
    }
    let mut args = vec!["-y".to_string(), "history".to_string(), "undo".to_string()];
    if opts.skip_unavailable {
        args.push("--skip-unavailable".to_string());
    }
    if opts.ignore_extras {
        args.push("--ignore-extras".to_string());
    }
    if opts.ignore_installed {
        args.push("--ignore-installed".to_string());
    }
    args.push("--".to_string());
    args.push(tx_id.to_string());

    Ok(CommandSpec {
        program: DNF5_BIN,
        args,
        lane: JobLane::Mutating,
        requires_mutable_host: true,
        requires_ostree_host: false,
    })
}

/// Build dry-run plan `dnf5 --assumeno history rollback -- <tx_id>` for protected-package verification.
pub fn build_dnf_history_rollback_plan(tx_id: u64) -> Result<CommandSpec, ExecError> {
    if tx_id == 0 {
        return Err(ExecError::InvalidTxId);
    }
    Ok(CommandSpec {
        program: DNF5_BIN,
        args: vec![
            "--assumeno".to_string(),
            "history".to_string(),
            "rollback".to_string(),
            "--".to_string(),
            tx_id.to_string(),
        ],
        lane: JobLane::Mutating,
        requires_mutable_host: true,
        requires_ostree_host: false,
    })
}

/// Build `dnf5 -y history rollback -- <tx_id>`.
pub fn build_dnf_history_rollback_execute(tx_id: u64) -> Result<CommandSpec, ExecError> {
    if tx_id == 0 {
        return Err(ExecError::InvalidTxId);
    }
    Ok(CommandSpec {
        program: DNF5_BIN,
        args: vec![
            "-y".to_string(),
            "history".to_string(),
            "rollback".to_string(),
            "--".to_string(),
            tx_id.to_string(),
        ],
        lane: JobLane::Mutating,
        requires_mutable_host: true,
        requires_ostree_host: false,
    })
}

/// Build `dnf5 -y copr enable|disable -- <validated_owner_project>`.
pub fn build_dnf_copr_set(owner_project: &str, enabled: bool) -> Result<CommandSpec, ExecError> {
    let (owner, project) = validate_copr_spec(owner_project)?;
    let canonical = format!("{owner}/{project}");
    Ok(CommandSpec {
        program: DNF5_BIN,
        args: vec![
            "-y".to_string(),
            "copr".to_string(),
            if enabled { "enable" } else { "disable" }.to_string(),
            "--".to_string(),
            canonical,
        ],
        lane: JobLane::Mutating,
        requires_mutable_host: true,
        requires_ostree_host: false,
    })
}

/// Build `bootc status --format=json` (read-only inspect lane, Atomic-only).
pub fn build_bootc_status() -> CommandSpec {
    CommandSpec {
        program: BOOTC_BIN,
        args: vec!["status".to_string(), "--format=json".to_string()],
        lane: JobLane::ReadOnlyInspect,
        requires_mutable_host: false,
        requires_ostree_host: true,
    }
}

/// Build `bootc upgrade [--download-only]` (mutating lane, Atomic-only).
pub fn build_bootc_upgrade(download_only: bool) -> CommandSpec {
    let mut args = vec!["upgrade".to_string()];
    if download_only {
        args.push("--download-only".to_string());
    }
    CommandSpec {
        program: BOOTC_BIN,
        args,
        lane: JobLane::Mutating,
        requires_mutable_host: false,
        requires_ostree_host: true,
    }
}

/// Build `bootc switch --transport registry -- <validated_oci_ref>` (mutating lane, Atomic-only).
///
/// Hardcoding `--transport registry --` makes `bootc switch` immune to transport smuggling.
pub fn build_bootc_switch(image_ref: &str) -> Result<CommandSpec, ExecError> {
    let validated = validate_oci_image_ref(image_ref)?;
    Ok(CommandSpec {
        program: BOOTC_BIN,
        args: vec![
            "switch".to_string(),
            "--transport".to_string(),
            "registry".to_string(),
            "--".to_string(),
            validated,
        ],
        lane: JobLane::Mutating,
        requires_mutable_host: false,
        requires_ostree_host: true,
    })
}

/// Build `bootc rollback` (mutating lane, Atomic-only).
pub fn build_bootc_rollback() -> CommandSpec {
    CommandSpec {
        program: BOOTC_BIN,
        args: vec!["rollback".to_string()],
        lane: JobLane::Mutating,
        requires_mutable_host: false,
        requires_ostree_host: true,
    }
}

/// Build `systemd-sysext merge|unmerge|refresh`.
pub fn build_sysext_refresh(action: &str) -> Result<CommandSpec, ExecError> {
    let allowed = validate_sysext_action(action)?;
    Ok(CommandSpec {
        program: SYSTEMD_SYSEXT_BIN,
        args: vec![allowed.to_string()],
        lane: JobLane::Mutating,
        requires_mutable_host: false,
        requires_ostree_host: false,
    })
}

/// Inspect `dnf5 history undo/rollback --assumeno` output to guard protected system packages.
pub fn check_protected_packages_in_output(stdout: &str, stderr: &str) -> Result<(), ExecError> {
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if lower.contains("protected packages") || lower.contains("protected package") {
        for pkg in PROTECTED_ROLLBACK_PACKAGES {
            if lower.contains(pkg) {
                return Err(ExecError::ProtectedPackageBlocked {
                    package: (*pkg).to_string(),
                });
            }
        }
        return Err(ExecError::ProtectedPackageBlocked {
            package: "system-protected".to_string(),
        });
    }

    // Scan explicit "Removing:" section lines for protected core packages.
    let mut in_removing_section = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("Removing:")
            || trimmed.eq_ignore_ascii_case("Removing unused dependencies:")
        {
            in_removing_section = true;
            continue;
        }
        if trimmed.is_empty() || trimmed.ends_with(':') {
            in_removing_section = false;
            continue;
        }
        if in_removing_section
            && let Some(pkg_name) = trimmed.split_whitespace().next()
            && PROTECTED_ROLLBACK_PACKAGES.contains(&pkg_name)
        {
            return Err(ExecError::ProtectedPackageBlocked {
                package: pkg_name.to_string(),
            });
        }
    }

    Ok(())
}

/// Classify a `dnf5 --assumeno history undo` dry-run output.
pub fn classify_undo_plan(output: &ExecOutput) -> &'static str {
    if check_protected_packages_in_output(&output.stdout, &output.stderr).is_err() {
        return "blocked_protected_package";
    }
    let combined_lower = format!("{}\n{}", output.stdout, output.stderr).to_ascii_lowercase();
    if combined_lower.contains("no match")
        || combined_lower.contains("cannot find")
        || combined_lower.contains("unavailable")
    {
        return "unavailable_pruned_from_repo";
    }
    // `dnf5 --assumeno` exits with status 1 after printing the transaction summary when user aborted.
    if combined_lower.contains("transaction summary")
        || combined_lower.contains("operation aborted")
    {
        if combined_lower.contains("removing:") {
            return "feasible_with_removals";
        }
        return "feasible_clean";
    }
    if output.exit_code == 0 {
        "feasible_clean"
    } else {
        "failed"
    }
}

/// Spawn a subprocess with cleared environment, fixed `PATH`, zero shell, and piped stdio.
async fn spawn_sanitized(program: &'static str, args: &[String]) -> Result<ExecOutput, ExecError> {
    let output = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", SAFE_PATH_ENV)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|source| ExecError::Spawn { program, source })?;

    Ok(ExecOutput {
        exit_code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dnf_history_undo_uses_verified_f45_flags_never_allowerasing() {
        let spec = build_dnf_history_undo_execute(
            42,
            DnfHistoryUndoOptions {
                skip_unavailable: true,
                ignore_extras: true,
                ignore_installed: true,
            },
        )
        .unwrap();

        assert_eq!(spec.program, DNF5_BIN);
        assert_eq!(
            spec.args,
            vec![
                "-y",
                "history",
                "undo",
                "--skip-unavailable",
                "--ignore-extras",
                "--ignore-installed",
                "--",
                "42",
            ]
        );
        assert!(
            !spec.args.iter().any(|a| a.contains("allowerasing")),
            "MUST NEVER emit non-existent --allowerasing flag"
        );
        assert_eq!(spec.lane, JobLane::Mutating);
        assert!(spec.requires_mutable_host);
    }

    #[test]
    fn dnf_history_undo_and_rollback_reject_tx_id_zero() {
        assert!(matches!(
            build_dnf_history_undo_plan(0),
            Err(ExecError::InvalidTxId)
        ));
        assert!(matches!(
            build_dnf_history_undo_execute(0, DnfHistoryUndoOptions::default()),
            Err(ExecError::InvalidTxId)
        ));
        assert!(matches!(
            build_dnf_history_rollback_execute(0),
            Err(ExecError::InvalidTxId)
        ));
    }

    #[test]
    fn bootc_switch_hardcodes_registry_transport_and_separator() {
        let spec = build_bootc_switch("quay.io/fedora/fedora-silverblue:45").unwrap();
        assert_eq!(spec.program, BOOTC_BIN);
        assert_eq!(
            spec.args,
            vec![
                "switch",
                "--transport",
                "registry",
                "--",
                "quay.io/fedora/fedora-silverblue:45",
            ]
        );
        assert!(spec.requires_ostree_host);
        assert!(!spec.requires_mutable_host);

        assert!(build_bootc_switch("oci-archive:/tmp/evil.tar").is_err());
        assert!(build_bootc_switch("dir:/tmp/x").is_err());
        assert!(build_bootc_switch("--help").is_err());
    }

    #[test]
    fn copr_set_validates_and_uses_separator() {
        let spec = build_dnf_copr_set("@copr/project", true).unwrap();
        assert_eq!(spec.program, DNF5_BIN);
        assert_eq!(
            spec.args,
            vec!["-y", "copr", "enable", "--", "@copr/project"]
        );

        let spec_disable = build_dnf_copr_set("user/my-pkg_1.0", false).unwrap();
        assert_eq!(
            spec_disable.args,
            vec!["-y", "copr", "disable", "--", "user/my-pkg_1.0"]
        );

        assert!(build_dnf_copr_set("../..", true).is_err());
        assert!(build_dnf_copr_set("-y/evil", true).is_err());
    }

    #[test]
    fn sysext_refresh_enforces_strict_allowlist() {
        let spec = build_sysext_refresh("refresh").unwrap();
        assert_eq!(spec.program, SYSTEMD_SYSEXT_BIN);
        assert_eq!(spec.args, vec!["refresh"]);
        assert!(build_sysext_refresh("merge --force").is_err());
    }

    #[tokio::test]
    async fn atomic_host_gate_hard_rejects_all_dnf_ops() {
        let atomic_runner = CommandRunner::with_host_mode(true);

        let dnf_specs = [
            (
                "DnfHistoryUndoPlan",
                build_dnf_history_undo_plan(5).unwrap(),
            ),
            (
                "DnfHistoryUndoExecute",
                build_dnf_history_undo_execute(5, DnfHistoryUndoOptions::default()).unwrap(),
            ),
            (
                "DnfHistoryRollbackExecute",
                build_dnf_history_rollback_execute(5).unwrap(),
            ),
            (
                "DnfCoprSet",
                build_dnf_copr_set("@copr/project", true).unwrap(),
            ),
        ];

        for (op, spec) in dnf_specs {
            let err = atomic_runner.run(&spec, op).await.unwrap_err();
            assert!(
                matches!(err, ExecError::ForbiddenOnAtomicHost { .. }),
                "{op} must be hard-rejected when is_ostree=true, got {err:?}"
            );
        }

        // Direct non-subprocess Dnf* ops also pass through `require_mutable_host`.
        for op in [
            "DnfRepoAddFromFd",
            "DnfRepoRemove",
            "DnfStageLocalRpmFromFd",
        ] {
            assert!(matches!(
                atomic_runner.require_mutable_host(op),
                Err(ExecError::ForbiddenOnAtomicHost { .. })
            ));
        }

        // Conversely, Bootc* ops are rejected on mutable hosts (`is_ostree=false`).
        let mutable_runner = CommandRunner::with_host_mode(false);
        let bootc_specs = [
            ("BootcStatus", build_bootc_status()),
            ("BootcUpgrade", build_bootc_upgrade(true)),
            (
                "BootcSwitch",
                build_bootc_switch("quay.io/fedora/fedora-silverblue:45").unwrap(),
            ),
            ("BootcRollback", build_bootc_rollback()),
        ];
        for (op, spec) in bootc_specs {
            let err = mutable_runner.run(&spec, op).await.unwrap_err();
            assert!(
                matches!(err, ExecError::RequiresAtomicHost { .. }),
                "{op} must require ostree host, got {err:?}"
            );
        }
    }

    #[test]
    fn global_concurrency_semaphore_caps_mutating_and_inspect_independently() {
        let runner = CommandRunner::with_host_mode(false);

        let m1 = runner.try_acquire_lane(JobLane::Mutating).unwrap();
        assert!(matches!(
            runner.try_acquire_lane(JobLane::Mutating),
            Err(ExecError::Busy {
                lane: JobLane::Mutating
            })
        ));

        // Read-only inspect lane has its own independent 1-slot permit.
        let r1 = runner.try_acquire_lane(JobLane::ReadOnlyInspect).unwrap();
        assert!(matches!(
            runner.try_acquire_lane(JobLane::ReadOnlyInspect),
            Err(ExecError::Busy {
                lane: JobLane::ReadOnlyInspect
            })
        ));

        drop(m1);
        drop(r1);

        // Slots become available again immediately on permit drop.
        assert!(runner.try_acquire_lane(JobLane::Mutating).is_ok());
        assert!(runner.try_acquire_lane(JobLane::ReadOnlyInspect).is_ok());
    }

    #[test]
    fn protected_package_guard_blocks_core_removals() {
        let dangerous_stdout = "Removing:\n systemd x86_64 259-1.fc45\n";
        assert!(matches!(
            check_protected_packages_in_output(dangerous_stdout, ""),
            Err(ExecError::ProtectedPackageBlocked { ref package }) if package == "systemd"
        ));

        let safe_stdout = "Removing:\n ripgrep x86_64 14.1.0-1.fc45\n\nTransaction Summary:\nOperation aborted by user.\n";
        assert!(check_protected_packages_in_output(safe_stdout, "").is_ok());
        assert_eq!(
            classify_undo_plan(&ExecOutput {
                exit_code: 1,
                stdout: safe_stdout.to_string(),
                stderr: String::new(),
            }),
            "feasible_with_removals"
        );

        assert_eq!(
            classify_undo_plan(&ExecOutput {
                exit_code: 1,
                stdout: "Installing:\n htop x86_64 3.4.0\nTransaction Summary:\nOperation aborted."
                    .to_string(),
                stderr: String::new(),
            }),
            "feasible_clean"
        );

        assert_eq!(
            classify_undo_plan(&ExecOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "Error: Cannot find rpm foo-1.0 in repositories (unavailable)".to_string(),
            }),
            "unavailable_pruned_from_repo"
        );

        assert_eq!(
            classify_undo_plan(&ExecOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "Error: The operation would result in removing the following protected packages: systemd".to_string(),
            }),
            "blocked_protected_package"
        );
    }

    #[tokio::test]
    async fn spawn_sanitized_clears_environment_and_sets_safe_path() {
        // Safe read-only invocation of `/usr/bin/env` verifies `env_clear()` + `PATH`.
        let out = spawn_sanitized("/usr/bin/env", &[]).await.unwrap();
        assert!(out.success());
        let lines: Vec<&str> = out.stdout.lines().collect();
        assert!(lines.contains(&"PATH=/usr/sbin:/usr/bin"));
        assert!(lines.contains(&"LC_ALL=C.UTF-8"));
        assert_eq!(lines.len(), 2, "unexpected leaked env vars: {lines:?}");
    }
}
