// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Power & Developer Views (Jrixalo Design System v2.0.1):
//! 1. **CLI & Dev Tools** — independent 16ms debounced + generation-guarded search over
//!    `/usr/bin/*` binaries & 164 curated CLI tools with `"Show all"` expansion, copyable
//!    command examples, and Atomic Homebrew/Distrobox guidance (`DevToolsBackend`).
//! 2. **History & Recovery** — async loading spinner, `Dnf5Backend::list_history_entries` with
//!    `"+N more"` expansion and `plain_alert_dialog` Undo preview, `StateDb::list_transactions`,
//!    and off-main-thread Flatpak `set_mask(..., false)` + `StateDb` unmasking.
//! 3. **Workstation Blueprints** — off-main-thread live export & drift audit capturing Flatpak
//!    permission overrides, managed AppImages, Homebrew/mise tools, and non-Flatpak apps;
//!    consumes `ctx.pending_blueprint_path` on mount and clears `loaded_bp_path` on export/edit.
//! 4. **Sideload Inspector** — `present_jx_dialog` modal (`.jx`, in-dialog `ToastOverlay`,
//!    `<= 520px` height, sticky bottom bar) with strict extension validation and actionable
//!    Install / Add Remote / Integrate buttons for `.rpm`, `.flatpakref`, `.flatpak`,
//!    `.flatpakrepo`, and `.AppImage`.

use crate::daemon_client::DaemonClient;
use crate::perf::{SideloadKind, detect_sideload_kind};
use crate::state::{AppContext, SearchDebounceState, format_bytes, format_timestamp_short};
use crate::views::detail::open_app_detail;
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::widgets::{
    build_pill, contextual_notice_alert, expander_row_icon, jx_alert, jx_empty_state,
    jx_section_overline, plain_action_row, plain_alert_dialog, plain_expander_row,
    plain_pref_group, plain_switch_row, plain_toast, present_jx_dialog, row_icon, switch_row_icon,
};
use boreal_backends::{
    AppImageBackend, AppImageInfo, AppImageIntegrateOptions, DevEnvironment, DevToolBackend,
    DevToolsBackend, Dnf5Backend, FlatpakBackend, HistoryEntry, HostProbe, LocalAppImageBackend,
    TransactionBackend, UndoFeasibility,
};
use boreal_core::notices::ContextualNoticeKind;
use boreal_core::{
    AppKind, AutoMaskRecord, Blueprint, BlueprintApp, BlueprintAppImage, BlueprintCliTool,
    BlueprintDrift, BlueprintOrigin, BlueprintPermissions, BlueprintProfile, BorealPaths,
    CatalogDb, CliOverlayEntry, HostMode, InstallScope, LiveAppState, LiveSystemState,
    SearchFilters, StateDb, TxRecord, audit_drift, from_yaml, to_yaml, validate_blueprint,
};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const INITIAL_CLI_CAP: usize = 40;
const INITIAL_HISTORY_CHANGES_CAP: usize = 15;

// ============================================================================
// 1. CLI & Dev Tools View
// ============================================================================

pub fn build_cli_dev_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(14)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(16)
        .build();
    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    title_col.append(&jx_section_overline("DEVELOPER TOOLCHAIN"));
    title_col.append(
        &gtk4::Label::builder()
            .label("CLI & Developer Tools")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label(format!(
                "Search /usr/bin/* binaries and {} curated CLI tools with copyable command examples.",
                ctx.cli_overlay().len()
            ))
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["jx-editorial"])
            .build(),
    );
    hdr.append(&title_col);

    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Search CLI tools or binaries (rg, fd, bat, jq)…")
        .tooltip_text("Filter curated CLI tools and search /usr/bin/* catalog binaries")
        .width_chars(28)
        .valign(gtk4::Align::Center)
        .build();
    hdr.append(&search);
    outer.append(&hdr);

    // Show Atomic guidance only when actually running an Atomic / immutable host
    let is_atomic = ctx
        .host_profile
        .borrow()
        .as_ref()
        .is_some_and(|h| h.mode.is_atomic());
    if is_atomic {
        outer.append(&jx_alert(
            "info",
            "boreal-terminal-symbolic",
            "Fedora Atomic Host Detected",
            Some("Install CLI tools via Homebrew or Distrobox for instant updates without OS image layering."),
        ));
    }

    // Detected Developer Environments (Homebrew, Distrobox, Toolbx, mise, sysext)
    let env_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    outer.append(&env_box);

    {
        let env_weak = env_box.downgrade();
        ctx.spawn_bg(
            async move {
                DevToolsBackend::new()
                    .list_environments()
                    .await
                    .unwrap_or_default()
            },
            move |envs: Vec<DevEnvironment>| {
                let Some(eb) = env_weak.upgrade() else {
                    return;
                };
                if !envs.is_empty() {
                    let g = plain_pref_group("Detected Local Dev Environments", None);
                    for e in envs {
                        let r = plain_action_row(
                            &format!("{} ({})", e.name, e.kind),
                            Some(&format!("{} · {}", e.status, e.image_or_path)),
                        );
                        row_icon(&r, "boreal-terminal-symbolic");
                        r.add_suffix(&build_pill(&e.kind, "pill-accent", None));
                        g.add(&r);
                    }
                    eb.append(&g);
                }
            },
        );
    }

    let results_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    outer.append(&results_box);

    // Independent 16ms debounced + generation-guarded search state (NEVER collides with HeaderBar search!)
    let cli_debounce = Arc::new(SearchDebounceState::new(16));
    let show_all_cli = Rc::new(Cell::new(false));
    let current_query: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

    let render_cli: Rc<dyn Fn(String, u64)> = {
        let ctx = Rc::clone(ctx);
        let results_box = results_box.clone();
        let cli_debounce_r = Arc::clone(&cli_debounce);
        let show_all_r = Rc::clone(&show_all_cli);
        let current_q_r = Rc::clone(&current_query);

        Rc::new(move |raw_q: String, gen_id: u64| {
            render_cli_curated_and_catalog(
                &ctx,
                &results_box,
                &cli_debounce_r,
                &show_all_r,
                &current_q_r,
                raw_q,
                gen_id,
            );
        })
    };

    let init_gen = cli_debounce.bump("");
    render_cli(String::new(), init_gen);

    // 16ms debounced search handler on independent `cli_debounce`
    {
        let pending_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let deb_s = Arc::clone(&cli_debounce);
        let q_store = Rc::clone(&current_query);
        let show_all_s = Rc::clone(&show_all_cli);
        let render_s = Rc::clone(&render_cli);

        search.connect_search_changed(move |entry| {
            let text = entry.text().to_string();
            *q_store.borrow_mut() = text.clone();
            show_all_s.set(false);
            let gen_id = deb_s.bump(&text);

            if let Some(prev) = pending_timer.borrow_mut().take() {
                prev.remove();
            }

            let timer_slot = Rc::clone(&pending_timer);
            let deb_fire = Arc::clone(&deb_s);
            let render_fire = Rc::clone(&render_s);
            let delay_ms = deb_s.debounce_ms();

            let src_id = glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
                *timer_slot.borrow_mut() = None;
                if deb_fire.is_current(gen_id) {
                    render_fire(text, gen_id);
                }
            });
            *pending_timer.borrow_mut() = Some(src_id);
        });
    }

    let clamp = adw::Clamp::builder()
        .maximum_size(1100)
        .child(&outer)
        .build();

    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build()
}

fn render_cli_curated_and_catalog(
    ctx: &Rc<AppContext>,
    results_box: &gtk4::Box,
    cli_debounce: &Arc<SearchDebounceState>,
    show_all: &Rc<Cell<bool>>,
    current_query: &Rc<RefCell<String>>,
    raw_q: String,
    gen_id: u64,
) {
    if !cli_debounce.is_current(gen_id) {
        return;
    }
    while let Some(ch) = results_box.first_child() {
        results_box.remove(&ch);
    }
    let q = raw_q.trim().to_ascii_lowercase();
    let overlay = ctx.cli_overlay();
    let all_matches: Vec<_> = overlay
        .iter()
        .filter(|e| {
            if q.is_empty() {
                true
            } else {
                e.name.to_ascii_lowercase().contains(&q)
                    || e.rpm.to_ascii_lowercase().contains(&q)
                    || e.summary.to_ascii_lowercase().contains(&q)
                    || e.binaries
                        .iter()
                        .any(|b| b.to_ascii_lowercase().contains(&q))
                    || e.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
            }
        })
        .collect();

    let total_matches = all_matches.len();
    let expanded = show_all.get();
    let visible_count = if expanded {
        total_matches
    } else {
        total_matches.min(INITIAL_CLI_CAP)
    };

    if total_matches == 0 && q.is_empty() {
        results_box.append(&jx_empty_state(
            "boreal-terminal-symbolic",
            "No Curated CLI Overlay Loaded",
            "Sync the Boreal catalog or type a binary name above to search installed and available RPM binaries.",
            None,
        ));
    } else if total_matches > 0 {
        let g = plain_pref_group(
            &format!("Curated CLI & TUI Tools ({visible_count} of {total_matches})"),
            None,
        );
        for entry in all_matches.iter().take(visible_count) {
            let first_bin = entry
                .binaries
                .first()
                .cloned()
                .unwrap_or_else(|| entry.rpm.clone());
            let mut sub = format!("{} · rpm: {}", entry.summary, entry.rpm);
            if let Some(ref brew) = entry.homebrew {
                sub.push_str(&format!(" · brew: {brew}"));
            }
            let row = plain_action_row(&entry.name, Some(&sub));
            row.set_title_lines(1);
            row.set_subtitle_lines(1);
            row.set_activatable(true);
            row.add_prefix(
                &gtk4::Image::builder()
                    .icon_name(cli_entry_icon(entry))
                    .css_classes(["dim-label"])
                    .build(),
            );
            let bin_pill = build_pill(
                &first_bin,
                "pill-muted",
                Some(&format!("Binary {first_bin}")),
            );
            bin_pill.add_css_class("jx-mono");
            row.add_suffix(&bin_pill);
            if let Some(ref ex) = entry.example {
                let ex_btn = gtk4::Button::builder()
                    .label("Copy Example")
                    .tooltip_text(ex)
                    .valign(gtk4::Align::Center)
                    .css_classes(["flat", "caption"])
                    .build();
                let ex_text = ex.clone();
                let ctx_c = Rc::clone(ctx);
                ex_btn.connect_clicked(move |btn| {
                    btn.clipboard().set_text(&ex_text);
                    ctx_c.toast(&format!("Copied: {ex_text}"));
                });
                row.add_suffix(&ex_btn);
            }
            row.add_suffix(
                &gtk4::Image::builder()
                    .icon_name("boreal-chevron-right-symbolic")
                    .css_classes(["dim-label"])
                    .build(),
            );
            let ctx_o = Rc::clone(ctx);
            let cid = entry.rpm.clone();
            row.connect_activated(move |_| open_app_detail(&ctx_o, &cid));
            g.add(&row);
        }
        results_box.append(&g);

        if total_matches > INITIAL_CLI_CAP {
            let toggle_btn = gtk4::Button::builder()
                .label(if expanded {
                    format!("Show fewer ({INITIAL_CLI_CAP} tools)")
                } else {
                    format!("Show all ({total_matches} tools)")
                })
                .halign(gtk4::Align::Center)
                .css_classes(["jx-btn-secondary"])
                .build();
            let show_all_t = Rc::clone(show_all);
            let q_t = Rc::clone(current_query);
            let deb_t = Arc::clone(cli_debounce);
            let rb_t = results_box.clone();
            let ctx_t = Rc::clone(ctx);
            toggle_btn.connect_clicked(move |_| {
                show_all_t.set(!show_all_t.get());
                let q_now = q_t.borrow().clone();
                let next_gen = deb_t.bump(&q_now);
                render_cli_curated_and_catalog(
                    &ctx_t,
                    &rb_t,
                    &deb_t,
                    &show_all_t,
                    &q_t,
                    q_now,
                    next_gen,
                );
            });
            results_box.append(&toggle_btn);
        }
    }

    if !q.is_empty() {
        let rx = ctx.search_client().query(
            gen_id,
            q.clone(),
            SearchFilters {
                cli_only: true,
                limit: 40,
                ..SearchFilters::default()
            },
        );
        let rb_weak = results_box.downgrade();
        let ctx_weak = Rc::downgrade(ctx);
        let deb_check = Arc::clone(cli_debounce);
        let had_curated = total_matches > 0;
        glib::MainContext::default().spawn_local(async move {
            let Ok((resp_gen, Ok(hits))) = rx.await else {
                return;
            };
            if !deb_check.is_current(resp_gen) {
                return;
            }
            let (Some(rb), Some(ctx)) = (rb_weak.upgrade(), ctx_weak.upgrade()) else {
                return;
            };
            if hits.is_empty() {
                if !had_curated {
                    rb.append(&jx_empty_state(
                        "boreal-search-symbolic",
                        "No Matching CLI Tools",
                        &format!("No curated tools or /usr/bin/* binaries matched \"{q}\"."),
                        None,
                    ));
                }
                return;
            }
            let cg = plain_pref_group(
                &format!("Catalog /usr/bin/* Matches ({})", hits.len()),
                None,
            );
            for h in hits {
                let sub = match &h.matched_binary {
                    Some(b) => format!("bin: {b} — {}", h.summary),
                    None => h.summary.clone(),
                };
                let r = plain_action_row(&h.display_name, Some(&sub));
                row_icon(&r, "boreal-search-symbolic");
                r.set_activatable(true);
                let ctx_d = Rc::clone(&ctx);
                let id = h.canonical_id.clone();
                r.connect_activated(move |_| open_app_detail(&ctx_d, &id));
                cg.add(&r);
            }
            rb.append(&cg);
        });
    }
}

fn cli_entry_icon(entry: &CliOverlayEntry) -> &'static str {
    let matches_any = |needles: &[&str]| -> bool {
        entry.tags.iter().chain(entry.categories.iter()).any(|t| {
            let tl = t.to_ascii_lowercase();
            needles.iter().any(|n| tl.contains(n))
        })
    };
    if matches_any(&["search", "find", "grep", "fuzzy"]) {
        "boreal-search-symbolic"
    } else if matches_any(&["git", "dev", "build", "compile", "rust", "debug", "editor"]) {
        "boreal-cat-development-symbolic"
    } else if matches_any(&["container", "podman", "docker", "kube", "cloud"]) {
        "boreal-package-symbolic"
    } else if matches_any(&["net", "http", "ssh", "vpn", "dns", "curl"]) {
        "boreal-globe-symbolic"
    } else if matches_any(&["monitor", "perf", "top", "bench", "system", "disk"]) {
        "boreal-activity-symbolic"
    } else if matches_any(&["media", "video", "audio", "image", "pdf", "doc"]) {
        "boreal-media-symbolic"
    } else if matches_any(&["file", "archive", "sync", "backup"]) {
        "boreal-folder-symbolic"
    } else {
        "boreal-terminal-symbolic"
    }
}

// ============================================================================
// 2. History & Recovery View
// ============================================================================

struct HistorySnapshot {
    dnf_entries: Vec<HistoryEntry>,
    dnf_err: Option<String>,
    tx_records: Vec<TxRecord>,
    auto_masks: Vec<AutoMaskRecord>,
}

pub fn build_history_recovery_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(14)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(16)
        .build();
    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    title_col.append(&jx_section_overline("TRANSACTION HISTORY & RECOVERY"));
    title_col.append(
        &gtk4::Label::builder()
            .label("History & Recovery Timeline")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label("Live DNF5 transaction history, crash-recoverable Boreal journal, and tracked Flatpak auto-masks.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["jx-editorial"])
            .build(),
    );
    hdr.append(&title_col);

    let reload_content = adw::ButtonContent::builder()
        .icon_name("boreal-sync-symbolic")
        .label("Refresh")
        .build();
    let reload_btn = gtk4::Button::builder()
        .child(&reload_content)
        .tooltip_text("Reload DNF5 history, transaction journal, and Flatpak auto-masks")
        .valign(gtk4::Align::Center)
        .css_classes(["jx-btn-secondary"])
        .build();
    hdr.append(&reload_btn);
    outer.append(&hdr);

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .build();
    outer.append(&body);

    let load_hist: Rc<dyn Fn()> = {
        let ctx = Rc::clone(ctx);
        let body = body.clone();
        let reload_btn = reload_btn.clone();
        Rc::new(move || {
            while let Some(ch) = body.first_child() {
                body.remove(&ch);
            }
            // Loading spinner while loading transaction history asynchronously
            let loading_box = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(12)
                .halign(gtk4::Align::Center)
                .margin_top(24)
                .margin_bottom(24)
                .build();
            loading_box.append(&gtk4::Spinner::builder().spinning(true).build());
            loading_box.append(&gtk4::Label::new(Some(
                "Loading DNF5 history, Boreal transaction journal, and tracked Flatpak auto-masks…",
            )));
            body.append(&loading_box);

            reload_btn.set_sensitive(false);
            let paths = ctx.paths.clone();
            let ctx_weak = Rc::downgrade(&ctx);
            let body_weak = body.downgrade();
            let btn_weak = reload_btn.downgrade();

            ctx.spawn_bg(
                async move {
                    let (dnf_entries, dnf_err) =
                        match Dnf5Backend::new().list_history_entries(25).await {
                            Ok(entries) => (entries, None),
                            Err(e) => (Vec::new(), Some(e.to_string())),
                        };
                    let daemon_txs = DaemonClient::list_queue_if_running().await;
                    let (tx_records, auto_masks) = match StateDb::open(&paths) {
                        Ok(db) => (
                            daemon_txs
                                .unwrap_or_else(|| db.list_transactions(50).unwrap_or_default()),
                            db.list_auto_masks().unwrap_or_default(),
                        ),
                        Err(_) => (daemon_txs.unwrap_or_default(), Vec::new()),
                    };
                    HistorySnapshot {
                        dnf_entries,
                        dnf_err,
                        tx_records,
                        auto_masks,
                    }
                },
                move |snap| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(ctx), Some(body)) = (ctx_weak.upgrade(), body_weak.upgrade()) else {
                        return;
                    };
                    render_history_snapshot(&ctx, &body, snap);
                },
            );
        })
    };

    {
        let load = Rc::clone(&load_hist);
        reload_btn.connect_clicked(move |_| load());
    }
    load_hist();

    let clamp = adw::Clamp::builder()
        .maximum_size(1100)
        .child(&outer)
        .build();

    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build()
}

fn render_history_snapshot(ctx: &Rc<AppContext>, body: &gtk4::Box, snap: HistorySnapshot) {
    while let Some(ch) = body.first_child() {
        body.remove(&ch);
    }

    // 1. Boreal Durable Transaction Journal (`state.db::tx_journal`)
    let tx_group = plain_pref_group(
        &format!(
            "Boreal Durable Transaction Journal ({})",
            snap.tx_records.len()
        ),
        Some("Queued installs, updates, and migrations persist here for SIGKILL crash recovery."),
    );
    if snap.tx_records.is_empty() {
        body.append(&jx_empty_state(
            "boreal-history-symbolic",
            "No Boreal Transactions Recorded Yet",
            "Installs, removals, updates, and migrations initiated from Boreal will appear here.",
            None,
        ));
    } else {
        for tx in &snap.tx_records {
            let row = plain_action_row(
                &format!("{} · {} ({})", tx.operation, tx.backend, tx.tx_id),
                Some(&format!(
                    "{} · targets: {}",
                    format_timestamp_short(tx.created_at),
                    tx.targets_json
                )),
            );
            let css = match tx.state {
                boreal_core::TxState::Committed => "pill-safe",
                boreal_core::TxState::Failed => "pill-danger",
                boreal_core::TxState::InterruptedRecoverable => "pill-warn",
                boreal_core::TxState::Canceled => "pill-muted",
                _ => "pill-accent",
            };
            row_icon(&row, "boreal-history-symbolic");
            row.add_suffix(&build_pill(tx.state.as_str(), css, None));
            tx_group.add(&row);
        }
        body.append(&tx_group);
    }

    // 2. Tracked Flatpak Auto-Masks (`state.db::auto_masks`) — real off-thread `FlatpakBackend::set_mask(scope, app_id, false)`!
    if !snap.auto_masks.is_empty() {
        let mask_group = plain_pref_group(
            "Tracked Flatpak Rollback Auto-Masks",
            Some(
                "Unmasking clears both the Flatpak repository mask and the Boreal auto-mask record.",
            ),
        );
        for m in &snap.auto_masks {
            let commit_short = &m.pinned_commit[..12.min(m.pinned_commit.len())];
            let row = plain_action_row(
                &m.app_id,
                Some(&format!(
                    "Pinned commit: {commit_short} · Blocked version: {}",
                    m.blocked_version
                )),
            );
            row_icon(&row, "boreal-pin-symbolic");
            let unmask_btn = gtk4::Button::builder()
                .label("Unmask")
                .tooltip_text("Remove Flatpak mask and allow future updates for this app")
                .valign(gtk4::Align::Center)
                .build();
            let ctx_u = Rc::clone(ctx);
            let backend_id = m.backend_id.clone();
            let app_id = m.app_id.clone();
            unmask_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                btn.set_label("Unmasking…");
                let paths = ctx_u.paths.clone();
                let backend_bg = backend_id.clone();
                let app_bg = app_id.clone();
                let ctx_weak = Rc::downgrade(&ctx_u);
                let btn_weak = btn.downgrade();
                let sudo_u = ctx_u.sudo();

                ctx_u.spawn_bg(
                    async move {
                        let fp = FlatpakBackend::new();
                        let detected_scopes: Vec<InstallScope> = fp
                            .list_installed_refs(true)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|r| r.app_id == app_bg)
                            .map(|r| r.scope)
                            .collect();

                        let scopes = if detected_scopes.is_empty() {
                            vec![InstallScope::User, InstallScope::System]
                        } else {
                            detected_scopes
                        };

                        let mut unmasked_any = false;
                        let mut last_err: Option<String> = None;
                        for scope in scopes {
                            match fp.set_mask(scope, &app_bg, false).await {
                                Ok(()) => unmasked_any = true,
                                Err(e) => {
                                    let err_str = e.to_string();
                                    if scope == InstallScope::System
                                        && crate::sudo_askpass::is_polkit_auth_error(&err_str)
                                    {
                                        match sudo_u
                                            .run_capture(
                                                "flatpak",
                                                &["mask", "--system", "--remove", &app_bg],
                                            )
                                            .await
                                        {
                                            Ok(_) => unmasked_any = true,
                                            Err(se) => {
                                                last_err = Some(format!("system: {se}"));
                                            }
                                        }
                                    } else {
                                        last_err = Some(format!("{}: {err_str}", scope.as_str()));
                                    }
                                }
                            }
                        }
                        if !unmasked_any && let Some(err) = last_err {
                            return Err(format!("Flatpak unmask failed ({err})"));
                        }

                        let db =
                            StateDb::open(&paths).map_err(|e| format!("state.db error: {e}"))?;
                        db.remove_auto_mask(&backend_bg, &app_bg)
                            .map_err(|e| format!("failed to clear auto-mask record: {e}"))?;
                        Ok(app_bg)
                    },
                    move |res| match res {
                        Ok(id) => {
                            if let Some(b) = btn_weak.upgrade() {
                                b.set_label("Unmasked");
                                b.set_sensitive(false);
                            }
                            if let Some(ctx) = ctx_weak.upgrade() {
                                ctx.toast(&format!(
                                    "Unmasked {id} in Flatpak and removed auto-mask"
                                ));
                                ctx.notify_tx_finished();
                            }
                        }
                        Err(err) => {
                            if let Some(b) = btn_weak.upgrade() {
                                b.set_label("Unmask");
                                b.set_sensitive(true);
                            }
                            if let Some(ctx) = ctx_weak.upgrade() {
                                ctx.toast(&err);
                            }
                        }
                    },
                );
            });
            row.add_suffix(&unmask_btn);
            mask_group.add(&row);
        }
        body.append(&mask_group);
    }

    // 3. Live DNF5 History Entries (with `+N more` expansion & `plain_alert_dialog` Undo Preview)
    let dnf_group = plain_pref_group(
        &format!(
            "DNF5 System Transaction History ({})",
            snap.dnf_entries.len()
        ),
        None,
    );
    if let Some(ref err) = snap.dnf_err {
        body.append(&jx_alert(
            "warning",
            "boreal-warning-symbolic",
            "DNF5 History Unavailable",
            Some(err),
        ));
    } else if snap.dnf_entries.is_empty() {
        {
            let r = plain_action_row("No DNF5 history entries returned", None);
            row_icon(&r, "boreal-history-symbolic");
            dnf_group.add(&r);
        }
        body.append(&dnf_group);
    } else {
        for entry in &snap.dnf_entries {
            let exp = plain_expander_row(
                &format!(
                    "#{} · {}",
                    entry.id,
                    if entry.description.is_empty() {
                        "DNF5 transaction"
                    } else {
                        &entry.description
                    }
                ),
                Some(&format!(
                    "{} · {} package change(s) · status: {}",
                    format_timestamp_short(entry.start_time),
                    entry.changes.len(),
                    entry.status
                )),
            );

            let undo_btn = gtk4::Button::builder()
                .label("Undo Preview")
                .tooltip_text(
                    "Run a read-only dry-run to inspect undo feasibility before changing packages",
                )
                .valign(gtk4::Align::Center)
                .css_classes(["flat", "caption"])
                .build();
            let ctx_u = Rc::clone(ctx);
            let hid = entry.id;
            let desc_clone = entry.description.clone();
            undo_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                let cw = Rc::downgrade(&ctx_u);
                let bw = btn.downgrade();
                let desc_ui = desc_clone.clone();
                ctx_u.spawn_bg(
                    async move {
                        Dnf5Backend::new()
                            .plan_undo(hid)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |res| {
                        if let Some(b) = bw.upgrade() {
                            b.set_sensitive(true);
                        }
                        let Some(ctx) = cw.upgrade() else {
                            return;
                        };
                        match res {
                            Ok(plan) => {
                                let feasible = matches!(
                                    plan.feasibility,
                                    UndoFeasibility::FeasibleClean
                                        | UndoFeasibility::FeasibleWithRemovals
                                );
                                let mut details = Vec::new();
                                details.push(format!("Feasibility: {:?}", plan.feasibility));
                                details.push(plan.summary.clone());
                                if !plan.would_install.is_empty() {
                                    details.push(format!(
                                        "\nWould reinstall/downgrade ({}):\n  {}",
                                        plan.would_install.len(),
                                        plan.would_install
                                            .iter()
                                            .take(12)
                                            .cloned()
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    ));
                                }
                                if !plan.would_remove.is_empty() {
                                    details.push(format!(
                                        "\nWould remove ({}):\n  {}",
                                        plan.would_remove.len(),
                                        plan.would_remove
                                            .iter()
                                            .take(12)
                                            .cloned()
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    ));
                                }
                                if !plan.unavailable_packages.is_empty() {
                                    details.push(format!(
                                        "\nUnavailable in repos ({}):\n  {}",
                                        plan.unavailable_packages.len(),
                                        plan.unavailable_packages
                                            .iter()
                                            .take(12)
                                            .cloned()
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    ));
                                }
                                if !plan.blocked_protected.is_empty() {
                                    details.push(format!(
                                        "\nBlocked protected packages:\n  {}",
                                        plan.blocked_protected.join(", ")
                                    ));
                                }
                                if !plan.recommended_flags.is_empty() {
                                    details.push(format!(
                                        "\nRecommended flags: {}",
                                        plan.recommended_flags.join(" ")
                                    ));
                                }

                                let dlg = plain_alert_dialog(
                                    &format!("Undo Preview — DNF5 Transaction #{hid}"),
                                    &details.join("\n"),
                                );
                                if feasible {
                                    dlg.add_responses(&[
                                        ("cancel", "Cancel"),
                                        ("undo", "Open Undo Transaction…"),
                                    ]);
                                    dlg.set_response_appearance(
                                        "undo",
                                        if plan.feasibility == UndoFeasibility::FeasibleWithRemovals
                                        {
                                            adw::ResponseAppearance::Destructive
                                        } else {
                                            adw::ResponseAppearance::Suggested
                                        },
                                    );
                                    dlg.set_default_response(Some("cancel"));
                                } else {
                                    dlg.add_responses(&[("cancel", "Close")]);
                                    dlg.set_default_response(Some("cancel"));
                                }
                                dlg.set_close_response("cancel");

                                let ctx_go = Rc::clone(&ctx);
                                let allow_erasing = plan
                                    .recommended_flags
                                    .iter()
                                    .any(|f| f.contains("allowerasing"));
                                let mut items = Vec::new();
                                for p in &plan.would_install {
                                    items.push(TxDiffItem {
                                        section: TxDiffSection::Replacing,
                                        name: p.clone(),
                                        detail: "Reinstall / downgrade via history undo"
                                            .to_string(),
                                        download_bytes: 0,
                                        disk_delta_bytes: 0,
                                    });
                                }
                                for p in &plan.would_remove {
                                    items.push(TxDiffItem {
                                        section: TxDiffSection::Removing,
                                        name: p.clone(),
                                        detail: "Removed by history undo".to_string(),
                                        download_bytes: 0,
                                        disk_delta_bytes: 0,
                                    });
                                }
                                let tx_title = format!("Undo DNF5 History #{hid}");
                                let tx_sub = if desc_ui.is_empty() {
                                    plan.summary.clone()
                                } else {
                                    format!("{desc_ui} — {}", plan.summary)
                                };

                                dlg.connect_response(None, move |_, resp| {
                                    if resp == "undo" {
                                        let spec = TxPreviewSpec {
                                            title: tx_title.clone(),
                                            subtitle: tx_sub.clone(),
                                            action: TxActionKind::RpmUndo {
                                                history_id: hid,
                                                allow_erasing,
                                            },
                                            items: items.clone(),
                                            total_download_bytes: 0,
                                            net_disk_delta_bytes: 0,
                                            supports_recommends_toggle: false,
                                            initial_include_recommends: true,
                                            primary_button_label: format!("Undo #{hid}"),
                                            destructive: true,
                                        };
                                        open_tx_dialog(&ctx_go, spec);
                                    }
                                });
                                let parent = ctx.window_widget();
                                dlg.present(parent.as_ref());
                            }
                            Err(err) => ctx.toast(&format!("Undo check failed: {err}")),
                        }
                    },
                );
            });
            expander_row_icon(&exp, "boreal-history-symbolic");
            exp.add_suffix(&undo_btn);

            for ch in entry.changes.iter().take(INITIAL_HISTORY_CHANGES_CAP) {
                let row = plain_action_row(
                    &format!("{} {}", ch.action, ch.name),
                    Some(&format!("{} ({})", ch.evr, ch.arch)),
                );
                row_icon(&row, "boreal-package-symbolic");
                row.add_css_class("jx-mono");
                exp.add_row(&row);
            }

            if entry.changes.len() > INITIAL_HISTORY_CHANGES_CAP {
                let remaining: Vec<(String, String, String, String)> = entry
                    .changes
                    .iter()
                    .skip(INITIAL_HISTORY_CHANGES_CAP)
                    .map(|c| {
                        (
                            c.action.clone(),
                            c.name.clone(),
                            c.evr.clone(),
                            c.arch.clone(),
                        )
                    })
                    .collect();
                let more_count = remaining.len();
                let more_row = plain_action_row(
                    &format!("+{more_count} more package change(s)"),
                    Some("Click to show all packages in this transaction"),
                );
                row_icon(&more_row, "boreal-chevron-down-symbolic");
                more_row.set_activatable(true);
                more_row.add_suffix(&gtk4::Image::from_icon_name("boreal-chevron-down-symbolic"));

                let exp_c = exp.clone();
                let more_row_c = more_row.clone();
                let expanded_once = Rc::new(Cell::new(false));
                more_row.connect_activated(move |_| {
                    if expanded_once.replace(true) {
                        return;
                    }
                    exp_c.remove(&more_row_c);
                    for (action, name, evr, arch) in &remaining {
                        let r = plain_action_row(
                            &format!("{action} {name}"),
                            Some(&format!("{evr} ({arch})")),
                        );
                        row_icon(&r, "boreal-package-symbolic");
                        r.add_css_class("jx-mono");
                        exp_c.add_row(&r);
                    }
                });
                exp.add_row(&more_row);
            }

            dnf_group.add(&exp);
        }
        body.append(&dnf_group);
    }
}

// ============================================================================
// 3. Workstation Blueprints View (`Export Current System` + `Load & Audit Drift`)
// ============================================================================

pub fn build_blueprints_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(14)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let title_col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    title_col.append(&jx_section_overline("WORKSTATION BLUEPRINTS"));
    title_col.append(
        &gtk4::Label::builder()
            .label("Workstation Blueprints")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label("Export and audit YAML snapshots of Flatpaks, permission overrides, AppImages, CLI tools, and repos.")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["jx-editorial"])
            .build(),
    );
    hdr.append(&title_col);

    let export_btn = gtk4::Button::builder()
        .label("Export Live System")
        .tooltip_text(
            "Capture current Flatpaks, overrides, RPMs, AppImages, CLI tools, and repos off-thread",
        )
        .css_classes(["suggested-action"])
        .valign(gtk4::Align::Center)
        .build();
    let load_btn = gtk4::Button::builder()
        .label("Load & Audit Drift…")
        .tooltip_text("Open a local .yaml blueprint file and audit live workstation drift")
        .css_classes(["jx-btn-secondary"])
        .valign(gtk4::Align::Center)
        .build();
    hdr.append(&load_btn);
    hdr.append(&export_btn);
    outer.append(&hdr);

    // Inline async status / spinner bar for off-main-thread blueprint collection
    let status_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .visible(false)
        .build();
    let status_spinner = gtk4::Spinner::builder().spinning(false).build();
    let status_label = gtk4::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["caption", "dim-label"])
        .build();
    status_bar.append(&status_spinner);
    status_bar.append(&status_label);
    outer.append(&status_bar);

    let set_loading = {
        let bar = status_bar.clone();
        let spin = status_spinner.clone();
        let lbl = status_label.clone();
        Rc::new(move |msg: Option<&str>| match msg {
            Some(text) => {
                lbl.set_label(text);
                spin.set_spinning(true);
                bar.set_visible(true);
            }
            None => {
                spin.set_spinning(false);
                bar.set_visible(false);
            }
        })
    };

    // YAML Editor / Preview Card
    let yaml_buf = gtk4::TextBuffer::new(None);
    let yaml_view = gtk4::TextView::builder()
        .buffer(&yaml_buf)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::None)
        .build();
    let yaml_scroll = gtk4::ScrolledWindow::builder()
        .min_content_height(240)
        .child(&yaml_view)
        .css_classes(["boreal-console"])
        .build();
    outer.append(&yaml_scroll);

    let editor_actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let audit_buf_btn = gtk4::Button::builder()
        .label("Audit YAML Against Live System")
        .tooltip_text("Compare the YAML blueprint above against your live host state")
        .css_classes(["suggested-action"])
        .build();
    let apply_bp_btn = gtk4::Button::builder()
        .label("Apply Blueprint…")
        .tooltip_text(
            "Preview Pre-Commit Transaction Diff and converge missing apps, overrides, & CLI tools",
        )
        .build();
    let copy_yaml_btn = gtk4::Button::builder()
        .label("Copy YAML")
        .tooltip_text("Copy blueprint YAML to clipboard")
        .build();
    let save_yaml_btn = gtk4::Button::builder()
        .label("Save YAML…")
        .tooltip_text("Save blueprint YAML to a file")
        .build();
    editor_actions.append(&audit_buf_btn);
    editor_actions.append(&apply_bp_btn);
    editor_actions.append(&copy_yaml_btn);
    editor_actions.append(&save_yaml_btn);
    outer.append(&editor_actions);

    let loaded_bp_path: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let programmatic_edit = Rc::new(Cell::new(false));

    // Clear `loaded_bp_path` whenever the user manually edits the YAML buffer
    {
        let bp_path_edit = Rc::clone(&loaded_bp_path);
        let prog_flag = Rc::clone(&programmatic_edit);
        yaml_buf.connect_changed(move |_| {
            if !prog_flag.get() {
                *bp_path_edit.borrow_mut() = None;
            }
        });
    }

    let drift_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    outer.append(&drift_box);

    // Off-main-thread Audit helper
    let run_audit_async: Rc<dyn Fn(String)> = {
        let ctx_a = Rc::clone(ctx);
        let drift_box = drift_box.clone();
        let bp_path_a = Rc::clone(&loaded_bp_path);
        let set_load_a = Rc::clone(&set_loading);
        let audit_btn_a = audit_buf_btn.clone();

        Rc::new(move |yaml_str: String| {
            while let Some(ch) = drift_box.first_child() {
                drift_box.remove(&ch);
            }
            let bp = match from_yaml(&yaml_str) {
                Ok(b) => b,
                Err(err) => {
                    drift_box.append(&jx_alert(
                        "danger",
                        "boreal-danger-symbolic",
                        "Blueprint YAML Parse Error",
                        Some(&err.to_string()),
                    ));
                    return;
                }
            };
            let warnings = match validate_blueprint(&bp, BlueprintOrigin::LocalFile) {
                Ok(w) => w,
                Err(err) => {
                    drift_box.append(&jx_alert(
                        "danger",
                        "boreal-warning-symbolic",
                        "Blueprint Validation Error",
                        Some(&err.to_string()),
                    ));
                    return;
                }
            };

            set_load_a(Some("Auditing blueprint against live workstation state…"));
            audit_btn_a.set_sensitive(false);
            let paths = ctx_a.paths.clone();
            let file_hint = bp_path_a.borrow().clone();
            let ctx_weak = Rc::downgrade(&ctx_a);
            let drift_weak = drift_box.downgrade();
            let btn_weak = audit_btn_a.downgrade();
            let load_done = Rc::clone(&set_load_a);

            ctx_a.spawn_bg(
                async move {
                    let (_live_bp, live) = collect_live_blueprint_and_state_bg(paths).await;
                    let drift = audit_drift(&bp, &live);
                    (bp.name, drift, warnings)
                },
                move |(bp_name, drift, warnings)| {
                    load_done(None);
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(ctx), Some(db)) = (ctx_weak.upgrade(), drift_weak.upgrade()) else {
                        return;
                    };
                    while let Some(ch) = db.first_child() {
                        db.remove(&ch);
                    }
                    render_drift_table(&ctx, &db, &bp_name, file_hint, &drift, &warnings);
                },
            );
        })
    };

    // Export Live System handler (strictly off-main-thread, clears `loaded_bp_path`)
    let run_live_export: Rc<dyn Fn(bool)> = {
        let ctx_e = Rc::clone(ctx);
        let buf = yaml_buf.clone();
        let bp_path_e = Rc::clone(&loaded_bp_path);
        let prog_e = Rc::clone(&programmatic_edit);
        let set_load_e = Rc::clone(&set_loading);
        let export_btn_e = export_btn.clone();

        Rc::new(move |notify_toast: bool| {
            *bp_path_e.borrow_mut() = None;
            export_btn_e.set_sensitive(false);
            set_load_e(Some(
                "Collecting live Flatpaks, overrides, RPMs, AppImages, CLI tools, and repos…",
            ));

            let paths = ctx_e.paths.clone();
            let ctx_weak = Rc::downgrade(&ctx_e);
            let buf_weak = buf.downgrade();
            let btn_weak = export_btn_e.downgrade();
            let prog_done = Rc::clone(&prog_e);
            let load_done = Rc::clone(&set_load_e);

            ctx_e.spawn_bg(
                async move {
                    let (bp, _live) = collect_live_blueprint_and_state_bg(paths).await;
                    let summary = format!(
                        "Exported {} apps, {} CLI tools, {} AppImages & {} repos to deterministic YAML",
                        bp.apps.len(),
                        bp.cli_tools.len(),
                        bp.appimages.len(),
                        bp.repositories.len()
                    );
                    to_yaml(&bp)
                        .map(|yaml| (yaml, summary))
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    load_done(None);
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(ctx), Some(tb)) = (ctx_weak.upgrade(), buf_weak.upgrade()) else {
                        return;
                    };
                    match res {
                        Ok((yaml, summary)) => {
                            prog_done.set(true);
                            tb.set_text(&yaml);
                            prog_done.set(false);
                            if notify_toast {
                                ctx.toast(&summary);
                            }
                        }
                        Err(err) => {
                            if notify_toast {
                                ctx.toast(&format!("Export failed: {err}"));
                            }
                        }
                    }
                },
            );
        })
    };

    {
        let exp = Rc::clone(&run_live_export);
        export_btn.connect_clicked(move |_| exp(true));
    }

    // Copy YAML
    {
        let ctx_c = Rc::clone(ctx);
        let buf = yaml_buf.clone();
        copy_yaml_btn.connect_clicked(move |btn| {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            btn.clipboard().set_text(&text);
            ctx_c.toast("Blueprint YAML copied to clipboard");
        });
    }

    // Save YAML via gtk4::FileDialog
    {
        let ctx_s = Rc::clone(ctx);
        let buf = yaml_buf.clone();
        let bp_path_s = Rc::clone(&loaded_bp_path);
        save_yaml_btn.connect_clicked(move |_| {
            let dlg = gtk4::FileDialog::builder()
                .title("Save Workstation Blueprint")
                .initial_name("boreal-blueprint.yaml")
                .modal(true)
                .build();
            let win = ctx_s.window();
            let buf_c = buf.clone();
            let ctx_done = Rc::clone(&ctx_s);
            let bp_path_c = Rc::clone(&bp_path_s);
            dlg.save(win.as_ref(), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    let text = buf_c
                        .text(&buf_c.start_iter(), &buf_c.end_iter(), false)
                        .to_string();
                    let path_bg = path.clone();
                    let path_str = path.display().to_string();
                    let ctx_w = Rc::downgrade(&ctx_done);
                    let bp_path_cb = Rc::clone(&bp_path_c);
                    ctx_done.spawn_bg(
                        async move {
                            std::fs::write(&path_bg, text.as_bytes()).map_err(|e| e.to_string())
                        },
                        move |write_res| {
                            let Some(ctx) = ctx_w.upgrade() else {
                                return;
                            };
                            match write_res {
                                Ok(()) => {
                                    *bp_path_cb.borrow_mut() = Some(path_str.clone());
                                    ctx.toast(&format!("Saved {path_str}"));
                                }
                                Err(err) => ctx.toast(&format!("Save failed: {err}")),
                            }
                        },
                    );
                }
            });
        });
    }

    // Apply Blueprint handler (strictly off-main-thread live state collection + drift audit)
    {
        let ctx_ap = Rc::clone(ctx);
        let buf = yaml_buf.clone();
        let bp_path_ref = Rc::clone(&loaded_bp_path);
        let set_load_ap = Rc::clone(&set_loading);
        apply_bp_btn.connect_clicked(move |btn| {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            let bp = match from_yaml(&text) {
                Ok(b) => b,
                Err(err) => {
                    ctx_ap.toast(&format!("Blueprint YAML invalid: {err}"));
                    return;
                }
            };
            if let Err(err) = validate_blueprint(&bp, BlueprintOrigin::LocalFile) {
                ctx_ap.toast(&format!("Blueprint validation blocked apply: {err}"));
                return;
            }

            btn.set_sensitive(false);
            set_load_ap(Some("Computing live blueprint convergence diff…"));
            let paths = ctx_ap.paths.clone();
            let file_hint = bp_path_ref.borrow().clone();
            let ctx_weak = Rc::downgrade(&ctx_ap);
            let btn_weak = btn.downgrade();
            let load_done = Rc::clone(&set_load_ap);

            ctx_ap.spawn_bg(
                async move {
                    let (_live_bp, live) = collect_live_blueprint_and_state_bg(paths).await;
                    let drift = audit_drift(&bp, &live);
                    (bp.name, drift)
                },
                move |(bp_name, drift)| {
                    load_done(None);
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    if let Some(ctx) = ctx_weak.upgrade() {
                        open_blueprint_apply_dialog(&ctx, &bp_name, file_hint, drift);
                    }
                },
            );
        });
    }

    {
        let buf = yaml_buf.clone();
        let audit = Rc::clone(&run_audit_async);
        audit_buf_btn.connect_clicked(move |_| {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            audit(text.to_string());
        });
    }

    // Load YAML from disk via gtk4::FileDialog + audit immediately off-thread
    {
        let ctx_l = Rc::clone(ctx);
        let buf = yaml_buf.clone();
        let audit = Rc::clone(&run_audit_async);
        let loaded_bp_path = Rc::clone(&loaded_bp_path);
        let prog_l = Rc::clone(&programmatic_edit);
        load_btn.connect_clicked(move |_| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Boreal Blueprints (*.yaml, *.yml)"));
            filter.add_pattern("*.yaml");
            filter.add_pattern("*.yml");
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dlg = gtk4::FileDialog::builder()
                .title("Load Workstation Blueprint")
                .filters(&filters)
                .modal(true)
                .build();
            let win = ctx_l.window();
            let ctx_done = Rc::clone(&ctx_l);
            let buf_c = buf.clone();
            let audit_c = Rc::clone(&audit);
            let bp_path_c = Rc::clone(&loaded_bp_path);
            let prog_c = Rc::clone(&prog_l);
            dlg.open(win.as_ref(), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    let path_bg = path.clone();
                    let path_str = path.display().to_string();
                    let ctx_w = Rc::downgrade(&ctx_done);
                    let buf_w = buf_c.downgrade();
                    let audit_cb = Rc::clone(&audit_c);
                    let bp_path_cb = Rc::clone(&bp_path_c);
                    let prog_cb = Rc::clone(&prog_c);
                    ctx_done.spawn_bg(
                        async move { std::fs::read_to_string(&path_bg).map_err(|e| e.to_string()) },
                        move |read_res| {
                            let (Some(ctx), Some(tb)) = (ctx_w.upgrade(), buf_w.upgrade()) else {
                                return;
                            };
                            match read_res {
                                Ok(content) => {
                                    *bp_path_cb.borrow_mut() = Some(path_str.clone());
                                    prog_cb.set(true);
                                    tb.set_text(&content);
                                    prog_cb.set(false);
                                    audit_cb(content);
                                    ctx.toast(&format!("Loaded & auditing {path_str}"));
                                }
                                Err(err) => ctx.toast(&format!("Read failed: {err}")),
                            }
                        },
                    );
                }
            });
        });
    }

    // Consume `ctx.pending_blueprint_path` on mount (`LaunchTarget::Blueprint(path)`)
    // or asynchronously snapshot the live workstation off the main thread!
    if let Some(pending_path) = ctx.pending_blueprint_path.borrow_mut().take() {
        set_loading(Some(&format!("Loading blueprint {pending_path}…")));
        let path_bg = pending_path.clone();
        let ctx_weak = Rc::downgrade(ctx);
        let buf_weak = yaml_buf.downgrade();
        let bp_path_c = Rc::clone(&loaded_bp_path);
        let prog_c = Rc::clone(&programmatic_edit);
        let audit_c = Rc::clone(&run_audit_async);
        let load_done = Rc::clone(&set_loading);

        ctx.spawn_bg(
            async move { std::fs::read_to_string(&path_bg).map_err(|e| e.to_string()) },
            move |read_res| {
                load_done(None);
                let (Some(ctx), Some(tb)) = (ctx_weak.upgrade(), buf_weak.upgrade()) else {
                    return;
                };
                match read_res {
                    Ok(content) => {
                        *bp_path_c.borrow_mut() = Some(pending_path.clone());
                        prog_c.set(true);
                        tb.set_text(&content);
                        prog_c.set(false);
                        audit_c(content);
                        ctx.toast(&format!("Loaded blueprint {pending_path}"));
                    }
                    Err(err) => {
                        ctx.toast(&format!("Could not read blueprint {pending_path}: {err}"));
                    }
                }
            },
        );
    } else {
        run_live_export(false);
    }

    let clamp = adw::Clamp::builder()
        .maximum_size(1100)
        .child(&outer)
        .build();

    gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build()
}

/// Collect a complete live workstation [`Blueprint`] and [`LiveSystemState`] off the GTK main thread,
/// capturing Flatpak user permission overrides, non-Flatpak apps from `CatalogDb`, Homebrew/mise CLI
/// tools, and Boreal-managed AppImages.
async fn collect_live_blueprint_and_state_bg(paths: BorealPaths) -> (Blueprint, LiveSystemState) {
    let host = HostProbe::detect().await;
    let fp = FlatpakBackend::new();
    let dev = DevToolsBackend::new();
    let ai =
        LocalAppImageBackend::with_dirs(paths.appimages_dir(), paths.data_dir.join("applications"));

    let mut repositories = BTreeMap::new();
    for r in Dnf5Backend::scan_repo_files() {
        repositories.insert(r.id, r.enabled);
    }
    if let Ok(remotes) = fp.list_remotes_sync() {
        for r in remotes {
            repositories.insert(r.id, r.enabled);
        }
    }

    let mut apps = Vec::new();
    let mut live_apps = BTreeMap::new();

    // 1. Live installed Flatpaks + real user permission overrides (single batch pass!)
    if let Ok(fp_refs) = fp.list_installed_refs(false) {
        let eff_map = fp.get_all_effective_permissions(&fp_refs);
        for r in fp_refs {
            let mut perms = BlueprintPermissions::default();
            if let Some(eff) = eff_map.get(&r.app_id)
                && eff.has_user_override
            {
                perms.filesystems = eff.effective.filesystems.iter().cloned().collect();
                perms.sockets = eff.effective.sockets.iter().cloned().collect();
                perms.env = eff.effective.environment.clone();
            }
            live_apps.insert(
                r.app_id.clone(),
                LiveAppState {
                    canonical_id: r.app_id.clone(),
                    source: r.origin.clone(),
                    scope: Some(r.scope.as_str().to_string()),
                    trust_tier: None,
                    installed_commit: Some(r.commit.clone()),
                    permissions: perms.clone(),
                    addons: Vec::new(),
                },
            );
            apps.push(BlueprintApp {
                id: r.app_id,
                source: r.origin,
                scope: Some(r.scope.as_str().to_string()),
                verify_tier_min: Some(3),
                pin_commit: None,
                permissions: perms,
                addons: Vec::new(),
            });
        }
    }

    // 2. Non-Flatpak installed apps & CLI tools from CatalogDb
    let mut cli_set = BTreeSet::new();
    let mut cli_tools = Vec::new();
    if let Ok(db) = CatalogDb::open_current(&paths)
        && let Ok(installed_apps) = db.list_installed_apps()
    {
        for app in installed_apps {
            let pkgs = db.get_packages_for_app(app.app_id).unwrap_or_default();
            let installed_pkg = pkgs.iter().find(|p| p.is_installed);
            if matches!(
                app.app_kind,
                AppKind::CliCurated | AppKind::CliTool | AppKind::Console
            ) {
                let tool_name = installed_pkg
                    .map(|p| p.pkg_name.clone())
                    .unwrap_or_else(|| {
                        app.canonical_id
                            .strip_prefix("cli:")
                            .unwrap_or(&app.canonical_id)
                            .to_string()
                    });
                if cli_set.insert(tool_name.clone()) {
                    let default_backend = match host.mode {
                        HostMode::MutableFedora => "dnf5",
                        HostMode::AtomicRpmOstree
                        | HostMode::AtomicBootc
                        | HostMode::UniversalBlue
                        | HostMode::Unsupported => "homebrew",
                    };
                    cli_tools.push(BlueprintCliTool {
                        name: tool_name,
                        atomic_backend: Some(default_backend.to_string()),
                    });
                }
            } else if !live_apps.contains_key(&app.canonical_id)
                && let Some(pkg) = installed_pkg
            {
                live_apps.insert(
                    app.canonical_id.clone(),
                    LiveAppState {
                        canonical_id: app.canonical_id.clone(),
                        source: pkg.origin.clone(),
                        scope: Some(pkg.scope.as_str().to_string()),
                        trust_tier: Some(app.trust_tier),
                        installed_commit: pkg.installed_evr.clone(),
                        permissions: BlueprintPermissions::default(),
                        addons: Vec::new(),
                    },
                );
                apps.push(BlueprintApp {
                    id: app.canonical_id,
                    source: pkg.origin.clone(),
                    scope: Some(pkg.scope.as_str().to_string()),
                    verify_tier_min: Some(app.trust_tier.as_i64() as u8),
                    pin_commit: None,
                    permissions: BlueprintPermissions::default(),
                    addons: Vec::new(),
                });
            }
        }
    }

    // 3. Installed Homebrew / mise CLI tools
    if let Ok(tools) = dev.list_installed_tools().await {
        for t in tools {
            if cli_set.insert(t.name.clone()) {
                cli_tools.push(BlueprintCliTool {
                    name: t.name,
                    atomic_backend: Some(t.provider),
                });
            }
        }
    }

    // 4. Managed AppImages
    let mut appimages = Vec::new();
    let mut live_appimages = BTreeMap::new();
    if let Ok(managed) = ai.list_managed().await {
        for m in managed {
            live_appimages.insert(m.name.clone(), m.sha256_hex.clone());
            appimages.push(BlueprintAppImage {
                name: m.name,
                source: m.binary_path.display().to_string(),
                verify_sha256: true,
                update_strategy: None,
            });
        }
    }

    let os_mode = match host.mode {
        HostMode::MutableFedora => "mutable",
        HostMode::AtomicRpmOstree => "atomic-rpm-ostree",
        HostMode::AtomicBootc => "atomic-bootc",
        HostMode::UniversalBlue => "universal-blue",
        HostMode::Unsupported => "unsupported",
    };

    let bp = Blueprint {
        schema_version: 1,
        name: format!("{} {} Workstation", host.os_name, host.version_id),
        profile: BlueprintProfile {
            os_mode: os_mode.to_string(),
            soak_days_non_security: 0,
            apply_security_cves_immediately: true,
            prefer_wayland_native: host.is_wayland,
        },
        repositories: repositories.clone(),
        apps,
        cli_tools,
        appimages,
    };

    let live = LiveSystemState {
        installed_apps: live_apps,
        installed_cli_tools: cli_set,
        installed_appimages: live_appimages,
        enabled_repos: repositories,
    };

    (bp, live)
}

fn open_blueprint_apply_dialog(
    ctx: &Rc<AppContext>,
    bp_name: &str,
    file_hint: Option<String>,
    drift: BlueprintDrift,
) {
    let mut items = Vec::new();
    for app in &drift.missing_apps {
        items.push(TxDiffItem {
            section: TxDiffSection::Installing,
            name: app.id.clone(),
            detail: format!(
                "Source: {} ({})",
                app.source,
                app.scope.as_deref().unwrap_or("system")
            ),
            download_bytes: 0,
            disk_delta_bytes: 0,
        });
    }
    for sm in &drift.source_mismatches {
        items.push(TxDiffItem {
            section: TxDiffSection::Replacing,
            name: sm.app_id.clone(),
            detail: format!(
                "Source migrate: {} -> {}",
                sm.live_source, sm.desired_source
            ),
            download_bytes: 0,
            disk_delta_bytes: 0,
        });
    }
    for pd in &drift.permission_drift {
        items.push(TxDiffItem {
            section: TxDiffSection::Replacing,
            name: format!("{} (Flatpak overrides)", pd.app_id),
            detail: format!(
                "+fs:{} -fs:{} +sock:{} -sock:{} env:{}",
                pd.missing_filesystems.len(),
                pd.extra_filesystems.len(),
                pd.missing_sockets.len(),
                pd.extra_sockets.len(),
                pd.env_diffs.len()
            ),
            download_bytes: 0,
            disk_delta_bytes: 0,
        });
    }
    for cli in &drift.missing_cli_tools {
        items.push(TxDiffItem {
            section: TxDiffSection::Installing,
            name: cli.name.clone(),
            detail: format!(
                "CLI tool via {}",
                cli.atomic_backend.as_deref().unwrap_or("default")
            ),
            download_bytes: 0,
            disk_delta_bytes: 0,
        });
    }
    for img in &drift.missing_appimages {
        items.push(TxDiffItem {
            section: TxDiffSection::Installing,
            name: format!("{} (AppImage — manual verify)", img.name),
            detail: img.source.clone(),
            download_bytes: 0,
            disk_delta_bytes: 0,
        });
    }

    let spec = TxPreviewSpec {
        title: format!("Apply Blueprint — {bp_name}"),
        subtitle:
            "Review blueprint drift deltas and stream live convergence output before applying."
                .to_string(),
        action: TxActionKind::BlueprintApply {
            blueprint_name: bp_name.to_string(),
            file_hint,
            drift,
        },
        items,
        total_download_bytes: 0,
        net_disk_delta_bytes: 0,
        supports_recommends_toggle: false,
        initial_include_recommends: true,
        primary_button_label: "Apply Blueprint".to_string(),
        destructive: false,
    };
    open_tx_dialog(ctx, spec);
}

fn render_drift_table(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    bp_name: &str,
    file_hint: Option<String>,
    drift: &BlueprintDrift,
    validation_warnings: &[String],
) {
    let status_pill = if drift.is_converged() {
        build_pill("Converged — Zero Drift", "pill-safe", None)
    } else {
        build_pill("Drift Detected", "pill-warn", None)
    };
    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    hdr.append(
        &gtk4::Label::builder()
            .label(format!("Drift Audit: {bp_name}"))
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["title-3"])
            .build(),
    );
    hdr.append(&status_pill);
    if !drift.is_converged() {
        let apply_btn = gtk4::Button::builder()
            .label("Preview & Apply…")
            .tooltip_text("Open Pre-Commit Transaction Diff for this blueprint")
            .css_classes(["suggested-action"])
            .build();
        let ctx_a = Rc::clone(ctx);
        let name_c = bp_name.to_string();
        let drift_c = drift.clone();
        apply_btn.connect_clicked(move |_| {
            open_blueprint_apply_dialog(&ctx_a, &name_c, file_hint.clone(), drift_c.clone());
        });
        hdr.append(&apply_btn);
    }
    container.append(&hdr);

    for w in validation_warnings
        .iter()
        .chain(drift.security_warnings.iter())
    {
        container.append(&jx_alert(
            "danger",
            "boreal-warning-symbolic",
            "Security Policy Warning",
            Some(w),
        ));
    }

    let g = plain_pref_group("", None);
    let mut rows_added = 0usize;

    for app in &drift.missing_apps {
        let r = plain_action_row(
            &format!("+ Missing App: {}", app.id),
            Some(&format!("Desired source: {}", app.source)),
        );
        row_icon(&r, "boreal-install-symbolic");
        r.add_suffix(&build_pill("Install", "pill-accent", None));
        g.add(&r);
        rows_added += 1;
    }
    for sm in &drift.source_mismatches {
        let r = plain_action_row(
            &format!("⇄ Source Mismatch: {}", sm.app_id),
            Some(&format!(
                "Live: {} -> Desired: {}",
                sm.live_source, sm.desired_source
            )),
        );
        row_icon(&r, "boreal-compare-symbolic");
        r.add_suffix(&build_pill("Migrate", "pill-warn", None));
        g.add(&r);
        rows_added += 1;
    }
    for cli in &drift.missing_cli_tools {
        let r = plain_action_row(
            &format!("+ Missing CLI Tool: {}", cli.name),
            Some(&format!(
                "Atomic backend: {}",
                cli.atomic_backend.as_deref().unwrap_or("default")
            )),
        );
        row_icon(&r, "boreal-terminal-symbolic");
        r.add_suffix(&build_pill("CLI", "pill-accent", None));
        g.add(&r);
        rows_added += 1;
    }
    for img in &drift.missing_appimages {
        let r = plain_action_row(
            &format!("+ Missing AppImage: {}", img.name),
            Some(&img.source),
        );
        row_icon(&r, "boreal-package-symbolic");
        r.add_suffix(&build_pill("AppImage", "pill-warn", None));
        g.add(&r);
        rows_added += 1;
    }
    for pd in &drift.permission_drift {
        let r = plain_action_row(
            &format!("Permission Drift: {}", pd.app_id),
            Some(&format!(
                "Missing FS: {:?} · Extra FS: {:?} · Missing Sockets: {:?}",
                pd.missing_filesystems, pd.extra_filesystems, pd.missing_sockets
            )),
        );
        row_icon(&r, "boreal-sandbox-symbolic");
        r.add_suffix(&build_pill("Perms", "pill-warn", None));
        g.add(&r);
        rows_added += 1;
    }
    for rd in &drift.repo_drift {
        let r = plain_action_row(
            &format!("Repo Drift: {}", rd.repo_id),
            Some(&format!(
                "Live: {:?} -> Desired enabled: {}",
                rd.live_enabled, rd.desired_enabled
            )),
        );
        row_icon(&r, "boreal-repo-symbolic");
        r.add_suffix(&build_pill("Repo", "pill-warn", None));
        g.add(&r);
        rows_added += 1;
    }

    if rows_added == 0 {
        container.append(&jx_alert(
            "success",
            "boreal-check-symbolic",
            "System Matches Blueprint Cleanly",
            Some(&format!(
                "Zero declared drift detected ({} undeclared extra app(s) on host).",
                drift.extra_apps.len()
            )),
        ));
    } else {
        container.append(&g);
    }
}

// ============================================================================
// 4. Sideload Inspector (`gtk4::FileDialog` + `present_jx_dialog`)
// ============================================================================

/// Open a native `gtk4::FileDialog` filtered to supported sideload package formats
/// and open the JX Sideload Inspector modal upon selection.
pub fn prompt_sideload_file(ctx: &Rc<AppContext>) {
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some(
        "Installable Packages (*.rpm, *.AppImage, *.flatpakref, *.flatpak, *.flatpakrepo)",
    ));
    filter.add_pattern("*.rpm");
    filter.add_pattern("*.AppImage");
    filter.add_pattern("*.appimage");
    filter.add_pattern("*.flatpakref");
    filter.add_pattern("*.flatpak");
    filter.add_pattern("*.flatpakrepo");

    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);

    let dlg = gtk4::FileDialog::builder()
        .title("Select Local Package to Inspect & Sideload")
        .filters(&filters)
        .modal(true)
        .build();

    let win = ctx.window();
    let ctx_c = Rc::clone(ctx);
    dlg.open(win.as_ref(), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res
            && let Some(path) = file.path()
        {
            match detect_sideload_kind(&path) {
                Some(kind) => open_sideload_inspector(&ctx_c, path, kind),
                None => ctx_c.toast(
                    "Unsupported package format — expected .rpm, .AppImage, .flatpakref, .flatpak, or .flatpakrepo",
                ),
            }
        }
    });
}

/// Present the JX-styled Sideload Inspector `adw::Dialog` for a specific local package path.
pub fn open_sideload_inspector(ctx: &Rc<AppContext>, path: PathBuf, kind: SideloadKind) {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Local Package")
        .to_string();

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(16)
        .margin_end(16)
        .build();

    body.append(&jx_section_overline("LOCAL PACKAGE SIDELOAD"));
    body.append(&contextual_notice_alert(
        ContextualNoticeKind::SideloadedPackage,
    ));
    if kind == SideloadKind::FlatpakRepo {
        body.append(&contextual_notice_alert(
            ContextualNoticeKind::ThirdPartyRepository,
        ));
    }

    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .css_classes(["jx-panel"])
        .build();
    let ico = gtk4::Image::builder()
        .icon_name(kind.icon_name())
        .pixel_size(40)
        .valign(gtk4::Align::Center)
        .build();
    hdr.append(&ico);
    let col = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    col.append(
        &gtk4::Label::builder()
            .label(&file_name)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["title-3"])
            .build(),
    );
    col.append(
        &gtk4::Label::builder()
            .label(format!("{} · {}", kind.label(), path.display()))
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["dim-label", "caption", "jx-mono"])
            .build(),
    );
    hdr.append(&col);
    hdr.append(&build_pill("Local Unverified", "pill-tier5", None));
    body.append(&hdr);

    // Optional User vs System scope selector for Flatpak sideload formats
    let user_scope = Rc::new(Cell::new(true));
    if matches!(
        kind,
        SideloadKind::FlatpakRef | SideloadKind::FlatpakBundle | SideloadKind::FlatpakRepo
    ) {
        let scope_group = plain_pref_group("", None);
        let sw_user = plain_switch_row(
            "Install for Current User Only (--user)",
            Some(
                "Unprivileged per-user installation (~/.local/share/flatpak). Disable for system-wide installation.",
            ),
            true,
        );
        switch_row_icon(&sw_user, "boreal-installed-symbolic");
        let scope_flag = Rc::clone(&user_scope);
        sw_user.connect_active_notify(move |sw| scope_flag.set(sw.is_active()));
        scope_group.add(&sw_user);
        body.append(&scope_group);
    }

    let details_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    let loading_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    loading_row.append(&gtk4::Spinner::builder().spinning(true).build());
    loading_row.append(&gtk4::Label::new(Some(
        "Inspecting file magic, signatures, and runtime compatibility…",
    )));
    details_box.append(&loading_row);
    body.append(&details_box);

    // Sticky Bottom Bar (Close + primary Install / Add Remote / Integrate button)
    let footer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(16)
        .margin_end(16)
        .build();

    let close_btn = gtk4::Button::builder().label("Close").build();
    let primary_label = match kind {
        SideloadKind::Rpm => "Install RPM…",
        SideloadKind::AppImage => "Integrate AppImage",
        SideloadKind::FlatpakRef => "Install Flatpak…",
        SideloadKind::FlatpakBundle => "Install Flatpak Bundle…",
        SideloadKind::FlatpakRepo => "Add Flatpak Remote…",
    };
    let primary_btn = gtk4::Button::builder()
        .label(primary_label)
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    footer.append(&close_btn);
    footer.append(&primary_btn);

    let (dialog, toast_overlay) = present_jx_dialog(
        ctx,
        &format!("Sideload — {file_name}"),
        680,
        520,
        &body,
        Some(&footer),
    );

    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }

    let path_bg = path.clone();
    let path_ui = path.clone();
    let details_weak = details_box.downgrade();
    let ctx_weak = Rc::downgrade(ctx);
    let dlg_weak = dialog.downgrade();
    let toast_weak = toast_overlay.downgrade();
    let primary_weak = primary_btn.downgrade();
    let user_scope_ui = Rc::clone(&user_scope);

    ctx.spawn_bg(
        async move { inspect_sideload_payload(&path_bg, kind).await },
        move |report| {
            let (Some(ctx), Some(box_w), Some(btn), Some(dlg), Some(to)) = (
                ctx_weak.upgrade(),
                details_weak.upgrade(),
                primary_weak.upgrade(),
                dlg_weak.upgrade(),
                toast_weak.upgrade(),
            ) else {
                return;
            };
            while let Some(ch) = box_w.first_child() {
                box_w.remove(&ch);
            }
            render_sideload_report(
                &ctx,
                &dlg,
                &to,
                &box_w,
                &btn,
                &user_scope_ui,
                &path_ui,
                &file_name,
                kind,
                report,
            );
        },
    );
}

enum SideloadReport {
    AppImage(Result<AppImageInfo, String>),
    Rpm {
        size_bytes: u64,
        signature_check: String,
        metadata_info: String,
        scripts: String,
    },
    FlatpakText {
        size_bytes: u64,
        contents: String,
    },
}

async fn inspect_sideload_payload(path: &Path, kind: SideloadKind) -> SideloadReport {
    let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    match kind {
        SideloadKind::AppImage => {
            let res = LocalAppImageBackend::new()
                .inspect_file(path)
                .await
                .map_err(|e| e.to_string());
            SideloadReport::AppImage(res)
        }
        SideloadKind::Rpm => {
            let sig = run_cmd_capture("rpm", &["-K", &path.to_string_lossy()]).await;
            let info = run_cmd_capture("rpm", &["-qp", "--info", &path.to_string_lossy()]).await;
            let scripts =
                run_cmd_capture("rpm", &["-qp", "--scripts", &path.to_string_lossy()]).await;
            SideloadReport::Rpm {
                size_bytes,
                signature_check: sig,
                metadata_info: info,
                scripts,
            }
        }
        SideloadKind::FlatpakRef | SideloadKind::FlatpakRepo | SideloadKind::FlatpakBundle => {
            let contents = if kind == SideloadKind::FlatpakBundle {
                format!("Binary Flatpak bundle ({})", format_bytes(size_bytes))
            } else {
                std::fs::read_to_string(path).unwrap_or_else(|e| format!("Unable to read: {e}"))
            };
            SideloadReport::FlatpakText {
                size_bytes,
                contents,
            }
        }
    }
}

async fn run_cmd_capture(bin: &str, args: &[&str]) -> String {
    match tokio::process::Command::new(bin).args(args).output().await {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = format!("{stdout}{stderr}").trim().to_string();
            if combined.is_empty() {
                "(none)".to_string()
            } else {
                combined
            }
        }
        Err(err) => format!("unable to run {bin}: {err}"),
    }
}

fn sanitize_flatpak_remote_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("custom-remote");
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "custom-remote".to_string()
    } else {
        trimmed.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn render_sideload_report(
    ctx: &Rc<AppContext>,
    dialog: &adw::Dialog,
    toast_overlay: &adw::ToastOverlay,
    container: &gtk4::Box,
    primary_btn: &gtk4::Button,
    user_scope: &Rc<Cell<bool>>,
    path: &Path,
    file_name: &str,
    kind: SideloadKind,
    report: SideloadReport,
) {
    match report {
        SideloadReport::AppImage(Ok(info)) => {
            let g = plain_pref_group("AppImage Binary, Magic & FUSE Inspection", None);
            {
                let r = plain_action_row(
                    "ELF Header & Payload Magic",
                    Some(&format!(
                        "ELF {} · {}-bit · AppImage Type {} · Payload: {:?} @ offset {}",
                        if info.is_elf { "Valid" } else { "INVALID" },
                        info.elf_bits,
                        info.appimage_type,
                        info.payload_kind,
                        info.payload_offset
                    )),
                );
                row_icon(&r, "boreal-package-symbolic");
                g.add(&r);
            }
            let sha_row = plain_action_row("SHA-256 Digest", Some(&info.sha256_hex));
            row_icon(&sha_row, "boreal-key-symbolic");
            sha_row.add_css_class("jx-mono");
            g.add(&sha_row);
            {
                let r = plain_action_row(
                    "Host FUSE Runtime Check",
                    Some(&format!(
                        "libfuse.so.2: {} · libfuse3: {} · Extraction required: {} (est. {} unpacked)",
                        info.fuse_support.has_fuse2,
                        info.fuse_support.has_fuse3,
                        info.requires_extraction,
                        format_bytes(info.estimated_unpacked_bytes)
                    )),
                );
                row_icon(&r, "boreal-storage-symbolic");
                g.add(&r);
            }
            container.append(&g);

            primary_btn.set_sensitive(info.is_elf);
            let ctx_i = Rc::clone(ctx);
            let to_i = toast_overlay.clone();
            let p_c = path.to_path_buf();
            let sha = info.sha256_hex.clone();
            primary_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                btn.set_label("Integrating…");
                let job = ctx_i.start_activity(format!("Integrate {}", p_c.display()), "appimage");
                let cw = Rc::downgrade(&ctx_i);
                let tw = to_i.downgrade();
                let bw = btn.downgrade();
                let p_bg = p_c.clone();
                let sha_bg = sha.clone();
                ctx_i.spawn_bg(
                    async move {
                        LocalAppImageBackend::new()
                            .integrate(
                                &p_bg,
                                &AppImageIntegrateOptions {
                                    expected_sha256: Some(sha_bg),
                                    ..Default::default()
                                },
                            )
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |res| match res {
                        Ok(m) => {
                            if let Some(b) = bw.upgrade() {
                                b.set_label("Integrated");
                            }
                            let msg = format!("Integrated AppImage {}", m.name);
                            if let Some(ctx) = cw.upgrade() {
                                ctx.finish_activity(job, true, &msg);
                                ctx.notify_tx_finished();
                            }
                            if let Some(to) = tw.upgrade() {
                                to.add_toast(plain_toast(&msg));
                            }
                        }
                        Err(err) => {
                            if let Some(b) = bw.upgrade() {
                                b.set_label("Integrate AppImage");
                                b.set_sensitive(true);
                            }
                            let msg = format!("Integration failed: {err}");
                            if let Some(ctx) = cw.upgrade() {
                                ctx.finish_activity(job, false, &err);
                            }
                            if let Some(to) = tw.upgrade() {
                                to.add_toast(plain_toast(&msg));
                            }
                        }
                    },
                );
            });
        }
        SideloadReport::AppImage(Err(err)) => {
            container.append(&jx_alert(
                "danger",
                "boreal-danger-symbolic",
                "AppImage Inspection Failed",
                Some(&err),
            ));
            primary_btn.set_sensitive(false);
        }
        SideloadReport::Rpm {
            size_bytes,
            signature_check,
            metadata_info,
            scripts,
        } => {
            let g = plain_pref_group(
                &format!("RPM Inspection ({})", format_bytes(size_bytes)),
                None,
            );
            let sig_row = plain_action_row(
                "GPG / Digest Signature Check (rpm -K)",
                Some(&signature_check),
            );
            row_icon(&sig_row, "boreal-verified-symbolic");
            sig_row.add_css_class("jx-mono");
            g.add(&sig_row);

            let info_exp = plain_expander_row("Package Metadata (rpm -qp --info)", None);
            expander_row_icon(&info_exp, "boreal-doc-symbolic");
            info_exp.add_row(
                &gtk4::Label::builder()
                    .label(&metadata_info)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(gtk4::pango::WrapMode::WordChar)
                    .selectable(true)
                    .css_classes(["boreal-code", "jx-mono"])
                    .margin_top(8)
                    .margin_bottom(8)
                    .margin_start(12)
                    .margin_end(12)
                    .build(),
            );
            g.add(&info_exp);

            let scripts_exp = plain_expander_row(
                "Inspect Raw %pre / %post Root Scripts (rpm -qp --scripts)",
                Some("RPM install scripts run as root — review carefully before approving."),
            );
            expander_row_icon(&scripts_exp, "boreal-key-symbolic");
            scripts_exp.add_row(
                &gtk4::Label::builder()
                    .label(&scripts)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(gtk4::pango::WrapMode::WordChar)
                    .selectable(true)
                    .css_classes(["boreal-code", "jx-mono"])
                    .margin_top(8)
                    .margin_bottom(8)
                    .margin_start(12)
                    .margin_end(12)
                    .build(),
            );
            g.add(&scripts_exp);
            container.append(&g);

            // Real actionable Install RPM button -> launches Pre-Commit Transaction Dialog!
            primary_btn.set_sensitive(true);
            let ctx_i = Rc::clone(ctx);
            let dlg_i = dialog.clone();
            let path_str = path.to_string_lossy().to_string();
            let fname = file_name.to_string();
            primary_btn.connect_clicked(move |_| {
                dlg_i.close();
                let spec = TxPreviewSpec {
                    title: format!("Install Local RPM — {fname}"),
                    subtitle: format!("Local sideload package: {path_str}"),
                    action: TxActionKind::RpmInstall {
                        targets: vec![path_str.clone()],
                        allow_replace: false,
                    },
                    items: vec![TxDiffItem {
                        section: TxDiffSection::Installing,
                        name: fname.clone(),
                        detail: format!("Local RPM · {}", format_bytes(size_bytes)),
                        download_bytes: 0,
                        disk_delta_bytes: size_bytes as i64,
                    }],
                    total_download_bytes: 0,
                    net_disk_delta_bytes: size_bytes as i64,
                    supports_recommends_toggle: true,
                    initial_include_recommends: true,
                    primary_button_label: "Install RPM".to_string(),
                    destructive: false,
                };
                open_tx_dialog(&ctx_i, spec);
            });
        }
        SideloadReport::FlatpakText {
            size_bytes,
            contents,
        } => {
            let g = plain_pref_group(
                &format!("{} ({})", kind.label(), format_bytes(size_bytes)),
                None,
            );
            let lbl = gtk4::Label::builder()
                .label(&contents)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(["boreal-code", "jx-mono"])
                .margin_top(8)
                .margin_bottom(8)
                .margin_start(12)
                .margin_end(12)
                .build();
            g.add(&lbl);
            container.append(&g);

            // Real actionable Install / Add Remote button for .flatpakref, .flatpak, .flatpakrepo!
            primary_btn.set_sensitive(true);
            let ctx_i = Rc::clone(ctx);
            let dlg_i = dialog.clone();
            let scope_flag = Rc::clone(user_scope);
            let p_c = path.to_path_buf();
            let fname = file_name.to_string();
            primary_btn.connect_clicked(move |_| {
                dlg_i.close();
                let scope = if scope_flag.get() {
                    InstallScope::User
                } else {
                    InstallScope::System
                };
                let spec = match kind {
                    SideloadKind::FlatpakRepo => {
                        let remote_name = sanitize_flatpak_remote_name(&p_c);
                        TxPreviewSpec {
                            title: format!("Add Flatpak Remote — {remote_name}"),
                            subtitle: format!("Add remote repository from {}", p_c.display()),
                            action: TxActionKind::FlatpakAddRemote {
                                display_name: fname.clone(),
                                remote_name: remote_name.clone(),
                                path: p_c.clone(),
                                scope,
                            },
                            items: vec![TxDiffItem {
                                section: TxDiffSection::Installing,
                                name: remote_name,
                                detail: format!("Flatpak remote ({})", scope.as_str()),
                                download_bytes: 0,
                                disk_delta_bytes: 0,
                            }],
                            total_download_bytes: 0,
                            net_disk_delta_bytes: 0,
                            supports_recommends_toggle: false,
                            initial_include_recommends: false,
                            primary_button_label: "Add Remote".to_string(),
                            destructive: false,
                        }
                    }
                    SideloadKind::FlatpakBundle | SideloadKind::FlatpakRef => {
                        let is_bundle = kind == SideloadKind::FlatpakBundle;
                        TxPreviewSpec {
                            title: format!("Install Flatpak — {fname}"),
                            subtitle: format!("Local sideload from {}", p_c.display()),
                            action: TxActionKind::FlatpakInstallFile {
                                display_name: fname.clone(),
                                path: p_c.clone(),
                                is_bundle,
                                scope,
                            },
                            items: vec![TxDiffItem {
                                section: TxDiffSection::Installing,
                                name: fname.clone(),
                                detail: format!("{} ({})", kind.label(), scope.as_str()),
                                download_bytes: 0,
                                disk_delta_bytes: size_bytes as i64,
                            }],
                            total_download_bytes: 0,
                            net_disk_delta_bytes: size_bytes as i64,
                            supports_recommends_toggle: false,
                            initial_include_recommends: false,
                            primary_button_label: "Install Flatpak".to_string(),
                            destructive: false,
                        }
                    }
                    _ => return,
                };
                open_tx_dialog(&ctx_i, spec);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_flatpak_remote_names_from_file_paths() {
        assert_eq!(
            sanitize_flatpak_remote_name(Path::new("/tmp/Flathub Beta.flatpakrepo")),
            "flathub-beta"
        );
        assert_eq!(
            sanitize_flatpak_remote_name(Path::new("/tmp/flathub.flatpakrepo")),
            "flathub"
        );
        assert_eq!(
            sanitize_flatpak_remote_name(Path::new("/tmp/---.flatpakrepo")),
            "custom-remote"
        );
    }
}
