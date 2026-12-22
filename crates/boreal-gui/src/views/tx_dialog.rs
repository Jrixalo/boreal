// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Pre-Commit Transaction Diff & Live Console `adw::Dialog` (Jrixalo Design System v2.0.1).
//!
//! Wired into:
//! - App Detail (`detail.rs`): Install, Remove, Compare-Sources Install, and 6-Phase Migrate
//! - Updates (`updates.rs`): Lane 1 Instant Review & Lane 2 System/Firmware Review
//! - Blueprints (`power.rs`): Workstation Blueprint Apply
//! - Sideload Inspector & History (`power.rs`): Local `.rpm`/`.flatpak*` sideload & DNF5 undo
//!
//! Displays `+ Installing`, `⇄ Replacing`, `- Removing`, download vs. net disk delta,
//! `[Include Recommends]` toggle (for RPM/Lane 2 DNF5 ops only, with generation-guarded re-plan),
//! explicit downgrade schema-risk opt-in, shell-quoted copyable CLI command, auto-scrolling
//! collapsible `[>_ Live Console]` with real cancellation (`kill_on_drop(true)` + `watch`),
//! `[Copy Redacted Log]`, durable `StateDb` journaling (never double-enqueuing to `boreald`),
//! and one-click Fix-It error recovery with live `on_retry` / `on_gpg_decision` callbacks.

use crate::state::{AppContext, format_bytes};
use crate::sudo_askpass::{SudoCmdOutcome, SudoPromptHandle};
use crate::views::fixit::{FixItCallbacks, classify_error_to_fixit, open_fixit_dialog};
use crate::views::widgets::{
    build_pill, jx_alert, jx_section_overline, plain_action_row, plain_pref_group,
    plain_switch_row, plain_toast, present_jx_dialog, row_icon, switch_row_icon,
};
use boreal_backends::{
    DevToolBackend, DevToolsBackend, Dnf5Backend, FlatpakBackend, MigrationExecOptions,
    MigrationPlan, PermissionOverrideDiff, ResolvedPlan, TwoLanePlan, TxOperation, TxRequest,
    UpdateItem,
};
use boreal_core::{
    BlueprintDrift, BorealPaths, InstallScope, SourceKind, StateDb, TxRecord, TxState, UpdateLane,
};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, watch};

static LOCAL_TX_SEQ: AtomicU64 = AtomicU64::new(1);

/// Grouping bucket inside the Pre-Commit Transaction Diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxDiffSection {
    Installing,
    Replacing,
    Removing,
}

impl TxDiffSection {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Installing => "+",
            Self::Replacing => "⇄",
            Self::Removing => "-",
        }
    }

    pub fn pill_css(self) -> &'static str {
        match self {
            Self::Installing => "pill-safe",
            Self::Replacing => "pill-accent",
            Self::Removing => "pill-danger",
        }
    }
}

/// One row inside `+ Installing`, `⇄ Replacing`, or `- Removing`.
#[derive(Debug, Clone)]
pub struct TxDiffItem {
    pub section: TxDiffSection,
    pub name: String,
    pub detail: String,
    pub download_bytes: u64,
    pub disk_delta_bytes: i64,
}

/// Concrete backend execution payload backing a [`TxPreviewSpec`].
#[derive(Debug, Clone)]
pub enum TxActionKind {
    FlatpakInstall {
        display_name: String,
        origin: String,
        target: String,
        scope: InstallScope,
    },
    FlatpakInstallFile {
        display_name: String,
        path: PathBuf,
        is_bundle: bool,
        scope: InstallScope,
    },
    FlatpakAddRemote {
        display_name: String,
        remote_name: String,
        path: PathBuf,
        scope: InstallScope,
    },
    FlatpakRemove {
        display_name: String,
        app_id: String,
        scope: InstallScope,
        clear_cache: bool,
        delete_data: bool,
        snapshot_first: bool,
    },
    FlatpakMigrate {
        plan: MigrationPlan,
        dry_run: bool,
    },
    RpmInstall {
        targets: Vec<String>,
        allow_replace: bool,
    },
    RpmRemove {
        targets: Vec<String>,
    },
    RpmUndo {
        history_id: u64,
        allow_erasing: bool,
    },
    HomebrewInstall {
        display_name: String,
        formula: String,
    },
    Lane1Updates {
        items: Vec<UpdateItem>,
    },
    Lane2Updates {
        plan: TwoLanePlan,
    },
    RpmUpgradeLive {
        items: Vec<UpdateItem>,
    },
    BlueprintApply {
        blueprint_name: String,
        file_hint: Option<String>,
        drift: BlueprintDrift,
    },
}

/// Complete specification for opening the Pre-Commit Transaction Diff & Live Console dialog.
#[derive(Debug, Clone)]
pub struct TxPreviewSpec {
    pub title: String,
    pub subtitle: String,
    pub action: TxActionKind,
    pub items: Vec<TxDiffItem>,
    pub total_download_bytes: u64,
    pub net_disk_delta_bytes: i64,
    pub supports_recommends_toggle: bool,
    pub initial_include_recommends: bool,
    pub primary_button_label: String,
    pub destructive: bool,
}

impl TxPreviewSpec {
    /// Count `(installing, replacing, removing)` rows in this preview.
    pub fn section_counts(&self) -> (usize, usize, usize) {
        let mut ins = 0usize;
        let mut rep = 0usize;
        let mut rem = 0usize;
        for item in &self.items {
            match item.section {
                TxDiffSection::Installing => ins += 1,
                TxDiffSection::Replacing => rep += 1,
                TxDiffSection::Removing => rem += 1,
            }
        }
        (ins, rep, rem)
    }

    /// True ONLY when DNF5 `install_weak_deps` applies to this operation (hides the toggle for
    /// Flatpak, Blueprint, AppImage, Homebrew, and removal operations).
    pub fn shows_recommends_toggle(&self) -> bool {
        self.supports_recommends_toggle
            && matches!(
                self.action,
                TxActionKind::RpmInstall { .. }
                    | TxActionKind::Lane2Updates { .. }
                    | TxActionKind::RpmUpgradeLive { .. }
            )
    }

    /// Return a human-readable warning when this plan involves a version downgrade or rollback
    /// that requires explicit schema-incompatibility opt-in before execution.
    pub fn downgrade_risk_notice(&self) -> Option<String> {
        match &self.action {
            TxActionKind::FlatpakMigrate { plan, .. } => {
                if let Some(ref risk) = plan.downgrade_risk {
                    return Some(format!(
                        "Migrating {} from {} -> {} is a version downgrade. {}",
                        plan.from_app_id, risk.installed_version, risk.target_version, risk.warning
                    ));
                }
            }
            TxActionKind::RpmUndo { history_id, .. } => {
                return Some(format!(
                    "Undoing DNF5 history transaction #{history_id} may downgrade packages and revert libraries or schemas."
                ));
            }
            _ => {}
        }
        if self.items.iter().any(|i| {
            i.detail.to_ascii_lowercase().contains("downgrade")
                || i.name.to_ascii_lowercase().contains("downgrade")
        }) {
            return Some(
                "One or more packages in this transaction will be downgraded to an older version."
                    .to_string(),
            );
        }
        None
    }

    /// Build a shell-quoted equivalent CLI command for copy-paste reproducibility.
    pub fn equivalent_cli_command(&self, include_recommends: bool) -> String {
        match &self.action {
            TxActionKind::FlatpakInstall {
                origin,
                target,
                scope,
                ..
            } => format!(
                "boreal install {} --source {} --scope {}",
                shell_quote(target),
                shell_quote(origin),
                scope.as_str()
            ),
            TxActionKind::FlatpakInstallFile {
                path,
                is_bundle,
                scope,
                ..
            } => {
                let flag = if *is_bundle { "--bundle" } else { "--from" };
                let scope_flag = scope_cli_flag(*scope);
                format!(
                    "flatpak install {scope_flag} -y --noninteractive {flag} {}",
                    shell_quote(&path.to_string_lossy())
                )
            }
            TxActionKind::FlatpakAddRemote {
                remote_name,
                path,
                scope,
                ..
            } => {
                let scope_flag = scope_cli_flag(*scope);
                format!(
                    "flatpak remote-add {scope_flag} --if-not-exists --from {} {}",
                    shell_quote(remote_name),
                    shell_quote(&path.to_string_lossy())
                )
            }
            TxActionKind::FlatpakRemove {
                app_id,
                scope,
                delete_data,
                snapshot_first,
                ..
            } => {
                let mut cmd = format!(
                    "boreal remove {} --scope {}",
                    shell_quote(app_id),
                    scope.as_str()
                );
                if *delete_data {
                    cmd.push_str(" --zap");
                }
                if *snapshot_first {
                    cmd.push_str(" --snapshot-first");
                }
                cmd
            }
            TxActionKind::FlatpakMigrate { plan, .. } => {
                let mut cmd = format!(
                    "boreal migrate {} --from {} --to {} --scope {}",
                    shell_quote(&plan.from_app_id),
                    shell_quote(&plan.from_remote),
                    shell_quote(&plan.to_remote),
                    plan.scope.as_str()
                );
                if plan.to_app_id != plan.from_app_id {
                    cmd.push_str(&format!(" --to-id {}", shell_quote(&plan.to_app_id)));
                }
                if plan.downgrade_risk.is_some() {
                    cmd.push_str(" --ack-downgrade");
                }
                cmd
            }
            TxActionKind::RpmInstall {
                targets,
                allow_replace,
            } => {
                let target_str = targets
                    .iter()
                    .map(|t| shell_quote(t))
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut cmd = format!("boreal install {target_str} --source rpm");
                if *allow_replace {
                    cmd.push_str(" --allow-replace");
                }
                if !include_recommends {
                    cmd.push_str(" --no-recommends");
                }
                cmd
            }
            TxActionKind::RpmRemove { targets } => {
                let target_str = targets
                    .iter()
                    .map(|t| shell_quote(t))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("boreal remove {target_str} --source rpm")
            }
            TxActionKind::RpmUndo {
                history_id,
                allow_erasing,
            } => {
                let mut cmd = format!("sudo dnf5 history undo -y {history_id}");
                if *allow_erasing {
                    cmd.push_str(" --allowerasing");
                }
                cmd
            }
            TxActionKind::HomebrewInstall { formula, .. } => {
                format!("boreal install {} --source homebrew", shell_quote(formula))
            }
            TxActionKind::Lane1Updates { items } => {
                let fp_sys: Vec<String> = collect_flatpak_update_ids(items, InstallScope::System);
                let fp_user: Vec<String> = collect_flatpak_update_ids(items, InstallScope::User);
                let mut parts = Vec::new();
                if !fp_sys.is_empty() {
                    let quoted = fp_sys
                        .iter()
                        .map(|id| shell_quote(id))
                        .collect::<Vec<_>>()
                        .join(" ");
                    parts.push(format!(
                        "flatpak update --system -y --noninteractive {quoted}"
                    ));
                }
                if !fp_user.is_empty() {
                    let quoted = fp_user
                        .iter()
                        .map(|id| shell_quote(id))
                        .collect::<Vec<_>>()
                        .join(" ");
                    parts.push(format!(
                        "flatpak update --user -y --noninteractive {quoted}"
                    ));
                }
                if parts.is_empty() {
                    "boreal update --lane instant".to_string()
                } else {
                    parts.join(" && ")
                }
            }
            TxActionKind::Lane2Updates { .. } => {
                if include_recommends {
                    "sudo dnf5 offline-upgrade download -y --setopt=install_weak_deps=True"
                        .to_string()
                } else {
                    "sudo dnf5 offline-upgrade download -y --setopt=install_weak_deps=False"
                        .to_string()
                }
            }
            TxActionKind::RpmUpgradeLive { .. } => {
                if include_recommends {
                    "sudo dnf5 upgrade -y --setopt=install_weak_deps=True".to_string()
                } else {
                    "sudo dnf5 upgrade -y --setopt=install_weak_deps=False".to_string()
                }
            }
            TxActionKind::BlueprintApply { file_hint, .. } => {
                let path = file_hint.as_deref().unwrap_or("workstation.yaml");
                format!("boreal blueprint apply {}", shell_quote(path))
            }
        }
    }

    fn journal_meta(&self) -> (&'static str, &'static str, InstallScope, UpdateLane, String) {
        match &self.action {
            TxActionKind::FlatpakInstall { target, scope, .. } => (
                "flatpak",
                "install",
                *scope,
                UpdateLane::Lane1Live,
                serde_json::to_string(&vec![target]).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::FlatpakInstallFile { path, scope, .. } => (
                "flatpak",
                "sideload_install",
                *scope,
                UpdateLane::Lane1Live,
                serde_json::to_string(&vec![path.display().to_string()])
                    .unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::FlatpakAddRemote {
                remote_name, scope, ..
            } => (
                "flatpak",
                "remote_add",
                *scope,
                UpdateLane::Lane1Live,
                serde_json::to_string(&vec![remote_name]).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::FlatpakRemove { app_id, scope, .. } => (
                "flatpak",
                "remove",
                *scope,
                UpdateLane::Lane1Live,
                serde_json::to_string(&vec![app_id]).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::FlatpakMigrate { plan, .. } => (
                "flatpak",
                "migrate",
                plan.scope,
                UpdateLane::Lane1Live,
                serde_json::to_string(&vec![&plan.from_app_id, &plan.to_remote])
                    .unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::RpmInstall { targets, .. } => (
                "dnf5",
                "install",
                InstallScope::System,
                UpdateLane::Lane1Live,
                serde_json::to_string(targets).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::RpmRemove { targets } => (
                "dnf5",
                "remove",
                InstallScope::System,
                UpdateLane::Lane1Live,
                serde_json::to_string(targets).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::RpmUndo { history_id, .. } => (
                "dnf5",
                "undo",
                InstallScope::System,
                UpdateLane::Lane1Live,
                serde_json::to_string(&vec![format!("#{history_id}")])
                    .unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::HomebrewInstall { formula, .. } => (
                "homebrew",
                "install",
                InstallScope::User,
                UpdateLane::Lane1Live,
                serde_json::to_string(&vec![formula]).unwrap_or_else(|_| "[]".into()),
            ),
            TxActionKind::Lane1Updates { items } => {
                let ids: Vec<&str> = items.iter().map(|i| i.pkg_name.as_str()).collect();
                (
                    "flatpak",
                    "upgrade",
                    InstallScope::System,
                    UpdateLane::Lane1Live,
                    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
                )
            }
            TxActionKind::Lane2Updates { plan } => {
                let ids: Vec<&str> = plan
                    .lane2_offline_reboot
                    .iter()
                    .map(|i| i.pkg_name.as_str())
                    .collect();
                (
                    "dnf5",
                    "offline_upgrade",
                    InstallScope::System,
                    UpdateLane::Lane2OfflineReboot,
                    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
                )
            }
            TxActionKind::RpmUpgradeLive { items } => {
                let ids: Vec<&str> = items.iter().map(|i| i.pkg_name.as_str()).collect();
                (
                    "dnf5",
                    "live_upgrade",
                    InstallScope::System,
                    UpdateLane::Lane1Live,
                    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()),
                )
            }
            TxActionKind::BlueprintApply { blueprint_name, .. } => (
                "blueprint",
                "apply",
                InstallScope::System,
                UpdateLane::Lane1Live,
                serde_json::to_string(&vec![blueprint_name]).unwrap_or_else(|_| "[]".into()),
            ),
        }
    }

    fn primary_target_hint(&self) -> Option<String> {
        match &self.action {
            TxActionKind::FlatpakInstall { target, .. } => Some(target.clone()),
            TxActionKind::FlatpakInstallFile { display_name, .. } => Some(display_name.clone()),
            TxActionKind::FlatpakAddRemote { remote_name, .. } => Some(remote_name.clone()),
            TxActionKind::FlatpakRemove { app_id, .. } => Some(app_id.clone()),
            TxActionKind::FlatpakMigrate { plan, .. } => Some(plan.from_app_id.clone()),
            TxActionKind::RpmInstall { targets, .. } | TxActionKind::RpmRemove { targets } => {
                targets.first().cloned()
            }
            TxActionKind::RpmUndo { history_id, .. } => Some(format!("history #{history_id}")),
            TxActionKind::HomebrewInstall { formula, .. } => Some(formula.clone()),
            _ => None,
        }
    }
}

/// POSIX single-quote a CLI argument only when it contains whitespace or shell metacharacters.
pub fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | ':' | '@' | '+' | ',' | '=')
        })
    {
        return arg.to_string();
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// Format a signed disk-space delta (`+14.2 MiB`, `-8.0 MiB`, `0 B`).
pub fn format_signed_bytes(delta: i64) -> String {
    if delta == 0 {
        "0 B".to_string()
    } else if delta > 0 {
        format!("+{}", format_bytes(delta as u64))
    } else {
        format!("-{}", format_bytes(delta.unsigned_abs()))
    }
}

/// Redact sensitive user paths (`/home/<user>`, `/run/user/<uid>`), auth tokens, URL query
/// secrets, emails, IPv4s, and MACs from console logs before copying (`[Copy Redacted Log]`).
pub fn redact_log_text(raw: &str) -> String {
    let current_user = std::env::var("USER")
        .ok()
        .filter(|u| u.len() >= 2 && u != "root");

    let mut out_lines = Vec::new();
    for line in raw.lines() {
        let mut s = redact_home_paths(line);
        s = redact_run_user_paths(&s);
        if let Some(ref user) = current_user {
            s = s.replace(&format!("/run/user/{user}"), "/run/user/<REDACTED>");
        }
        s = redact_secret_keyvals(&s);
        s = redact_tokens_and_network(&s);
        out_lines.push(s);
    }
    out_lines.join("\n")
}

#[derive(Debug)]
enum TxExecOutcome {
    Succeeded(String),
    Failed(String),
    Canceled,
}

struct ActiveCancel {
    job_id: u64,
    tx: watch::Sender<bool>,
}

/// Present the reusable Pre-Commit Transaction Diff & Live Console `adw::Dialog`.
pub fn open_tx_dialog(ctx: &Rc<AppContext>, spec: TxPreviewSpec) {
    open_tx_dialog_internal(ctx, spec, false);
}

fn open_tx_dialog_internal(ctx: &Rc<AppContext>, spec: TxPreviewSpec, auto_execute: bool) {
    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(16)
        .margin_end(16)
        .build();

    body.append(&jx_section_overline("TRANSACTION PREVIEW"));

    if !spec.subtitle.is_empty() {
        body.append(
            &gtk4::Label::builder()
                .label(&spec.subtitle)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .css_classes(["jx-editorial"])
                .build(),
        );
    }

    let spec_state = Rc::new(RefCell::new(spec.clone()));
    let include_recommends = Rc::new(Cell::new(spec.initial_include_recommends));
    let is_running = Rc::new(Cell::new(false));
    let is_replanning = Rc::new(Cell::new(false));
    let replan_gen = Rc::new(Cell::new(0u64));

    // 1. Summary Metrics Strip (wrapping FlowBox so pills never overflow narrow dialogs)
    let metrics_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .row_spacing(8)
        .column_spacing(8)
        .max_children_per_line(6)
        .build();
    body.append(&metrics_flow);

    // 2. Explicit Downgrade Schema Risk Opt-In (default false — never silently bypassed!)
    let downgrade_notice = spec.downgrade_risk_notice();
    let requires_downgrade_ack = Rc::new(Cell::new(downgrade_notice.is_some()));
    let downgrade_ack_checked = Rc::new(Cell::new(false));
    let downgrade_check_opt = if let Some(ref notice) = downgrade_notice {
        let warn_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .build();
        warn_box.append(&jx_alert(
            "warning",
            "boreal-warning-symbolic",
            "Downgrade Schema Compatibility Warning",
            Some(notice),
        ));
        let cb = gtk4::CheckButton::builder()
            .label("I understand downgrading may cause config/database schema incompatibility")
            .active(false)
            .build();
        warn_box.append(&cb);
        body.append(&warn_box);
        Some(cb)
    } else {
        None
    };

    // 3. Optional `[Include Recommends]` Switch (ONLY for RPM Install & Lane 2 System Updates)
    let recommends_switch = if spec.shows_recommends_toggle() {
        let g = plain_pref_group("", None);
        let sw = plain_switch_row(
            "Include Recommends (install_weak_deps)",
            Some(
                "Maps to DNF5's allowlisted install_weak_deps config key. Disable for minimal installs.",
            ),
            spec.initial_include_recommends,
        );
        switch_row_icon(&sw, "boreal-package-symbolic");
        g.add(&sw);
        body.append(&g);
        Some(sw)
    } else {
        None
    };

    // 4. Copyable Shell-Quoted CLI Command
    let cli_panel = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .css_classes(["jx-panel"])
        .build();
    let initial_cmd = spec.equivalent_cli_command(spec.initial_include_recommends);
    let cli_label = gtk4::Label::builder()
        .label(&initial_cmd)
        .tooltip_text(&initial_cmd)
        .xalign(0.0)
        .hexpand(true)
        .selectable(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["boreal-code", "jx-mono"])
        .build();
    let copy_cmd_btn = gtk4::Button::builder()
        .label("Copy Command")
        .tooltip_text("Copy equivalent shell command to clipboard")
        .valign(gtk4::Align::Center)
        .build();
    cli_panel.append(&cli_label);
    cli_panel.append(&copy_cmd_btn);
    body.append(&cli_panel);

    // 5. Structured Diff Container (+ Installing / ⇄ Replacing / - Removing)
    let diff_container = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    body.append(&diff_container);

    let render_diff: Rc<dyn Fn()> = {
        let spec_state = Rc::clone(&spec_state);
        let metrics_flow = metrics_flow.clone();
        let diff_container = diff_container.clone();
        Rc::new(move || {
            let sp = spec_state.borrow();
            while let Some(ch) = metrics_flow.first_child() {
                metrics_flow.remove(&ch);
            }
            let (ins, rep, rem) = sp.section_counts();
            if ins > 0 {
                metrics_flow.insert(
                    &build_pill(&format!("+ {ins} Installing"), "pill-safe", None),
                    -1,
                );
            }
            if rep > 0 {
                metrics_flow.insert(
                    &build_pill(&format!("⇄ {rep} Replacing"), "pill-accent", None),
                    -1,
                );
            }
            if rem > 0 {
                metrics_flow.insert(
                    &build_pill(&format!("- {rem} Removing"), "pill-danger", None),
                    -1,
                );
            }
            let dl_pill = build_pill(
                &format!("Download: {}", format_bytes(sp.total_download_bytes)),
                "pill-muted",
                None,
            );
            dl_pill.add_css_class("jx-mono");
            metrics_flow.insert(&dl_pill, -1);

            let disk_pill = build_pill(
                &format!("Net Disk: {}", format_signed_bytes(sp.net_disk_delta_bytes)),
                if sp.net_disk_delta_bytes < 0 {
                    "pill-safe"
                } else {
                    "pill-muted"
                },
                None,
            );
            disk_pill.add_css_class("jx-mono");
            metrics_flow.insert(&disk_pill, -1);

            while let Some(ch) = diff_container.first_child() {
                diff_container.remove(&ch);
            }

            if sp.items.is_empty() {
                let g = plain_pref_group("", None);
                {
                    let r = plain_action_row(
                        "No package deltas queued",
                        Some(
                            "Click the primary action button below to verify or run against live backends.",
                        ),
                    );
                    row_icon(&r, "boreal-info-symbolic");
                    g.add(&r);
                }
                diff_container.append(&g);
                return;
            }

            for (sec, title) in [
                (TxDiffSection::Installing, "+ Installing"),
                (TxDiffSection::Replacing, "⇄ Replacing"),
                (TxDiffSection::Removing, "- Removing"),
            ] {
                let group_items: Vec<&TxDiffItem> =
                    sp.items.iter().filter(|i| i.section == sec).collect();
                if group_items.is_empty() {
                    continue;
                }
                let g = plain_pref_group(&format!("{title} ({})", group_items.len()), None);
                for item in group_items.iter().take(40) {
                    let row = plain_action_row(
                        &format!("{} {}", sec.symbol(), item.name),
                        if item.detail.is_empty() {
                            None
                        } else {
                            Some(item.detail.as_str())
                        },
                    );
                    row_icon(
                        &row,
                        match sec {
                            TxDiffSection::Installing => "boreal-install-symbolic",
                            TxDiffSection::Replacing => "boreal-compare-symbolic",
                            TxDiffSection::Removing => "boreal-trash-symbolic",
                        },
                    );
                    if item.download_bytes > 0 {
                        let p = build_pill(
                            &format!("{} dl", format_bytes(item.download_bytes)),
                            "pill-muted",
                            None,
                        );
                        p.add_css_class("jx-mono");
                        row.add_suffix(&p);
                    }
                    if item.disk_delta_bytes != 0 {
                        let p = build_pill(
                            &format_signed_bytes(item.disk_delta_bytes),
                            sec.pill_css(),
                            None,
                        );
                        p.add_css_class("jx-mono");
                        row.add_suffix(&p);
                    }
                    g.add(&row);
                }
                if group_items.len() > 40 {
                    {
                        let r = plain_action_row(
                            &format!("… and {} more item(s)", group_items.len() - 40),
                            None,
                        );
                        row_icon(&r, "boreal-chevron-down-symbolic");
                        g.add(&r);
                    }
                }
                diff_container.append(&g);
            }
        })
    };
    render_diff();

    // 6. Collapsible `[>_ Live Console]` TextView + `[Copy Redacted Log]`
    let console_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();

    let console_buf = gtk4::TextBuffer::new(None);
    console_buf.set_text("Ready. Click the primary action button to run and stream live output.\n");
    let console_view = gtk4::TextView::builder()
        .buffer(&console_buf)
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .build();
    let console_scroll = gtk4::ScrolledWindow::builder()
        .min_content_height(140)
        .max_content_height(200)
        .child(&console_view)
        .css_classes(["boreal-console"])
        .build();
    console_box.append(&console_scroll);

    let console_tools = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .build();
    let copy_log_btn = gtk4::Button::builder()
        .label("Copy Redacted Log")
        .tooltip_text(
            "Copy console output with user paths, secrets, emails, IPs, and MACs redacted",
        )
        .css_classes(["flat", "caption"])
        .build();
    console_tools.append(&copy_log_btn);
    console_box.append(&console_tools);

    let console_expander = gtk4::Expander::builder()
        .label(">_ Live Console")
        .expanded(false)
        .child(&console_box)
        .build();
    body.append(&console_expander);

    // Actionable Fix-It Recovery Slot (revealed automatically if execution fails)
    let fixit_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .visible(false)
        .build();
    body.append(&fixit_bar);

    // 7. Sticky Bottom Action Bar (always visible without scrolling)
    let footer_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(16)
        .margin_end(16)
        .build();

    let footer_status = gtk4::Label::builder()
        .label("")
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk4::pango::EllipsizeMode::End)
        .css_classes(["caption", "dim-label"])
        .build();
    footer_bar.append(&footer_status);

    let cancel_close_btn = gtk4::Button::builder()
        .label("Close")
        .css_classes(["jx-btn-secondary"])
        .build();
    let exec_btn = gtk4::Button::builder()
        .label(&spec.primary_button_label)
        .css_classes(if spec.destructive {
            ["destructive-action"]
        } else {
            ["suggested-action"]
        })
        .build();
    footer_bar.append(&cancel_close_btn);
    footer_bar.append(&exec_btn);

    let update_exec_sensitivity: Rc<dyn Fn()> = {
        let exec_btn = exec_btn.clone();
        let is_running = Rc::clone(&is_running);
        let is_replanning = Rc::clone(&is_replanning);
        let requires_downgrade_ack = Rc::clone(&requires_downgrade_ack);
        let downgrade_ack_checked = Rc::clone(&downgrade_ack_checked);
        Rc::new(move || {
            let blocked_by_ack = requires_downgrade_ack.get() && !downgrade_ack_checked.get();
            exec_btn.set_sensitive(!is_running.get() && !is_replanning.get() && !blocked_by_ack);
        })
    };
    update_exec_sensitivity();

    // Present dialog via shared JX helper (adds `.jx`, clamps height <= 520px, wraps in ToastOverlay, adds sticky footer)
    let (dialog, toast_overlay) =
        present_jx_dialog(ctx, &spec.title, 720, 520, &body, Some(&footer_bar));

    // Wire in-dialog clipboard toasts
    {
        let lbl = cli_label.clone();
        let to_c = toast_overlay.clone();
        copy_cmd_btn.connect_clicked(move |btn| {
            let text = lbl.text();
            btn.clipboard().set_text(&text);
            to_c.add_toast(plain_toast("Copied equivalent CLI command"));
        });
    }
    {
        let buf = console_buf.clone();
        let to_c = toast_overlay.clone();
        copy_log_btn.connect_clicked(move |btn| {
            let raw = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            let redacted = redact_log_text(&raw);
            btn.clipboard().set_text(&redacted);
            to_c.add_toast(plain_toast("Copied redacted transaction log to clipboard"));
        });
    }

    // Wire Downgrade Schema Risk opt-in checkbox
    if let Some(ref cb) = downgrade_check_opt {
        let ack_flag = Rc::clone(&downgrade_ack_checked);
        let upd = Rc::clone(&update_exec_sensitivity);
        cb.connect_toggled(move |btn| {
            ack_flag.set(btn.is_active());
            upd();
        });
    }

    // Wire `[Include Recommends]` toggle with generation guard + OfflineUpgrade preservation
    if let Some(ref sw) = recommends_switch {
        let ctx_r = Rc::clone(ctx);
        let spec_r = Rc::clone(&spec_state);
        let inc_r = Rc::clone(&include_recommends);
        let cli_lbl = cli_label.clone();
        let render_r = Rc::clone(&render_diff);
        let buf_r = console_buf.clone();
        let view_r = console_view.clone();
        let gen_r = Rc::clone(&replan_gen);
        let replan_flag = Rc::clone(&is_replanning);
        let upd_r = Rc::clone(&update_exec_sensitivity);
        let status_r = footer_status.clone();

        sw.connect_active_notify(move |row| {
            let val = row.is_active();
            inc_r.set(val);
            let action_clone = spec_r.borrow().action.clone();
            let updated_cmd = spec_r.borrow().equivalent_cli_command(val);
            cli_lbl.set_label(&updated_cmd);
            cli_lbl.set_tooltip_text(Some(&updated_cmd));

            let req_opt = match action_clone {
                TxActionKind::RpmInstall {
                    targets,
                    allow_replace,
                } => {
                    let mut req = TxRequest::install(targets);
                    req.allow_erasing = allow_replace;
                    req.install_weak_deps = Some(val);
                    Some(req)
                }
                TxActionKind::Lane2Updates { .. } => {
                    let mut req = TxRequest::upgrade_all(true);
                    req.operation = TxOperation::OfflineUpgrade;
                    req.install_weak_deps = Some(val);
                    Some(req)
                }
                TxActionKind::RpmUpgradeLive { .. } => {
                    let mut req = TxRequest::upgrade_all(false);
                    req.install_weak_deps = Some(val);
                    Some(req)
                }
                _ => None,
            };

            if let Some(req) = req_opt {
                let my_gen = gen_r.get().wrapping_add(1);
                gen_r.set(my_gen);
                replan_flag.set(true);
                upd_r();
                status_r.set_label("Re-solving DNF5 dry-run…");
                append_console_line(
                    &buf_r,
                    &view_r,
                    &format!("Re-resolving DNF5 dry-run (install_weak_deps={val})…"),
                );

                let spec_weak = Rc::clone(&spec_r);
                let render_weak = Rc::clone(&render_r);
                let buf_weak = buf_r.downgrade();
                let view_weak = view_r.downgrade();
                let gen_check = Rc::clone(&gen_r);
                let replan_done = Rc::clone(&replan_flag);
                let upd_done = Rc::clone(&upd_r);
                let status_done = status_r.downgrade();

                ctx_r.spawn_bg(
                    async move { Dnf5Backend::new().plan_goal(&req).await },
                    move |res| {
                        if gen_check.get() != my_gen {
                            return;
                        }
                        replan_done.set(false);
                        upd_done();
                        if let Some(st) = status_done.upgrade() {
                            st.set_label("");
                        }
                        let (Some(tb), Some(tv)) = (buf_weak.upgrade(), view_weak.upgrade()) else {
                            return;
                        };
                        match res {
                            Ok(plan) => {
                                apply_resolved_plan(&mut spec_weak.borrow_mut(), &plan);
                                render_weak();
                                append_console_line(
                                    &tb,
                                    &tv,
                                    &format!(
                                        "Dry-run updated: {} package(s), download {}, net disk {}.",
                                        plan.deltas.len(),
                                        format_bytes(plan.total_download_bytes),
                                        format_signed_bytes(plan.net_install_bytes)
                                    ),
                                );
                            }
                            Err(err) => {
                                append_console_line(
                                    &tb,
                                    &tv,
                                    &format!("DNF5 re-plan note: {}", err.summary),
                                );
                            }
                        }
                    },
                );
            }
        });
    }

    // Active cancellation state shared across Cancel button, dialog close, and Activity Queue cancel
    let active_cancel: Rc<RefCell<Option<ActiveCancel>>> = Rc::new(RefCell::new(None));
    let dialog_open = Rc::new(Cell::new(true));

    // Cancel / Close button behavior
    {
        let dlg = dialog.clone();
        let ctx_c = Rc::clone(ctx);
        let cancel_slot = Rc::clone(&active_cancel);
        let running_flag = Rc::clone(&is_running);
        let status_c = footer_status.clone();
        cancel_close_btn.connect_clicked(move |btn| {
            if running_flag.get() {
                if let Some(active) = cancel_slot.borrow_mut().take() {
                    let _ = active.tx.send(true);
                    ctx_c.cancel_activity(active.job_id);
                    btn.set_sensitive(false);
                    status_c.set_label("Canceling transaction…");
                }
            } else {
                dlg.close();
            }
        });
    }

    // Ensure closing via Esc / X always signals cancellation cleanly
    {
        let ctx_cl = Rc::clone(ctx);
        let cancel_slot = Rc::clone(&active_cancel);
        let open_flag = Rc::clone(&dialog_open);
        dialog.connect_closed(move |_| {
            open_flag.set(false);
            if let Some(active) = cancel_slot.borrow_mut().take() {
                let _ = active.tx.send(true);
                ctx_cl.cancel_activity(active.job_id);
            }
        });
    }

    // Core transaction runner closure
    let start_execution: Rc<dyn Fn()> = {
        let ctx_e = Rc::clone(ctx);
        let spec_e = Rc::clone(&spec_state);
        let inc_e = Rc::clone(&include_recommends);
        let ack_e = Rc::clone(&downgrade_ack_checked);
        let running_e = Rc::clone(&is_running);
        let upd_e = Rc::clone(&update_exec_sensitivity);
        let cancel_slot_e = Rc::clone(&active_cancel);
        let cancel_btn_e = cancel_close_btn.clone();
        let status_e = footer_status.clone();
        let buf_e = console_buf.clone();
        let view_e = console_view.clone();
        let exp_e = console_expander.clone();
        let fixit_e = fixit_bar.clone();
        let dlg_e = dialog.clone();
        let toast_e = toast_overlay.clone();
        let open_flag_e = Rc::clone(&dialog_open);
        let rec_sw_e = recommends_switch.clone();
        let dg_cb_e = downgrade_check_opt.clone();

        Rc::new(move || {
            if running_e.get() {
                return;
            }
            running_e.set(true);
            upd_e();
            if let Some(ref sw) = rec_sw_e {
                sw.set_sensitive(false);
            }
            if let Some(ref cb) = dg_cb_e {
                cb.set_sensitive(false);
            }
            cancel_btn_e.set_label("Cancel");
            cancel_btn_e.add_css_class("destructive-action");
            cancel_btn_e.set_sensitive(true);
            status_e.set_label("Running transaction…");

            exp_e.set_expanded(true);
            fixit_e.set_visible(false);
            while let Some(ch) = fixit_e.first_child() {
                fixit_e.remove(&ch);
            }

            let snap = spec_e.borrow().clone();
            let weak_deps = inc_e.get();
            let ack_downgrade = ack_e.get();
            let (backend_name, op_name, scope, lane, targets_json) = snap.journal_meta();
            let job_id = ctx_e.start_activity(snap.title.clone(), backend_name);

            let (cancel_tx, cancel_rx) = watch::channel(false);
            *cancel_slot_e.borrow_mut() = Some(ActiveCancel {
                job_id,
                tx: cancel_tx.clone(),
            });
            {
                let cancel_tx_activity = cancel_tx.clone();
                let slot_activity = Rc::clone(&cancel_slot_e);
                ctx_e.register_job_cancel(job_id, move || {
                    let _ = cancel_tx_activity.send(true);
                    let mut guard = slot_activity.borrow_mut();
                    if guard.as_ref().is_some_and(|a| a.job_id == job_id) {
                        *guard = None;
                    }
                });
            }

            buf_e.set_text("");
            append_console_line(
                &buf_e,
                &view_e,
                &format!("$ {}", snap.equivalent_cli_command(weak_deps)),
            );

            let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel::<TxExecOutcome>();

            let action_bg = snap.action.clone();
            let paths_bg = ctx_e.paths.clone();
            let sudo_bg = ctx_e.sudo();
            let line_tx_bg = line_tx.clone();
            let backend_bg = backend_name.to_string();
            let op_bg = op_name.to_string();
            let targets_bg = targets_json.clone();

            ctx_e.runtime().spawn(async move {
                // Record transaction lifecycle directly in local StateDb (never double-enqueue to boreald!).
                let local_tx_id =
                    record_local_tx_start(&paths_bg, &backend_bg, &op_bg, scope, lane, &targets_bg);
                let outcome = execute_tx_action(
                    action_bg,
                    sudo_bg,
                    weak_deps,
                    ack_downgrade,
                    line_tx_bg,
                    cancel_rx,
                )
                .await;
                if let Some(ref tx_id) = local_tx_id {
                    record_local_tx_finish(&paths_bg, tx_id, &outcome);
                }
                let _ = done_tx.send(outcome);
            });

            // Stream real console lines live onto the GTK main thread with auto-scroll
            let buf_stream = buf_e.clone();
            let view_stream = view_e.clone();
            let ctx_stream = Rc::downgrade(&ctx_e);
            glib::MainContext::default().spawn_local(async move {
                while let Some(line) = line_rx.recv().await {
                    append_console_line(&buf_stream, &view_stream, &line);
                    if let Some(ctx) = ctx_stream.upgrade() {
                        ctx.log_activity(line);
                    }
                }
            });

            // Handle final completion, post-tx refresh, and Fix-It recovery callbacks
            let running_done = Rc::clone(&running_e);
            let upd_done = Rc::clone(&upd_e);
            let cancel_slot_done = Rc::clone(&cancel_slot_e);
            let cancel_btn_done = cancel_btn_e.downgrade();
            let status_done = status_e.downgrade();
            let buf_done = buf_e.downgrade();
            let view_done = view_e.downgrade();
            let fixit_done = fixit_e.downgrade();
            let dlg_done = dlg_e.downgrade();
            let toast_done = toast_e.downgrade();
            let open_done = Rc::clone(&open_flag_e);
            let ctx_done = Rc::downgrade(&ctx_e);
            let rec_sw_done = rec_sw_e.clone();
            let dg_cb_done = dg_cb_e.clone();
            let target_hint = snap.primary_target_hint();
            let retry_spec = snap.clone();

            glib::MainContext::default().spawn_local(async move {
                let Ok(outcome) = done_rx.await else {
                    return;
                };
                running_done.set(false);
                {
                    let mut guard = cancel_slot_done.borrow_mut();
                    if guard.as_ref().is_some_and(|a| a.job_id == job_id) {
                        *guard = None;
                    }
                }
                upd_done();
                if let Some(ref sw) = rec_sw_done {
                    sw.set_sensitive(true);
                }
                if let Some(ref cb) = dg_cb_done {
                    cb.set_sensitive(true);
                }
                if let Some(cb) = cancel_btn_done.upgrade() {
                    cb.set_label("Close");
                    cb.remove_css_class("destructive-action");
                    cb.set_sensitive(true);
                }

                let Some(ctx) = ctx_done.upgrade() else {
                    return;
                };
                match outcome {
                    TxExecOutcome::Succeeded(summary) => {
                        if let (Some(tb), Some(tv)) = (buf_done.upgrade(), view_done.upgrade()) {
                            append_console_line(&tb, &tv, &format!("[OK] {summary}"));
                        }
                        if let Some(st) = status_done.upgrade() {
                            st.set_label("Completed successfully");
                        }
                        ctx.finish_activity(job_id, true, &summary);
                        ctx.notify_tx_finished();
                        if open_done.get()
                            && let Some(to) = toast_done.upgrade()
                        {
                            to.add_toast(plain_toast(&summary));
                        } else {
                            ctx.toast(&summary);
                        }
                    }
                    TxExecOutcome::Canceled => {
                        if let (Some(tb), Some(tv)) = (buf_done.upgrade(), view_done.upgrade()) {
                            append_console_line(&tb, &tv, "[CANCELED] Transaction canceled by user.");
                        }
                        if let Some(st) = status_done.upgrade() {
                            st.set_label("Canceled by user");
                        }
                        ctx.cancel_activity(job_id);
                        if open_done.get()
                            && let Some(to) = toast_done.upgrade()
                        {
                            to.add_toast(plain_toast("Transaction canceled"));
                        } else {
                            ctx.toast("Transaction canceled");
                        }
                    }
                    TxExecOutcome::Failed(err) => {
                        if let (Some(tb), Some(tv)) = (buf_done.upgrade(), view_done.upgrade()) {
                            append_console_line(&tb, &tv, &format!("[ERROR] {err}"));
                        }
                        if let Some(st) = status_done.upgrade() {
                            st.set_label("Transaction failed");
                        }
                        ctx.finish_activity(job_id, false, &err);
                        if open_done.get()
                            && let Some(to) = toast_done.upgrade()
                        {
                            to.add_toast(plain_toast(&format!("Transaction failed: {err}")));
                        } else {
                            ctx.toast(&format!("Transaction failed: {err}"));
                        }

                        if let Some(fb) = fixit_done.upgrade()
                            && let Some(scenario) =
                                classify_error_to_fixit(&err, target_hint.as_deref())
                        {
                            fb.append(
                                &gtk4::Label::builder()
                                    .label("Suggested Recovery Available:")
                                    .hexpand(true)
                                    .xalign(0.0)
                                    .css_classes(["caption", "dim-label"])
                                    .build(),
                            );
                            let fix_btn = gtk4::Button::builder()
                                .label("Open Fix-It Assistant…")
                                .css_classes(["suggested-action"])
                                .build();
                            let ctx_f = Rc::clone(&ctx);
                            let dlg_w = dlg_done.clone();
                            let retry_spec_f = retry_spec.clone();
                            fix_btn.connect_clicked(move |_| {
                                if let Some(d) = dlg_w.upgrade() {
                                    d.close();
                                }
                                let ctx_retry = Rc::clone(&ctx_f);
                                let spec_retry = retry_spec_f.clone();
                                let on_retry: Rc<dyn Fn()> = Rc::new(move || {
                                    open_tx_dialog_internal(&ctx_retry, spec_retry.clone(), true);
                                });
                                let ctx_gpg = Rc::clone(&ctx_f);
                                let spec_gpg = retry_spec_f.clone();
                                let on_gpg: Rc<dyn Fn(bool)> = Rc::new(move |approved| {
                                    if approved {
                                        ctx_gpg.log_activity(
                                            "[tx] GPG key approved via Fix-It — retrying transaction",
                                        );
                                        open_tx_dialog_internal(
                                            &ctx_gpg,
                                            spec_gpg.clone(),
                                            false,
                                        );
                                    } else {
                                        ctx_gpg.log_activity(
                                            "[tx] GPG key rejected via Fix-It — transaction remains aborted",
                                        );
                                    }
                                });
                                open_fixit_dialog(
                                    &ctx_f,
                                    scenario.clone(),
                                    FixItCallbacks {
                                        on_retry: Some(on_retry),
                                        on_gpg_decision: Some(on_gpg),
                                    },
                                );
                            });
                            fb.append(&fix_btn);
                            fb.set_visible(true);
                        }
                    }
                }
            });
        })
    };

    {
        let start = Rc::clone(&start_execution);
        exec_btn.connect_clicked(move |_| start());
    }

    if auto_execute && !requires_downgrade_ack.get() {
        let start = Rc::clone(&start_execution);
        glib::idle_add_local_once(move || start());
    }
}

fn record_local_tx_start(
    paths: &BorealPaths,
    backend: &str,
    operation: &str,
    scope: InstallScope,
    lane: UpdateLane,
    targets_json: &str,
) -> Option<String> {
    let db = StateDb::open(paths).ok()?;
    let now = jiff::Timestamp::now().as_second();
    let ms = jiff::Timestamp::now().as_millisecond();
    let seq = LOCAL_TX_SEQ.fetch_add(1, Ordering::Relaxed);
    let tx_id = format!("gui-{ms}-{seq}");
    let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "local".to_string());
    let rec = TxRecord {
        tx_id: tx_id.clone(),
        created_at: now,
        updated_at: now,
        priority: 0,
        state: TxState::Committing,
        phase_cancellable: true,
        backend: backend.to_string(),
        operation: operation.to_string(),
        scope,
        lane,
        targets_json: targets_json.to_string(),
        resolved_plan_json: None,
        pre_snapshot_ref: None,
        progress_pct: 0.1,
        bytes_done: 0,
        bytes_total: 0,
        retry_count: 0,
        error_code: None,
        error_detail: None,
        boot_id,
    };
    db.enqueue_tx(&rec).ok()?;
    Some(tx_id)
}

fn record_local_tx_finish(paths: &BorealPaths, tx_id: &str, outcome: &TxExecOutcome) {
    let Ok(db) = StateDb::open(paths) else {
        return;
    };
    let now = jiff::Timestamp::now().as_second();
    match outcome {
        TxExecOutcome::Succeeded(_) => {
            let _ =
                db.update_tx_state(tx_id, TxState::Committed, false, 1.0, 0, 0, None, None, now);
        }
        TxExecOutcome::Canceled => {
            let _ = db.update_tx_state(
                tx_id,
                TxState::Canceled,
                false,
                0.0,
                0,
                0,
                Some("USER_CANCELED"),
                Some("Canceled by user"),
                now,
            );
        }
        TxExecOutcome::Failed(err) => {
            let _ = db.update_tx_state(
                tx_id,
                TxState::Failed,
                false,
                0.0,
                0,
                0,
                Some("TX_FAILED"),
                Some(err),
                now,
            );
        }
    }
}

fn apply_resolved_plan(spec: &mut TxPreviewSpec, plan: &ResolvedPlan) {
    spec.total_download_bytes = plan.total_download_bytes;
    spec.net_disk_delta_bytes = plan.net_install_bytes;
    spec.items = plan
        .deltas
        .iter()
        .map(|d| {
            let act = d.action.to_ascii_lowercase();
            let section = if act.contains("remove") || act.contains("erase") {
                TxDiffSection::Removing
            } else if act.contains("upgrade")
                || act.contains("replace")
                || act.contains("downgrade")
                || act.contains("obsolete")
            {
                TxDiffSection::Replacing
            } else {
                TxDiffSection::Installing
            };
            TxDiffItem {
                section,
                name: format!("{} ({})", d.name, d.arch),
                detail: match &d.from_evr {
                    Some(old) => format!("{old} -> {} · {}", d.evr, d.repo_id),
                    None => format!("{} · {}", d.evr, d.repo_id),
                },
                download_bytes: d.download_bytes,
                disk_delta_bytes: if section == TxDiffSection::Removing {
                    -(d.install_bytes as i64)
                } else {
                    d.install_bytes as i64
                },
            }
        })
        .collect();
}

fn append_console_line(buf: &gtk4::TextBuffer, view: &gtk4::TextView, line: &str) {
    let mut end = buf.end_iter();
    buf.insert(&mut end, line);
    buf.insert(&mut end, "\n");
    let after = buf.end_iter();
    let mark = buf.create_mark(None, &after, false);
    view.scroll_to_mark(&mark, 0.0, false, 0.0, 1.0);
    buf.delete_mark(&mark);
}

fn scope_cli_flag(scope: InstallScope) -> &'static str {
    if scope == InstallScope::User {
        "--user"
    } else {
        "--system"
    }
}

fn collect_flatpak_update_ids(items: &[UpdateItem], scope: InstallScope) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        if item.source_kind == SourceKind::Flatpak
            && item.scope == scope
            && !item.pkg_name.trim().is_empty()
            && seen.insert(item.pkg_name.clone())
        {
            out.push(item.pkg_name.clone());
        }
    }
    out
}

fn is_canceled(cancel_rx: &watch::Receiver<bool>) -> bool {
    *cancel_rx.borrow()
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    loop {
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if *cancel_rx.borrow() {
            return;
        }
    }
}

async fn execute_tx_action(
    action: TxActionKind,
    sudo: SudoPromptHandle,
    include_recommends: bool,
    acknowledge_downgrade_risk: bool,
    log_tx: mpsc::UnboundedSender<String>,
    mut cancel_rx: watch::Receiver<bool>,
) -> TxExecOutcome {
    if is_canceled(&cancel_rx) {
        return TxExecOutcome::Canceled;
    }

    match action {
        TxActionKind::FlatpakInstall {
            display_name,
            origin,
            target,
            scope,
        } => {
            let scope_flag = scope_cli_flag(scope);
            match sudo
                .run_flatpak_streaming(
                    scope,
                    &[
                        "install",
                        scope_flag,
                        "-y",
                        "--noninteractive",
                        &origin,
                        &target,
                    ],
                    &log_tx,
                    &mut cancel_rx,
                )
                .await
            {
                SudoCmdOutcome::Ok => {
                    TxExecOutcome::Succeeded(format!("Installed {display_name} ({origin})"))
                }
                SudoCmdOutcome::Canceled => TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::FlatpakInstallFile {
            display_name,
            path,
            is_bundle,
            scope,
        } => {
            let scope_flag = scope_cli_flag(scope);
            let mode_flag = if is_bundle { "--bundle" } else { "--from" };
            let path_str = path.to_string_lossy().to_string();
            match sudo
                .run_flatpak_streaming(
                    scope,
                    &[
                        "install",
                        scope_flag,
                        "-y",
                        "--noninteractive",
                        mode_flag,
                        &path_str,
                    ],
                    &log_tx,
                    &mut cancel_rx,
                )
                .await
            {
                SudoCmdOutcome::Ok => {
                    TxExecOutcome::Succeeded(format!("Installed {display_name} via Flatpak"))
                }
                SudoCmdOutcome::Canceled => TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::FlatpakAddRemote {
            display_name,
            remote_name,
            path,
            scope,
        } => {
            let scope_flag = scope_cli_flag(scope);
            let path_str = path.to_string_lossy().to_string();
            match sudo
                .run_flatpak_streaming(
                    scope,
                    &[
                        "remote-add",
                        scope_flag,
                        "--if-not-exists",
                        "--from",
                        &remote_name,
                        &path_str,
                    ],
                    &log_tx,
                    &mut cancel_rx,
                )
                .await
            {
                SudoCmdOutcome::Ok => TxExecOutcome::Succeeded(format!(
                    "Added Flatpak remote `{remote_name}` ({display_name})"
                )),
                SudoCmdOutcome::Canceled => TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::FlatpakRemove {
            display_name,
            app_id,
            scope,
            clear_cache,
            delete_data,
            snapshot_first,
        } => {
            let fp = FlatpakBackend::new();
            if snapshot_first {
                let _ = log_tx.send(format!("Taking pre-uninstall CoW snapshot of {app_id}…"));
                match fp.snapshot_app_data(&app_id, Some("Pre-uninstall safety snapshot")) {
                    Ok(snap) => {
                        let _ = log_tx.send(format!(
                            "Snapshot {} saved ({})",
                            snap.snapshot_id,
                            format_bytes(snap.original_bytes)
                        ));
                    }
                    Err(e) => {
                        let _ = log_tx.send(format!("Snapshot skipped: {e}"));
                    }
                }
            }
            if is_canceled(&cancel_rx) {
                return TxExecOutcome::Canceled;
            }
            if clear_cache {
                let cache_dir = fp.paths().var_app_dir.join(&app_id).join("cache");
                if cache_dir.is_dir() && std::fs::remove_dir_all(&cache_dir).is_ok() {
                    let _ = log_tx.send(format!("Cleared cache directory {}", cache_dir.display()));
                }
            }
            let scope_flag = scope_cli_flag(scope);
            let mut args = vec!["uninstall", scope_flag, "-y", "--noninteractive"];
            if delete_data {
                args.push("--delete-data");
            }
            args.push(&app_id);
            match sudo
                .run_flatpak_streaming(scope, &args, &log_tx, &mut cancel_rx)
                .await
            {
                SudoCmdOutcome::Ok => TxExecOutcome::Succeeded(format!("Removed {display_name}")),
                SudoCmdOutcome::Canceled => TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::FlatpakMigrate { plan, dry_run } => {
            if plan.downgrade_risk.is_some() && !acknowledge_downgrade_risk {
                return TxExecOutcome::Failed(
                    "Downgrade schema risk acknowledgement is required before migrating."
                        .to_string(),
                );
            }
            let _ = log_tx.send(format!(
                "Executing 6-phase migration: {} ({}) -> {} ({}) [dry_run={dry_run}, ack_downgrade={acknowledge_downgrade_risk}]",
                plan.from_app_id, plan.from_remote, plan.to_app_id, plan.to_remote
            ));
            let fp_mig = FlatpakBackend::new();
            let mig_opts = MigrationExecOptions {
                acknowledge_downgrade_risk,
                allow_while_running: false,
                dry_run,
            };
            let res = tokio::select! {
                r = fp_mig.execute_migration(&plan, &mig_opts) => r,
                _ = wait_for_cancel(&mut cancel_rx) => return TxExecOutcome::Canceled,
            };
            match res {
                Ok(outcome) => {
                    for step in &outcome.steps {
                        let detail = step.detail.as_deref().unwrap_or("");
                        let _ = log_tx.send(format!(
                            "  [{:?}] {} {}",
                            step.phase, step.description, detail
                        ));
                    }
                    if outcome.succeeded {
                        TxExecOutcome::Succeeded(outcome.summary)
                    } else {
                        TxExecOutcome::Failed(outcome.summary)
                    }
                }
                Err(e) => TxExecOutcome::Failed(e.to_string()),
            }
        }
        TxActionKind::RpmInstall {
            targets,
            allow_replace,
        } => {
            let is_local_rpm = targets
                .iter()
                .any(|t| t.ends_with(".rpm") || Path::new(t).is_file());
            let _ = log_tx.send(format!(
                "Validating RPM plan via dnf5daemon (install_weak_deps={include_recommends}, allow_erasing={allow_replace})…"
            ));
            let mut req = TxRequest::install(targets.clone());
            req.allow_erasing = allow_replace;
            req.install_weak_deps = Some(include_recommends);
            let dnf = Dnf5Backend::new();
            let plan_res = tokio::select! {
                r = dnf.plan_goal(&req) => r,
                _ = wait_for_cancel(&mut cancel_rx) => return TxExecOutcome::Canceled,
            };
            match plan_res {
                Ok(plan) => {
                    let _ = log_tx.send(format!(
                        "Plan verified: {} item(s), download {}, net disk {}",
                        plan.deltas.len(),
                        format_bytes(plan.total_download_bytes),
                        format_signed_bytes(plan.net_install_bytes)
                    ));
                }
                Err(fail) => {
                    if is_local_rpm && fail.problems.is_empty() {
                        let _ = log_tx.send(format!(
                            "Note: dnf5daemon could not pre-inspect local RPM ({}); continuing via sudo dnf5…",
                            fail.summary
                        ));
                    } else {
                        let _ = log_tx.send(format!("Solver blocked: {}", fail.summary));
                        for p in &fail.problems {
                            let _ = log_tx.send(format!("  - {p}"));
                        }
                        return TxExecOutcome::Failed(fail.summary);
                    }
                }
            }

            let mut args: Vec<String> = vec![
                "install".to_string(),
                "-y".to_string(),
                format!(
                    "--setopt=install_weak_deps={}",
                    if include_recommends { "True" } else { "False" }
                ),
            ];
            if allow_replace {
                args.push("--allowerasing".to_string());
            }
            args.push("--".to_string());
            args.extend(targets.clone());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            match sudo
                .run_streaming("dnf5", &arg_refs, &log_tx, &mut cancel_rx)
                .await
            {
                SudoCmdOutcome::Ok => {
                    TxExecOutcome::Succeeded(format!("Installed RPM(s): {}", targets.join(", ")))
                }
                SudoCmdOutcome::Canceled => TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::RpmRemove { targets } => {
            let mut args: Vec<String> =
                vec!["remove".to_string(), "-y".to_string(), "--".to_string()];
            args.extend(targets.clone());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            match sudo
                .run_streaming("dnf5", &arg_refs, &log_tx, &mut cancel_rx)
                .await
            {
                SudoCmdOutcome::Ok => {
                    TxExecOutcome::Succeeded(format!("Removed RPM(s): {}", targets.join(", ")))
                }
                SudoCmdOutcome::Canceled => TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::RpmUndo {
            history_id,
            allow_erasing,
        } => {
            if !acknowledge_downgrade_risk {
                return TxExecOutcome::Failed(
                    "Downgrade/rollback acknowledgement is required before undoing history."
                        .to_string(),
                );
            }
            let id_str = history_id.to_string();
            let mut args: Vec<&str> = vec!["history", "undo", "-y"];
            if allow_erasing {
                args.push("--allowerasing");
            }
            args.push(&id_str);
            match sudo
                .run_streaming("dnf5", &args, &log_tx, &mut cancel_rx)
                .await
            {
                SudoCmdOutcome::Ok => TxExecOutcome::Succeeded(format!(
                    "Reverted DNF5 history transaction #{history_id}"
                )),
                SudoCmdOutcome::Canceled => TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::HomebrewInstall {
            display_name,
            formula,
        } => {
            let _ = log_tx.send(format!("Installing Homebrew formula `{formula}`…"));
            let brew_bin = DevToolsBackend::brew_path()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "brew".to_string());
            match run_streaming_command(
                &brew_bin,
                &["install", "--", &formula],
                &log_tx,
                &mut cancel_rx,
            )
            .await
            {
                CmdOutcome::Ok => {
                    TxExecOutcome::Succeeded(format!("Installed {display_name} via Homebrew"))
                }
                CmdOutcome::Canceled => TxExecOutcome::Canceled,
                CmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::Lane1Updates { items } => {
            if items.is_empty() {
                let _ = log_tx.send("No Lane 1 items selected for update.".to_string());
                return TxExecOutcome::Succeeded("No Lane 1 updates to apply".to_string());
            }

            let fp_sys = collect_flatpak_update_ids(&items, InstallScope::System);
            let fp_user = collect_flatpak_update_ids(&items, InstallScope::User);
            let brew_pkgs: Vec<String> = items
                .iter()
                .filter(|i| i.source_kind == SourceKind::Homebrew && !i.pkg_name.is_empty())
                .map(|i| i.pkg_name.clone())
                .collect();
            let rpm_pkgs: Vec<String> = items
                .iter()
                .filter(|i| {
                    i.source_kind == SourceKind::Rpm
                        && !i.origin.eq_ignore_ascii_case("fwupd")
                        && !i.canonical_id.starts_with("fwupd:")
                        && !i.pkg_name.is_empty()
                })
                .map(|i| i.pkg_name.clone())
                .collect();
            let fwupd_devs: Vec<String> = items
                .iter()
                .filter(|i| {
                    i.origin.eq_ignore_ascii_case("fwupd") || i.canonical_id.starts_with("fwupd:")
                })
                .map(|i| {
                    i.canonical_id
                        .strip_prefix("fwupd:")
                        .unwrap_or(&i.pkg_name)
                        .to_string()
                })
                .filter(|s| !s.is_empty())
                .collect();

            let mut updated = 0usize;

            if !fp_sys.is_empty() {
                let mut args: Vec<&str> = vec!["update", "--system", "-y", "--noninteractive"];
                for id in &fp_sys {
                    args.push(id.as_str());
                }
                match sudo
                    .run_flatpak_streaming(InstallScope::System, &args, &log_tx, &mut cancel_rx)
                    .await
                {
                    SudoCmdOutcome::Ok => updated += fp_sys.len(),
                    SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    SudoCmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            }
            if !fp_user.is_empty() {
                let mut args: Vec<&str> = vec!["update", "--user", "-y", "--noninteractive"];
                for id in &fp_user {
                    args.push(id.as_str());
                }
                match sudo
                    .run_flatpak_streaming(InstallScope::User, &args, &log_tx, &mut cancel_rx)
                    .await
                {
                    SudoCmdOutcome::Ok => updated += fp_user.len(),
                    SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    SudoCmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            }
            if !brew_pkgs.is_empty() {
                let brew_bin = DevToolsBackend::brew_path()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "brew".to_string());
                let mut args: Vec<&str> = vec!["upgrade", "--"];
                for p in &brew_pkgs {
                    args.push(p.as_str());
                }
                match run_streaming_command(&brew_bin, &args, &log_tx, &mut cancel_rx).await {
                    CmdOutcome::Ok => updated += brew_pkgs.len(),
                    CmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    CmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            }
            if !rpm_pkgs.is_empty() {
                let mut args: Vec<&str> = vec!["upgrade", "-y", "--"];
                for p in &rpm_pkgs {
                    args.push(p.as_str());
                }
                match sudo
                    .run_streaming("dnf5", &args, &log_tx, &mut cancel_rx)
                    .await
                {
                    SudoCmdOutcome::Ok => updated += rpm_pkgs.len(),
                    SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    SudoCmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            }
            for dev_id in &fwupd_devs {
                match sudo
                    .run_streaming(
                        "fwupdmgr",
                        &["update", "-y", dev_id.as_str()],
                        &log_tx,
                        &mut cancel_rx,
                    )
                    .await
                {
                    SudoCmdOutcome::Ok => updated += 1,
                    SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    SudoCmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            }

            if updated == 0 {
                let _ = log_tx.send(
                    "Selected Lane 1 items did not map to Flatpak/Homebrew/RPM/fwupd targets."
                        .to_string(),
                );
            }
            TxExecOutcome::Succeeded(format!("Updated {updated} selected Lane 1 item(s)"))
        }
        TxActionKind::Lane2Updates { plan } => {
            let has_rpms = plan.lane2_offline_reboot.iter().any(|i| {
                i.source_kind == SourceKind::Rpm
                    && !i.origin.eq_ignore_ascii_case("fwupd")
                    && !i.canonical_id.starts_with("fwupd:")
            });
            let has_fwupd = plan.lane2_offline_reboot.iter().any(|i| {
                i.origin.eq_ignore_ascii_case("fwupd") || i.canonical_id.starts_with("fwupd:")
            });
            let has_bootc = plan
                .lane2_offline_reboot
                .iter()
                .any(|i| i.source_kind == SourceKind::Bootc);
            let has_ostree = plan
                .lane2_offline_reboot
                .iter()
                .any(|i| i.source_kind == SourceKind::RpmOstree);

            if has_rpms {
                let _ = log_tx.send(format!(
                    "Checking Lane 2 offline RPM plan (install_weak_deps={include_recommends})…"
                ));
                let mut req = TxRequest::upgrade_all(true);
                req.operation = TxOperation::OfflineUpgrade;
                req.install_weak_deps = Some(include_recommends);
                let dnf = Dnf5Backend::new();
                let plan_res = tokio::select! {
                    r = dnf.plan_goal(&req) => r,
                    _ = wait_for_cancel(&mut cancel_rx) => return TxExecOutcome::Canceled,
                };
                match plan_res {
                    Ok(resolved) => {
                        let _ = log_tx.send(format!(
                            "Verified {} offline RPM delta(s) · download {}",
                            resolved.deltas.len(),
                            format_bytes(resolved.total_download_bytes)
                        ));
                    }
                    Err(fail) => {
                        for p in &fail.problems {
                            let _ = log_tx.send(format!("  - {p}"));
                        }
                        return TxExecOutcome::Failed(fail.summary);
                    }
                }
                let weak_opt = format!(
                    "--setopt=install_weak_deps={}",
                    if include_recommends { "True" } else { "False" }
                );
                match sudo
                    .run_streaming(
                        "dnf5",
                        &["offline-upgrade", "download", "-y", &weak_opt],
                        &log_tx,
                        &mut cancel_rx,
                    )
                    .await
                {
                    SudoCmdOutcome::Ok => {}
                    SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    SudoCmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            }

            if has_bootc {
                match sudo
                    .run_streaming("bootc", &["upgrade"], &log_tx, &mut cancel_rx)
                    .await
                {
                    SudoCmdOutcome::Ok => {}
                    SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    SudoCmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            } else if has_ostree {
                match sudo
                    .run_streaming("rpm-ostree", &["upgrade"], &log_tx, &mut cancel_rx)
                    .await
                {
                    SudoCmdOutcome::Ok => {}
                    SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    SudoCmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            }

            if has_fwupd {
                match sudo
                    .run_streaming("fwupdmgr", &["update", "-y"], &log_tx, &mut cancel_rx)
                    .await
                {
                    SudoCmdOutcome::Ok => {}
                    SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    SudoCmdOutcome::Err(e) => return TxExecOutcome::Failed(e),
                }
            }

            TxExecOutcome::Succeeded(
                "Staged Lane 2 system update cleanly — applies on next restart".to_string(),
            )
        }
        TxActionKind::RpmUpgradeLive { items } => {
            let _ = log_tx.send(format!(
                "Applying {} RPM update(s) live via sudo dnf5 upgrade (install_weak_deps={include_recommends})…",
                items.len()
            ));
            let weak_opt = format!(
                "--setopt=install_weak_deps={}",
                if include_recommends { "True" } else { "False" }
            );
            match sudo
                .run_streaming(
                    "dnf5",
                    &["upgrade", "-y", &weak_opt],
                    &log_tx,
                    &mut cancel_rx,
                )
                .await
            {
                SudoCmdOutcome::Ok => {
                    TxExecOutcome::Succeeded("Applied RPM system updates live".to_string())
                }
                SudoCmdOutcome::Canceled => TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => TxExecOutcome::Failed(e),
            }
        }
        TxActionKind::BlueprintApply {
            blueprint_name,
            drift,
            ..
        } => execute_blueprint_apply(&blueprint_name, &drift, &sudo, &log_tx, &mut cancel_rx).await,
    }
}

async fn execute_blueprint_apply(
    blueprint_name: &str,
    drift: &BlueprintDrift,
    sudo: &SudoPromptHandle,
    log_tx: &mpsc::UnboundedSender<String>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> TxExecOutcome {
    let _ = log_tx.send(format!(
        "Converging workstation blueprint `{blueprint_name}`…"
    ));

    let fp = FlatpakBackend::new();
    let known_fp_remotes: BTreeSet<String> = fp
        .list_remotes_sync()
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.id.to_ascii_lowercase())
        .collect();

    let mut converged = 0usize;
    let mut manual_notes = 0usize;
    let mut failures: Vec<String> = Vec::new();

    // 1. Missing applications (Flatpak vs Homebrew vs RPM)
    let mut rpm_batch: Vec<String> = Vec::new();
    for app in &drift.missing_apps {
        if is_canceled(cancel_rx) {
            return TxExecOutcome::Canceled;
        }
        let src_lower = app.source.to_ascii_lowercase();
        let is_flatpak = known_fp_remotes.contains(&src_lower)
            || src_lower == "flathub"
            || src_lower == "fedora-oci"
            || src_lower == "flatpak"
            || (src_lower == "fedora" && app.id.split('.').count() >= 3);
        let is_homebrew = src_lower == "homebrew" || src_lower == "brew";

        if is_flatpak {
            let bp_scope = if app.scope.as_deref() == Some("user") {
                InstallScope::User
            } else {
                InstallScope::System
            };
            let scope_flag = scope_cli_flag(bp_scope);
            let _ = log_tx.send(format!(
                "[app/flatpak] Installing {} from {} ({scope_flag})…",
                app.id, app.source
            ));
            match sudo
                .run_flatpak_streaming(
                    bp_scope,
                    &[
                        "install",
                        scope_flag,
                        "-y",
                        "--noninteractive",
                        &app.source,
                        &app.id,
                    ],
                    log_tx,
                    cancel_rx,
                )
                .await
            {
                SudoCmdOutcome::Ok => {
                    converged += 1;
                    let _ = log_tx.send(format!("  [OK] Installed Flatpak {}", app.id));
                    if !app.permissions.filesystems.is_empty()
                        || !app.permissions.sockets.is_empty()
                        || !app.permissions.env.is_empty()
                    {
                        let diff = PermissionOverrideDiff {
                            filesystems_add: app.permissions.filesystems.clone(),
                            sockets_add: app.permissions.sockets.clone(),
                            env_set: app.permissions.env.clone(),
                            ..Default::default()
                        };
                        match fp.set_user_override(&app.id, &diff) {
                            Ok(_) => {
                                let _ = log_tx.send(format!(
                                    "  [OK] Applied declared Flatpak overrides for {}",
                                    app.id
                                ));
                            }
                            Err(e) => {
                                let msg = format!("Override for {} failed: {e}", app.id);
                                let _ = log_tx.send(format!("  [ERR] {msg}"));
                                failures.push(msg);
                            }
                        }
                    }
                }
                SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
                SudoCmdOutcome::Err(e) => {
                    let msg = format!("Flatpak install {} failed: {e}", app.id);
                    let _ = log_tx.send(format!("  [ERR] {msg}"));
                    failures.push(msg);
                }
            }
        } else if is_homebrew {
            let _ = log_tx.send(format!("[app/homebrew] Installing {}…", app.id));
            match install_dev_tool_cancellable("homebrew", &app.id, log_tx, cancel_rx).await {
                CmdOutcome::Ok => {
                    converged += 1;
                    let _ = log_tx.send(format!("  [OK] Installed Homebrew {}", app.id));
                }
                CmdOutcome::Canceled => return TxExecOutcome::Canceled,
                CmdOutcome::Err(e) => {
                    let msg = format!("Homebrew install {} failed: {e}", app.id);
                    let _ = log_tx.send(format!("  [ERR] {msg}"));
                    failures.push(msg);
                }
            }
        } else {
            let pkg = app
                .id
                .strip_prefix("rpm:")
                .or_else(|| app.id.strip_prefix("cli:"))
                .unwrap_or(&app.id)
                .to_string();
            rpm_batch.push(pkg);
        }
    }

    if !rpm_batch.is_empty() {
        if is_canceled(cancel_rx) {
            return TxExecOutcome::Canceled;
        }
        let _ = log_tx.send(format!(
            "[app/rpm] Installing {} RPM package(s): {}",
            rpm_batch.len(),
            rpm_batch.join(", ")
        ));
        let mut args: Vec<&str> = vec!["install", "-y", "--"];
        for p in &rpm_batch {
            args.push(p.as_str());
        }
        match sudo.run_streaming("dnf5", &args, log_tx, cancel_rx).await {
            SudoCmdOutcome::Ok => {
                converged += rpm_batch.len();
                let _ = log_tx.send(format!(
                    "  [OK] Installed {} RPM package(s)",
                    rpm_batch.len()
                ));
            }
            SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
            SudoCmdOutcome::Err(e) => {
                let msg = format!("RPM install failed: {e}");
                let _ = log_tx.send(format!("  [ERR] {msg}"));
                failures.push(msg);
            }
        }
    }

    // 2. Source mismatches (Flatpak remote migration when both remotes are Flatpak; honest notice otherwise)
    if !drift.source_mismatches.is_empty() {
        let installed_fp = fp.list_installed_refs(false).unwrap_or_default();
        for sm in &drift.source_mismatches {
            if is_canceled(cancel_rx) {
                return TxExecOutcome::Canceled;
            }
            let live_is_fp = known_fp_remotes.contains(&sm.live_source.to_ascii_lowercase());
            let desired_is_fp = known_fp_remotes.contains(&sm.desired_source.to_ascii_lowercase());
            let scope = installed_fp
                .iter()
                .find(|r| r.app_id == sm.app_id)
                .map(|r| r.scope);

            if live_is_fp
                && desired_is_fp
                && let Some(scope) = scope
            {
                let _ = log_tx.send(format!(
                    "[migrate] Planning 6-phase Flatpak migration for {} ({} -> {})…",
                    sm.app_id, sm.live_source, sm.desired_source
                ));
                match fp.plan_migration(
                    &sm.app_id,
                    &sm.live_source,
                    &sm.app_id,
                    &sm.desired_source,
                    None,
                    None,
                    scope,
                ) {
                    Ok(plan) if plan.downgrade_risk.is_some() => {
                        manual_notes += 1;
                        let _ = log_tx.send(format!(
                            "  [MANUAL] Skipped {} migration: downgrade risk detected — confirm explicitly in App Detail.",
                            sm.app_id
                        ));
                    }
                    Ok(plan) => {
                        let mig_opts = MigrationExecOptions {
                            acknowledge_downgrade_risk: false,
                            allow_while_running: false,
                            dry_run: false,
                        };
                        let mig_res = tokio::select! {
                            r = fp.execute_migration(&plan, &mig_opts) => r,
                            _ = wait_for_cancel(cancel_rx) => return TxExecOutcome::Canceled,
                        };
                        match mig_res {
                            Ok(out) if out.succeeded => {
                                converged += 1;
                                let _ = log_tx.send(format!("  [OK] {}", out.summary));
                            }
                            Ok(out) => {
                                let msg =
                                    format!("Migration {} failed: {}", sm.app_id, out.summary);
                                let _ = log_tx.send(format!("  [ERR] {msg}"));
                                failures.push(msg);
                            }
                            Err(e) => {
                                let msg = format!("Migration {} error: {e}", sm.app_id);
                                let _ = log_tx.send(format!("  [ERR] {msg}"));
                                failures.push(msg);
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("Could not plan migration for {}: {e}", sm.app_id);
                        let _ = log_tx.send(format!("  [ERR] {msg}"));
                        failures.push(msg);
                    }
                }
            } else {
                manual_notes += 1;
                let _ = log_tx.send(format!(
                    "[source-mismatch] [MANUAL] {} is installed from '{}' (blueprint wants '{}') — cross-backend migration requires manual confirmation in App Detail.",
                    sm.app_id, sm.live_source, sm.desired_source
                ));
            }
        }
    }

    // 3. Flatpak Permission Drift (`FlatpakBackend::set_user_override`)
    for pd in &drift.permission_drift {
        if is_canceled(cancel_rx) {
            return TxExecOutcome::Canceled;
        }
        let mut env_set = BTreeMap::new();
        let mut env_unset = Vec::new();
        for (k, (desired, _actual)) in &pd.env_diffs {
            match desired {
                Some(v) => {
                    env_set.insert(k.clone(), v.clone());
                }
                None => env_unset.push(k.clone()),
            }
        }
        let diff = PermissionOverrideDiff {
            filesystems_add: pd.missing_filesystems.clone(),
            filesystems_remove: pd.extra_filesystems.clone(),
            sockets_add: pd.missing_sockets.clone(),
            sockets_remove: pd.extra_sockets.clone(),
            env_set,
            env_unset,
            ..Default::default()
        };
        let _ = log_tx.send(format!(
            "[permissions] Converging Flatpak overrides for {}…",
            pd.app_id
        ));
        match fp.set_user_override(&pd.app_id, &diff) {
            Ok(path) => {
                converged += 1;
                let _ = log_tx.send(format!("  [OK] Updated overrides at {}", path.display()));
            }
            Err(e) => {
                let msg = format!("Permission override for {} failed: {e}", pd.app_id);
                let _ = log_tx.send(format!("  [ERR] {msg}"));
                failures.push(msg);
            }
        }
    }

    // 4. Missing CLI Tools honoring `atomic_backend` (`homebrew`, `mise`, `distrobox`, `rpm`/`dnf5`)
    let mut cli_rpm_batch: Vec<String> = Vec::new();
    for cli in &drift.missing_cli_tools {
        if is_canceled(cancel_rx) {
            return TxExecOutcome::Canceled;
        }
        let backend = cli
            .atomic_backend
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_else(|| {
                if DevToolsBackend::brew_path().is_some() {
                    "homebrew".to_string()
                } else {
                    "dnf5".to_string()
                }
            });

        match backend.as_str() {
            "homebrew" | "brew" => {
                let _ = log_tx.send(format!("[cli/homebrew] Installing {}…", cli.name));
                match install_dev_tool_cancellable("homebrew", &cli.name, log_tx, cancel_rx).await {
                    CmdOutcome::Ok => {
                        converged += 1;
                        let _ = log_tx.send(format!("  [OK] Installed {} via Homebrew", cli.name));
                    }
                    CmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    CmdOutcome::Err(e) => {
                        let msg = format!("Homebrew CLI `{}` failed: {e}", cli.name);
                        let _ = log_tx.send(format!("  [ERR] {msg}"));
                        failures.push(msg);
                    }
                }
            }
            "mise" => {
                let _ = log_tx.send(format!("[cli/mise] Installing {}…", cli.name));
                match install_dev_tool_cancellable("mise", &cli.name, log_tx, cancel_rx).await {
                    CmdOutcome::Ok => {
                        converged += 1;
                        let _ = log_tx.send(format!("  [OK] Installed {} via mise", cli.name));
                    }
                    CmdOutcome::Canceled => return TxExecOutcome::Canceled,
                    CmdOutcome::Err(e) => {
                        let msg = format!("mise CLI `{}` failed: {e}", cli.name);
                        let _ = log_tx.send(format!("  [ERR] {msg}"));
                        failures.push(msg);
                    }
                }
            }
            "distrobox" => {
                let containers = DevToolsBackend::new()
                    .list_distrobox_containers()
                    .await
                    .unwrap_or_default();
                manual_notes += 1;
                if let Some(first) = containers.first() {
                    let _ = log_tx.send(format!(
                        "[cli/distrobox] [MANUAL] `{}` targets Distrobox container '{}' — run: distrobox enter {} -- sudo dnf install -y {}",
                        cli.name,
                        first.name,
                        shell_quote(&first.name),
                        shell_quote(&cli.name)
                    ));
                } else {
                    let _ = log_tx.send(format!(
                        "[cli/distrobox] [MANUAL] `{}` targets Distrobox, but no Distrobox container exists yet — create one with `distrobox create` first.",
                        cli.name
                    ));
                }
            }
            "rpm" | "dnf" | "dnf5" => {
                cli_rpm_batch.push(cli.name.clone());
            }
            other => {
                manual_notes += 1;
                let _ = log_tx.send(format!(
                    "[cli/{other}] [MANUAL] Unsupported atomic_backend '{other}' for `{}` — install manually.",
                    cli.name
                ));
            }
        }
    }

    if !cli_rpm_batch.is_empty() {
        if is_canceled(cancel_rx) {
            return TxExecOutcome::Canceled;
        }
        let _ = log_tx.send(format!(
            "[cli/dnf5] Installing {} RPM CLI tool(s): {}",
            cli_rpm_batch.len(),
            cli_rpm_batch.join(", ")
        ));
        let mut args: Vec<&str> = vec!["install", "-y", "--"];
        for c in &cli_rpm_batch {
            args.push(c.as_str());
        }
        match sudo.run_streaming("dnf5", &args, log_tx, cancel_rx).await {
            SudoCmdOutcome::Ok => {
                converged += cli_rpm_batch.len();
                let _ = log_tx.send(format!(
                    "  [OK] Installed {} RPM CLI tool(s)",
                    cli_rpm_batch.len()
                ));
            }
            SudoCmdOutcome::Canceled => return TxExecOutcome::Canceled,
            SudoCmdOutcome::Err(e) => {
                let msg = format!("CLI RPM install failed: {e}");
                let _ = log_tx.send(format!("  [ERR] {msg}"));
                failures.push(msg);
            }
        }
    }

    // 5. Honest reporting for missing AppImages and Repo drift
    for img in &drift.missing_appimages {
        manual_notes += 1;
        let _ = log_tx.send(format!(
            "[appimage] [MANUAL] '{}' ({}) requires local Sideload Inspector verification (SHA-256 check) before integration.",
            img.name, img.source
        ));
    }
    for rd in &drift.repo_drift {
        manual_notes += 1;
        let state_str = if rd.desired_enabled {
            "enabled"
        } else {
            "disabled"
        };
        let _ = log_tx.send(format!(
            "[repo] [MANUAL] Repository '{}' is {:?} (blueprint wants {state_str}). Configure repository state explicitly before re-auditing.",
            rd.repo_id, rd.live_enabled
        ));
    }

    if !failures.is_empty() {
        return TxExecOutcome::Failed(format!(
            "Blueprint `{blueprint_name}` finished with {} error(s), {converged} converged, {manual_notes} manual: {}",
            failures.len(),
            failures.join("; ")
        ));
    }

    if manual_notes > 0 {
        TxExecOutcome::Succeeded(format!(
            "Blueprint `{blueprint_name}`: {converged} converged, {manual_notes} manual step(s) logged"
        ))
    } else {
        TxExecOutcome::Succeeded(format!(
            "Applied blueprint `{blueprint_name}` ({converged} item(s) converged)"
        ))
    }
}

async fn install_dev_tool_cancellable(
    provider: &str,
    name: &str,
    log_tx: &mpsc::UnboundedSender<String>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> CmdOutcome {
    match provider {
        "homebrew" => {
            let Some(brew) = DevToolsBackend::brew_path() else {
                return CmdOutcome::Err("Homebrew is not installed on this host".to_string());
            };
            run_streaming_command(
                &brew.to_string_lossy(),
                &["install", "--", name],
                log_tx,
                cancel_rx,
            )
            .await
        }
        "mise" => {
            let Some(mise) = DevToolsBackend::mise_path() else {
                return CmdOutcome::Err("mise is not installed on this host".to_string());
            };
            run_streaming_command(
                &mise.to_string_lossy(),
                &["use", "-g", "--", name],
                log_tx,
                cancel_rx,
            )
            .await
        }
        other => {
            let dev = DevToolsBackend::new();
            tokio::select! {
                res = dev.install_tool(other, name) => match res {
                    Ok(out) => {
                        for line in out.lines() {
                            if !line.trim().is_empty() {
                                let _ = log_tx.send(line.to_string());
                            }
                        }
                        CmdOutcome::Ok
                    }
                    Err(e) => CmdOutcome::Err(e.to_string()),
                },
                _ = wait_for_cancel(cancel_rx) => CmdOutcome::Canceled,
            }
        }
    }
}

enum CmdOutcome {
    Ok,
    Canceled,
    Err(String),
}

/// Spawn a subprocess with `.kill_on_drop(true)`, streaming stdout + stderr live into `log_tx`
/// while racing completion against `cancel_rx`.
async fn run_streaming_command(
    program: &str,
    args: &[&str],
    log_tx: &mpsc::UnboundedSender<String>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> CmdOutcome {
    if is_canceled(cancel_rx) {
        return CmdOutcome::Canceled;
    }

    let quoted_args: Vec<String> = args.iter().map(|a| shell_quote(a)).collect();
    let _ = log_tx.send(format!(
        "-> {} {}",
        shell_quote(program),
        quoted_args.join(" ")
    ));

    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if program.ends_with("brew") {
        cmd.env("HOMEBREW_NO_AUTO_UPDATE", "1");
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return CmdOutcome::Err(format!("failed to spawn `{program}`: {e}")),
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let tx_out = log_tx.clone();
    let out_task = tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    let _ = tx_out.send(line);
                }
            }
        }
    });

    let tx_err = log_tx.clone();
    let err_task = tokio::spawn(async move {
        let mut collected = Vec::new();
        if let Some(err) = stderr {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    collected.push(line.clone());
                    let _ = tx_err.send(line);
                }
            }
        }
        collected
    });

    let wait_res = tokio::select! {
        status = child.wait() => Some(status),
        _ = wait_for_cancel(cancel_rx) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            out_task.abort();
            err_task.abort();
            return CmdOutcome::Canceled;
        }
    };

    let status = match wait_res {
        Some(Ok(s)) => s,
        Some(Err(e)) => return CmdOutcome::Err(format!("failed waiting on `{program}`: {e}")),
        None => return CmdOutcome::Canceled,
    };

    let _ = out_task.await;
    let last_err_line = err_task
        .await
        .ok()
        .and_then(|lines| lines.last().cloned())
        .unwrap_or_default();

    if status.success() {
        CmdOutcome::Ok
    } else if last_err_line.is_empty() {
        CmdOutcome::Err(format!("`{program}` exited with {:?}", status.code()))
    } else {
        CmdOutcome::Err(last_err_line)
    }
}

// ============================================================================
// Pure Log Redaction Helpers (zero regex dependency)
// ============================================================================

fn redact_home_paths(line: &str) -> String {
    let mut result = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find("/home/") {
        result.push_str(&rest[..idx]);
        result.push_str("/home/<REDACTED>");
        let after = &rest[idx + 6..];
        let end = after
            .find(['/', ' ', '\t', ':', '"', '\'', ')', ',', ';'])
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    result.push_str(rest);
    result
}

fn redact_run_user_paths(line: &str) -> String {
    let mut result = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find("/run/user/") {
        result.push_str(&rest[..idx]);
        result.push_str("/run/user/<REDACTED>");
        let after = &rest[idx + 10..];
        let end = after
            .find(['/', ' ', '\t', ':', '"', '\'', ')', ',', ';'])
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    result.push_str(rest);
    result
}

fn redact_secret_keyvals(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    for header_marker in ["authorization:", "bearer "] {
        if let Some(pos) = lower.find(header_marker) {
            let prefix = &line[..pos + header_marker.len()];
            return format!("{prefix}<REDACTED>");
        }
    }

    let mut s = line.to_string();
    for key in [
        "access_token=",
        "refresh_token=",
        "id_token=",
        "api_key=",
        "apikey=",
        "token=",
        "password=",
        "passwd=",
        "secret=",
        "signature=",
        "sig=",
        "auth=",
    ] {
        s = redact_query_or_kv_param(&s, key);
    }
    s
}

fn redact_query_or_kv_param(line: &str, key_lower: &str) -> String {
    let mut result = String::with_capacity(line.len());
    let mut cursor = 0usize;
    let lower = line.to_ascii_lowercase();
    while let Some(rel) = lower[cursor..].find(key_lower) {
        let start = cursor + rel;
        let preceded_ok = start == 0
            || matches!(
                line.as_bytes()[start - 1],
                b' ' | b'\t' | b'?' | b'&' | b';' | b',' | b'"' | b'\'' | b'('
            );
        let val_start = start + key_lower.len();
        if !preceded_ok {
            result.push_str(&line[cursor..val_start]);
            cursor = val_start;
            continue;
        }
        result.push_str(&line[cursor..val_start]);
        result.push_str("<REDACTED>");
        let after = &line[val_start..];
        let end_rel = after
            .find(['&', ' ', '\t', '"', '\'', ')', ',', ';', '#'])
            .unwrap_or(after.len());
        cursor = val_start + end_rel;
    }
    result.push_str(&line[cursor..]);
    result
}

fn redact_tokens_and_network(line: &str) -> String {
    let tokens: Vec<String> = line
        .split(' ')
        .map(|tok| {
            let trimmed =
                tok.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '"' | '\''));
            if looks_like_email(trimmed) {
                tok.replace(trimmed, "<REDACTED_EMAIL>")
            } else if looks_like_non_loopback_ipv4(trimmed) {
                tok.replace(trimmed, "<REDACTED_IP>")
            } else if looks_like_mac(trimmed) {
                tok.replace(trimmed, "<REDACTED_MAC>")
            } else {
                tok.to_string()
            }
        })
        .collect();
    tokens.join(" ")
}

fn looks_like_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !local.contains('/')
        && !domain.contains('/')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

fn looks_like_non_loopback_ipv4(s: &str) -> bool {
    let host = s.split(':').next().unwrap_or(s);
    if host == "127.0.0.1" || host == "0.0.0.0" {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts
        .iter()
        .all(|p| !p.is_empty() && p.parse::<u8>().is_ok())
}

fn looks_like_mac(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_paths_secrets_emails_ips_and_macs() {
        let sample = concat!(
            "Opening /home/alice/.var/app/org.mozilla.firefox\n",
            "Authorization: Bearer super-secret-token-123\n",
            "Uploaded by alice@example.com from 192.168.1.42 (aa:bb:cc:dd:ee:ff) via 127.0.0.1\n",
            "api_key=sk-live-99999"
        );
        let clean = redact_log_text(sample);
        assert!(clean.contains("/home/<REDACTED>/.var/app/org.mozilla.firefox"));
        assert!(!clean.contains("alice"));
        assert!(!clean.contains("super-secret-token-123"));
        assert!(clean.contains("<REDACTED_EMAIL>"));
        assert!(clean.contains("<REDACTED_IP>"));
        assert!(clean.contains("<REDACTED_MAC>"));
        assert!(clean.contains("127.0.0.1"));
        assert!(!clean.contains("sk-live-99999"));
    }

    #[test]
    fn redacts_run_user_uid_and_url_query_tokens() {
        let sample = concat!(
            "Socket: /run/user/1000/bus and /run/user/1001/wayland-0\n",
            "GET https://mirror.example.org/file.rpm?token=secretXYZ&arch=x86_64&api_key=abc123\n"
        );
        let clean = redact_log_text(sample);
        assert!(clean.contains("/run/user/<REDACTED>/bus"));
        assert!(clean.contains("/run/user/<REDACTED>/wayland-0"));
        assert!(!clean.contains("1000"));
        assert!(!clean.contains("1001"));
        assert!(clean.contains("?token=<REDACTED>&arch=x86_64&api_key=<REDACTED>"));
        assert!(!clean.contains("secretXYZ"));
        assert!(!clean.contains("abc123"));
    }

    #[test]
    fn equivalent_cli_command_reflects_recommends_toggle() {
        let spec = TxPreviewSpec {
            title: "Install ripgrep".to_string(),
            subtitle: String::new(),
            action: TxActionKind::RpmInstall {
                targets: vec!["ripgrep".to_string()],
                allow_replace: true,
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: true,
            initial_include_recommends: true,
            primary_button_label: "Install".to_string(),
            destructive: false,
        };
        assert_eq!(
            spec.equivalent_cli_command(true),
            "boreal install ripgrep --source rpm --allow-replace"
        );
        assert_eq!(
            spec.equivalent_cli_command(false),
            "boreal install ripgrep --source rpm --allow-replace --no-recommends"
        );

        let remove_spec = TxPreviewSpec {
            title: "Remove Firefox".into(),
            subtitle: String::new(),
            action: TxActionKind::FlatpakRemove {
                display_name: "Firefox".into(),
                app_id: "org.mozilla.firefox".into(),
                scope: InstallScope::System,
                clear_cache: true,
                delete_data: true,
                snapshot_first: true,
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: false,
            initial_include_recommends: true,
            primary_button_label: "Remove".into(),
            destructive: true,
        };
        assert_eq!(
            remove_spec.equivalent_cli_command(true),
            "boreal remove org.mozilla.firefox --scope system --zap --snapshot-first"
        );

        let bp_spec = TxPreviewSpec {
            title: "Apply Blueprint".into(),
            subtitle: String::new(),
            action: TxActionKind::BlueprintApply {
                blueprint_name: "Dev".into(),
                file_hint: Some("/tmp/dev.yaml".into()),
                drift: BlueprintDrift::default(),
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: true,
            initial_include_recommends: true,
            primary_button_label: "Apply".into(),
            destructive: false,
        };
        assert_eq!(
            bp_spec.equivalent_cli_command(true),
            "boreal blueprint apply /tmp/dev.yaml"
        );
        // Recommends toggle must stay hidden for BlueprintApply even if flag is true
        assert!(!bp_spec.shows_recommends_toggle());
    }

    #[test]
    fn shell_quotes_spaces_and_special_chars_in_cli_commands() {
        let bp_spec = TxPreviewSpec {
            title: "Apply Blueprint".into(),
            subtitle: String::new(),
            action: TxActionKind::BlueprintApply {
                blueprint_name: "Dev".into(),
                file_hint: Some("/tmp/my workstation's.yaml".into()),
                drift: BlueprintDrift::default(),
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: false,
            initial_include_recommends: true,
            primary_button_label: "Apply".into(),
            destructive: false,
        };
        assert_eq!(
            bp_spec.equivalent_cli_command(true),
            "boreal blueprint apply '/tmp/my workstation'\\''s.yaml'"
        );
    }

    #[test]
    fn signed_bytes_and_section_counts_are_accurate() {
        assert_eq!(format_signed_bytes(0), "0 B");
        assert_eq!(format_signed_bytes(2048), "+2 KiB");
        assert_eq!(format_signed_bytes(-4096), "-4 KiB");

        let spec = TxPreviewSpec {
            title: "Test".into(),
            subtitle: String::new(),
            action: TxActionKind::Lane1Updates { items: Vec::new() },
            items: vec![
                TxDiffItem {
                    section: TxDiffSection::Installing,
                    name: "a".into(),
                    detail: String::new(),
                    download_bytes: 0,
                    disk_delta_bytes: 100,
                },
                TxDiffItem {
                    section: TxDiffSection::Replacing,
                    name: "b".into(),
                    detail: String::new(),
                    download_bytes: 0,
                    disk_delta_bytes: 0,
                },
                TxDiffItem {
                    section: TxDiffSection::Removing,
                    name: "c".into(),
                    detail: String::new(),
                    download_bytes: 0,
                    disk_delta_bytes: -50,
                },
            ],
            total_download_bytes: 0,
            net_disk_delta_bytes: 50,
            supports_recommends_toggle: false,
            initial_include_recommends: true,
            primary_button_label: "Run".into(),
            destructive: false,
        };
        assert_eq!(spec.section_counts(), (1, 1, 1));
    }

    #[test]
    fn lane1_cli_command_targets_specific_filtered_flatpaks() {
        let spec = TxPreviewSpec {
            title: "Instant Updates".into(),
            subtitle: String::new(),
            action: TxActionKind::Lane1Updates {
                items: vec![
                    UpdateItem {
                        canonical_id: "org.mozilla.firefox".into(),
                        pkg_name: "org.mozilla.firefox".into(),
                        arch: "x86_64".into(),
                        source_kind: SourceKind::Flatpak,
                        origin: "flathub".into(),
                        scope: InstallScope::System,
                        installed_evr: Some("130".into()),
                        available_evr: "131".into(),
                        download_bytes: 0,
                        install_bytes: 0,
                        is_security: false,
                        advisory_ids: Vec::new(),
                        requires_reboot_hint: false,
                        provides_shared_libs: false,
                        summary: String::new(),
                        categories: Vec::new(),
                    },
                    UpdateItem {
                        canonical_id: "org.gimp.GIMP".into(),
                        pkg_name: "org.gimp.GIMP".into(),
                        arch: "x86_64".into(),
                        source_kind: SourceKind::Flatpak,
                        origin: "flathub".into(),
                        scope: InstallScope::User,
                        installed_evr: Some("2.10".into()),
                        available_evr: "3.0".into(),
                        download_bytes: 0,
                        install_bytes: 0,
                        is_security: false,
                        advisory_ids: Vec::new(),
                        requires_reboot_hint: false,
                        provides_shared_libs: false,
                        summary: String::new(),
                        categories: Vec::new(),
                    },
                ],
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: true,
            initial_include_recommends: true,
            primary_button_label: "Update".into(),
            destructive: false,
        };
        assert!(!spec.shows_recommends_toggle());
        let cmd = spec.equivalent_cli_command(true);
        assert!(cmd.contains("flatpak update --system -y --noninteractive org.mozilla.firefox"));
        assert!(cmd.contains("flatpak update --user -y --noninteractive org.gimp.GIMP"));
    }

    #[test]
    fn downgrade_risk_opt_in_triggers_for_undo_and_downgrade_diffs() {
        let undo = TxPreviewSpec {
            title: "Undo #42".into(),
            subtitle: String::new(),
            action: TxActionKind::RpmUndo {
                history_id: 42,
                allow_erasing: false,
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: false,
            initial_include_recommends: true,
            primary_button_label: "Undo #42".into(),
            destructive: true,
        };
        assert!(undo.downgrade_risk_notice().is_some());

        let normal = TxPreviewSpec {
            title: "Install ripgrep".into(),
            subtitle: String::new(),
            action: TxActionKind::RpmInstall {
                targets: vec!["ripgrep".into()],
                allow_replace: false,
            },
            items: Vec::new(),
            total_download_bytes: 0,
            net_disk_delta_bytes: 0,
            supports_recommends_toggle: true,
            initial_include_recommends: true,
            primary_button_label: "Install".into(),
            destructive: false,
        };
        assert!(normal.downgrade_risk_notice().is_none());
        assert!(normal.shows_recommends_toggle());
    }
}
