//! Power & Developer Views:
//! 1. **CLI & Dev Tools** — searching `/usr/bin/*` binaries & 164 curated CLI tools with copyable
//!    command examples + Atomic Homebrew/Distrobox guidance (`DevToolsBackend`).
//! 2. **History & Recovery** — `Dnf5Backend::list_history_entries` + `StateDb::list_transactions`
//!    + `StateDb::list_auto_masks`.
//! 3. **Workstation Blueprints** — `Export Current System` + `Load & Audit Drift` diff table (`serde-saphyr`).
//! 4. **Sideload Inspector** — `gtk4::FileDialog` for `.rpm`/`.flatpak*`/`.AppImage` showing
//!    signature, ELF/SquashFS/DwarFS magic, and FUSE2/FUSE3 extraction inspection!

use crate::daemon_client::DaemonClient;
use crate::perf::{SideloadKind, detect_sideload_kind};
use crate::state::{AppContext, format_bytes, format_timestamp_short};
use crate::views::detail::open_app_detail;
use crate::views::tx_dialog::{
    TxActionKind, TxDiffItem, TxDiffSection, TxPreviewSpec, open_tx_dialog,
};
use crate::views::widgets::build_pill;
use boreal_backends::{
    AppImageBackend, AppImageInfo, AppImageIntegrateOptions, DevEnvironment, DevToolBackend,
    DevToolsBackend, Dnf5Backend, FlatpakBackend, HistoryEntry, LocalAppImageBackend,
    TransactionBackend,
};
use boreal_core::{
    AutoMaskRecord, Blueprint, BlueprintApp, BlueprintAppImage, BlueprintCliTool, BlueprintDrift,
    BlueprintOrigin, BlueprintPermissions, BlueprintProfile, HostMode, LiveAppState,
    LiveSystemState, SearchFilters, StateDb, TxRecord, audit_drift, from_yaml, to_yaml,
    validate_blueprint,
};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

// ============================================================================
// 1. CLI & Dev Tools View
// ============================================================================

pub fn build_cli_dev_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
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
    title_col.append(
        &gtk4::Label::builder()
            .label("CLI & Developer Tools")
            .xalign(0.0)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label(format!(
                "Search /usr/bin/* binaries & {} curated CLI tools with copyable command examples.",
                ctx.cli_overlay().len()
            ))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    hdr.append(&title_col);

    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Search CLI tools or binaries (rg, fd, bat, jq)…")
        .width_chars(30)
        .valign(gtk4::Align::Center)
        .build();
    hdr.append(&search);
    outer.append(&hdr);

    // Atomic Homebrew / Distrobox Guidance Card
    let is_atomic = ctx
        .host_profile
        .borrow()
        .as_ref()
        .is_some_and(|h| h.mode != HostMode::MutableFedora);
    let guidance_banner = adw::Banner::builder()
        .title(if is_atomic {
            "Fedora Atomic host detected: install CLI tools via Homebrew or Distrobox for instant updates with zero OS reboot layering."
        } else {
            "Tip: CLI tools support both native Fedora RPMs and unprivileged Homebrew / Distrobox / mise dev environments."
        })
        .revealed(true)
        .build();
    outer.append(&guidance_banner);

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
                    let g = adw::PreferencesGroup::builder()
                        .title(gtk4::glib::markup_escape_text(
                            "Detected Local Dev Environments",
                        ))
                        .build();
                    for e in envs {
                        let r = adw::ActionRow::builder()
                            .use_markup(false)
                            .title(format!("{} ({})", e.name, e.kind))
                            .subtitle(format!("{} · {}", e.status, e.image_or_path))
                            .build();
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
        .spacing(10)
        .build();
    outer.append(&results_box);

    let render_cli: Rc<dyn Fn(&str)> = {
        let ctx = Rc::clone(ctx);
        let results_box = results_box.clone();

        Rc::new(move |raw_q: &str| {
            while let Some(ch) = results_box.first_child() {
                results_box.remove(&ch);
            }
            let q = raw_q.trim().to_ascii_lowercase();

            // 1. Curated 164-tool CLI overlay matches
            let overlay = ctx.cli_overlay();
            let curated_matches: Vec<_> = overlay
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
                .take(40)
                .collect();

            let g = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(&format!(
                    "Curated CLI & TUI Tools ({})",
                    curated_matches.len()
                )))
                .build();

            for entry in curated_matches {
                let bins = if entry.binaries.is_empty() {
                    entry.rpm.clone()
                } else {
                    entry.binaries.join(", ")
                };
                let mut sub = format!("rpm: {} · bin: {bins} — {}", entry.rpm, entry.summary);
                if let Some(ref brew) = entry.homebrew {
                    sub.push_str(&format!(" · brew: {brew}"));
                }
                let row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title(&entry.name)
                    .subtitle(&sub)
                    .activatable(true)
                    .build();

                if let Some(ref ex) = entry.example {
                    let ex_btn = gtk4::Button::builder()
                        .label("Copy Example")
                        .tooltip_text(ex)
                        .valign(gtk4::Align::Center)
                        .css_classes(["flat", "caption"])
                        .build();
                    let ex_text = ex.clone();
                    let ctx_c = Rc::clone(&ctx);
                    ex_btn.connect_clicked(move |btn| {
                        btn.clipboard().set_text(&ex_text);
                        ctx_c.toast(&format!("Copied: {ex_text}"));
                    });
                    row.add_suffix(&ex_btn);
                }

                let ctx_o = Rc::clone(&ctx);
                let cid = format!("cli:{}", entry.rpm);
                row.connect_activated(move |_| open_app_detail(&ctx_o, &cid));
                g.add(&row);
            }
            results_box.append(&g);

            // 2. Also query CatalogDb `/usr/bin/*` CLI tools in background when user types a query
            if !q.is_empty() {
                let gen_id = ctx.search_debounce.bump(&q);
                let rx = ctx.search_client().query(
                    gen_id,
                    q.clone(),
                    SearchFilters {
                        cli_only: true,
                        limit: 25,
                        ..SearchFilters::default()
                    },
                );
                let rb_weak = results_box.downgrade();
                let ctx_weak = Rc::downgrade(&ctx);
                glib::MainContext::default().spawn_local(async move {
                    let Ok((_, Ok(hits))) = rx.await else {
                        return;
                    };
                    let (Some(rb), Some(ctx)) = (rb_weak.upgrade(), ctx_weak.upgrade()) else {
                        return;
                    };
                    if hits.is_empty() {
                        return;
                    }
                    let cg = adw::PreferencesGroup::builder()
                        .title(gtk4::glib::markup_escape_text(&format!(
                            "Catalog /usr/bin/* Matches ({})",
                            hits.len()
                        )))
                        .build();
                    for h in hits {
                        let sub = match &h.matched_binary {
                            Some(b) => format!("bin: {b} — {}", h.summary),
                            None => h.summary.clone(),
                        };
                        let r = adw::ActionRow::builder()
                            .use_markup(false)
                            .title(&h.display_name)
                            .subtitle(&sub)
                            .activatable(true)
                            .build();
                        let ctx_d = Rc::clone(&ctx);
                        let id = h.canonical_id.clone();
                        r.connect_activated(move |_| open_app_detail(&ctx_d, &id));
                        cg.add(&r);
                    }
                    rb.append(&cg);
                });
            }
        })
    };

    render_cli("");
    {
        let render = Rc::clone(&render_cli);
        search.connect_search_changed(move |entry| render(&entry.text()));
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
        .spacing(16)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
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
    title_col.append(
        &gtk4::Label::builder()
            .label("History & Recovery Timeline")
            .xalign(0.0)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label("Live DNF5 transaction history, crash-recoverable Boreal journal, and tracked Flatpak auto-masks.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    hdr.append(&title_col);

    let reload_btn = gtk4::Button::builder()
        .label("Refresh")
        .icon_name("view-refresh-symbolic")
        .valign(gtk4::Align::Center)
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

    // Boreal Durable Transaction Journal (`state.db::tx_journal`)
    let tx_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text(&format!(
            "Boreal Durable Transaction Journal ({})",
            snap.tx_records.len()
        )))
        .build();
    if snap.tx_records.is_empty() {
        tx_group.add(
            &adw::ActionRow::builder().use_markup(false)
                .title("No Boreal transactions recorded in state.db yet")
                .subtitle("Queued installs, updates, and migrations persist here for SIGKILL crash recovery.")
                .build(),
        );
    } else {
        for tx in &snap.tx_records {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(format!("{} · {} ({})", tx.operation, tx.backend, tx.tx_id))
                .subtitle(format!(
                    "{} · targets: {}",
                    format_timestamp_short(tx.created_at),
                    tx.targets_json
                ))
                .build();
            let css = match tx.state {
                boreal_core::TxState::Committed => "pill-safe",
                boreal_core::TxState::Failed => "pill-danger",
                boreal_core::TxState::InterruptedRecoverable => "pill-warn",
                _ => "pill-accent",
            };
            row.add_suffix(&build_pill(tx.state.as_str(), css, None));
            tx_group.add(&row);
        }
    }
    body.append(&tx_group);

    // Tracked Flatpak Auto-Masks (`state.db::auto_masks`)
    if !snap.auto_masks.is_empty() {
        let mask_group = adw::PreferencesGroup::builder()
            .title(gtk4::glib::markup_escape_text(
                "Tracked Flatpak Rollback Auto-Masks",
            ))
            .build();
        for m in &snap.auto_masks {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&m.app_id)
                .subtitle(format!(
                    "Pinned commit: {} · Blocked version: {}",
                    &m.pinned_commit[..12.min(m.pinned_commit.len())],
                    m.blocked_version
                ))
                .build();
            let unmask_btn = gtk4::Button::builder()
                .label("Unmask")
                .valign(gtk4::Align::Center)
                .build();
            let ctx_u = Rc::clone(ctx);
            let backend_id = m.backend_id.clone();
            let app_id = m.app_id.clone();
            unmask_btn.connect_clicked(move |btn| {
                if let Ok(db) = StateDb::open(&ctx_u.paths) {
                    let _ = db.remove_auto_mask(&backend_id, &app_id);
                    btn.set_sensitive(false);
                    ctx_u.toast(&format!("Removed auto-mask for {app_id}"));
                }
            });
            row.add_suffix(&unmask_btn);
            mask_group.add(&row);
        }
        body.append(&mask_group);
    }

    // Live DNF5 History Entries
    let dnf_group = adw::PreferencesGroup::builder()
        .title(gtk4::glib::markup_escape_text(&format!(
            "DNF5 System Transaction History ({})",
            snap.dnf_entries.len()
        )))
        .build();
    if let Some(ref err) = snap.dnf_err {
        dnf_group.add(
            &adw::ActionRow::builder()
                .use_markup(false)
                .title("DNF5 history unavailable")
                .subtitle(err)
                .build(),
        );
    } else if snap.dnf_entries.is_empty() {
        dnf_group.add(
            &adw::ActionRow::builder()
                .use_markup(false)
                .title("No DNF5 history entries returned")
                .build(),
        );
    } else {
        for entry in &snap.dnf_entries {
            let exp = adw::ExpanderRow::builder()
                .use_markup(false)
                .title(format!(
                    "#{} · {}",
                    entry.id,
                    if entry.description.is_empty() {
                        "DNF5 transaction"
                    } else {
                        &entry.description
                    }
                ))
                .subtitle(format!(
                    "{} · {} package change(s) · status: {}",
                    format_timestamp_short(entry.start_time),
                    entry.changes.len(),
                    entry.status
                ))
                .build();

            let undo_btn = gtk4::Button::builder()
                .label("Check Undo")
                .valign(gtk4::Align::Center)
                .css_classes(["flat", "caption"])
                .build();
            let ctx_u = Rc::clone(ctx);
            let hid = entry.id;
            undo_btn.connect_clicked(move |_| {
                let cw = Rc::downgrade(&ctx_u);
                ctx_u.spawn_bg(
                    async move {
                        Dnf5Backend::new()
                            .plan_undo(hid)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |res| {
                        if let Some(ctx) = cw.upgrade() {
                            match res {
                                Ok(plan) => ctx.toast(&format!(
                                    "History #{hid} undo: {:?} — {}",
                                    plan.feasibility, plan.summary
                                )),
                                Err(err) => ctx.toast(&format!("Undo check failed: {err}")),
                            }
                        }
                    },
                );
            });
            exp.add_suffix(&undo_btn);

            for ch in entry.changes.iter().take(15) {
                exp.add_row(
                    &adw::ActionRow::builder()
                        .use_markup(false)
                        .title(format!("{} {}", ch.action, ch.name))
                        .subtitle(format!("{} ({})", ch.evr, ch.arch))
                        .build(),
                );
            }
            dnf_group.add(&exp);
        }
    }
    body.append(&dnf_group);
}

// ============================================================================
// 3. Workstation Blueprints View (`Export Current System` + `Load & Audit Drift`)
// ============================================================================

pub fn build_blueprints_page(ctx: &Rc<AppContext>) -> gtk4::ScrolledWindow {
    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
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
    title_col.append(
        &gtk4::Label::builder()
            .label("Workstation Blueprints")
            .xalign(0.0)
            .css_classes(["title-1"])
            .build(),
    );
    title_col.append(
        &gtk4::Label::builder()
            .label("Deterministic YAML workstation snapshots (serde-saphyr) with security validation and live drift auditing.")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    hdr.append(&title_col);

    let export_btn = gtk4::Button::builder()
        .label("Export Current System")
        .css_classes(["suggested-action"])
        .valign(gtk4::Align::Center)
        .build();
    let load_btn = gtk4::Button::builder()
        .label("Load & Audit Drift…")
        .valign(gtk4::Align::Center)
        .build();
    hdr.append(&load_btn);
    hdr.append(&export_btn);
    outer.append(&hdr);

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
        .css_classes(["suggested-action"])
        .build();
    let apply_bp_btn = gtk4::Button::builder()
        .label("Apply Blueprint…")
        .tooltip_text("Preview Pre-Commit Transaction Diff and apply missing apps & CLI tools")
        .build();
    let copy_yaml_btn = gtk4::Button::builder().label("Copy YAML").build();
    let save_yaml_btn = gtk4::Button::builder().label("Save YAML…").build();
    editor_actions.append(&audit_buf_btn);
    editor_actions.append(&apply_bp_btn);
    editor_actions.append(&copy_yaml_btn);
    editor_actions.append(&save_yaml_btn);
    outer.append(&editor_actions);

    let loaded_bp_path: Rc<std::cell::RefCell<Option<String>>> =
        Rc::new(std::cell::RefCell::new(None));

    let drift_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    outer.append(&drift_box);

    // Export Current System handler
    {
        let ctx_e = Rc::clone(ctx);
        let buf = yaml_buf.clone();
        export_btn.connect_clicked(move |_| {
            let bp = build_live_blueprint(&ctx_e);
            match to_yaml(&bp) {
                Ok(yaml) => {
                    buf.set_text(&yaml);
                    ctx_e.toast(&format!(
                        "Exported {} apps & {} repos to deterministic YAML",
                        bp.apps.len(),
                        bp.repositories.len()
                    ));
                }
                Err(err) => ctx_e.toast(&format!("Export failed: {err}")),
            }
        });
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
        save_yaml_btn.connect_clicked(move |_| {
            let dlg = gtk4::FileDialog::builder()
                .title("Save Workstation Blueprint")
                .initial_name("boreal-blueprint.yaml")
                .modal(true)
                .build();
            let win = ctx_s.window.borrow().clone();
            let buf_c = buf.clone();
            let ctx_done = Rc::clone(&ctx_s);
            dlg.save(win.as_ref(), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    let text = buf_c.text(&buf_c.start_iter(), &buf_c.end_iter(), false);
                    match std::fs::write(&path, text.as_bytes()) {
                        Ok(()) => ctx_done.toast(&format!("Saved {}", path.display())),
                        Err(err) => ctx_done.toast(&format!("Save failed: {err}")),
                    }
                }
            });
        });
    }

    // Audit current YAML text buffer against LiveSystemState
    let run_audit: Rc<dyn Fn(&str)> = {
        let ctx_a = Rc::clone(ctx);
        let drift_box = drift_box.clone();
        let bp_path_a = Rc::clone(&loaded_bp_path);
        Rc::new(move |yaml_str: &str| {
            while let Some(ch) = drift_box.first_child() {
                drift_box.remove(&ch);
            }
            let bp = match from_yaml(yaml_str) {
                Ok(b) => b,
                Err(err) => {
                    drift_box.append(&build_pill(
                        &format!("YAML Parse Error: {err}"),
                        "pill-danger",
                        None,
                    ));
                    return;
                }
            };
            let warnings = match validate_blueprint(&bp, BlueprintOrigin::LocalFile) {
                Ok(w) => w,
                Err(err) => {
                    drift_box.append(&build_pill(
                        &format!("Validation Error: {err}"),
                        "pill-danger",
                        None,
                    ));
                    return;
                }
            };
            let live = collect_live_system_state(&ctx_a);
            let drift = audit_drift(&bp, &live);
            render_drift_table(
                &ctx_a,
                &drift_box,
                &bp.name,
                bp_path_a.borrow().clone(),
                &drift,
                &warnings,
            );
        })
    };

    {
        let ctx_ap = Rc::clone(ctx);
        let buf = yaml_buf.clone();
        let bp_path_ref = Rc::clone(&loaded_bp_path);
        apply_bp_btn.connect_clicked(move |_| {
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
            let live = collect_live_system_state(&ctx_ap);
            let drift = audit_drift(&bp, &live);
            open_blueprint_apply_dialog(&ctx_ap, &bp.name, bp_path_ref.borrow().clone(), drift);
        });
    }

    {
        let buf = yaml_buf.clone();
        let audit = Rc::clone(&run_audit);
        audit_buf_btn.connect_clicked(move |_| {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            audit(&text);
        });
    }

    // Load YAML from disk via gtk4::FileDialog + audit immediately
    {
        let ctx_l = Rc::clone(ctx);
        let buf = yaml_buf.clone();
        let audit = Rc::clone(&run_audit);
        let loaded_bp_path = Rc::clone(&loaded_bp_path);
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
            let win = ctx_l.window.borrow().clone();
            let ctx_done = Rc::clone(&ctx_l);
            let buf_c = buf.clone();
            let audit_c = Rc::clone(&audit);
            let bp_path_c = Rc::clone(&loaded_bp_path);
            dlg.open(win.as_ref(), None::<&gio::Cancellable>, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    match std::fs::read_to_string(&path) {
                        Ok(content) => {
                            *bp_path_c.borrow_mut() = Some(path.display().to_string());
                            buf_c.set_text(&content);
                            audit_c(&content);
                            ctx_done.toast(&format!("Audited {}", path.display()));
                        }
                        Err(err) => ctx_done.toast(&format!("Read failed: {err}")),
                    }
                }
            });
        });
    }

    // Pre-populate with a clean snapshot of the current system so the page is immediately rich
    if let Ok(initial_yaml) = to_yaml(&build_live_blueprint(ctx)) {
        yaml_buf.set_text(&initial_yaml);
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

fn build_live_blueprint(ctx: &Rc<AppContext>) -> Blueprint {
    let mut repos = BTreeMap::new();
    let fp = FlatpakBackend::new();
    if let Ok(fp_remotes) = fp.list_remotes_sync() {
        for r in fp_remotes {
            repos.insert(r.id, r.enabled);
        }
    }
    for r in Dnf5Backend::scan_repo_files() {
        if r.enabled {
            repos.insert(r.id, true);
        }
    }

    let mut apps = Vec::new();
    if let Ok(refs) = fp.list_installed_refs(false) {
        for r in refs {
            apps.push(BlueprintApp {
                id: r.app_id,
                source: r.origin,
                scope: Some(r.scope.as_str().to_string()),
                verify_tier_min: Some(3),
                pin_commit: None,
                permissions: BlueprintPermissions::default(),
                addons: Vec::new(),
            });
        }
    }

    let mut cli_tools = Vec::new();
    if let Some(db) = ctx.catalog.borrow().as_ref()
        && let Ok(installed) = db.list_installed_apps()
    {
        for a in installed.into_iter().take(40) {
            if matches!(
                a.app_kind,
                boreal_core::AppKind::CliCurated | boreal_core::AppKind::CliTool
            ) {
                let name = a
                    .canonical_id
                    .strip_prefix("cli:")
                    .unwrap_or(&a.canonical_id)
                    .to_string();
                cli_tools.push(BlueprintCliTool {
                    name,
                    atomic_backend: Some("homebrew".to_string()),
                });
            }
        }
    }

    let appimages: Vec<BlueprintAppImage> = Vec::new();

    Blueprint {
        schema_version: 1,
        name: "My Fedora Workstation".to_string(),
        profile: BlueprintProfile {
            os_mode: "auto".to_string(),
            soak_days_non_security: 0,
            apply_security_cves_immediately: true,
            prefer_wayland_native: true,
        },
        repositories: repos,
        apps,
        cli_tools,
        appimages,
    }
}

fn collect_live_system_state(ctx: &Rc<AppContext>) -> LiveSystemState {
    let mut live = LiveSystemState::default();
    let fp = FlatpakBackend::new();
    if let Ok(remotes) = fp.list_remotes_sync() {
        for r in remotes {
            live.enabled_repos.insert(r.id, r.enabled);
        }
    }
    for r in Dnf5Backend::scan_repo_files() {
        live.enabled_repos.insert(r.id, r.enabled);
    }
    if let Ok(refs) = fp.list_installed_refs(false) {
        for r in refs {
            live.installed_apps.insert(
                r.app_id.clone(),
                LiveAppState {
                    canonical_id: r.app_id,
                    source: r.origin,
                    scope: Some(r.scope.as_str().to_string()),
                    trust_tier: None,
                    installed_commit: Some(r.commit),
                    permissions: BlueprintPermissions::default(),
                    addons: Vec::new(),
                },
            );
        }
    }
    if let Some(db) = ctx.catalog.borrow().as_ref()
        && let Ok(installed) = db.list_installed_apps()
    {
        for a in installed {
            if let Some(cli) = a.canonical_id.strip_prefix("cli:") {
                live.installed_cli_tools.insert(cli.to_string());
            }
        }
    }
    live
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
                "Flatpak source: {} ({})",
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
    for cli in &drift.missing_cli_tools {
        items.push(TxDiffItem {
            section: TxDiffSection::Installing,
            name: cli.name.clone(),
            detail: format!(
                "CLI tool via {}",
                cli.atomic_backend.as_deref().unwrap_or("homebrew")
            ),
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
        supports_recommends_toggle: true,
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
        .spacing(10)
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

    let g = adw::PreferencesGroup::new();

    for w in validation_warnings
        .iter()
        .chain(drift.security_warnings.iter())
    {
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title("Security Policy Warning")
            .subtitle(w)
            .build();
        r.add_suffix(&build_pill("Warning", "pill-danger", None));
        g.add(&r);
    }
    for app in &drift.missing_apps {
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(format!("+ Missing App: {}", app.id))
            .subtitle(format!("Desired source: {}", app.source))
            .build();
        r.add_suffix(&build_pill("Install", "pill-accent", None));
        g.add(&r);
    }
    for sm in &drift.source_mismatches {
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(format!("⇄ Source Mismatch: {}", sm.app_id))
            .subtitle(format!(
                "Live: {} -> Desired: {}",
                sm.live_source, sm.desired_source
            ))
            .build();
        r.add_suffix(&build_pill("Migrate", "pill-warn", None));
        g.add(&r);
    }
    for cli in &drift.missing_cli_tools {
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(format!("+ Missing CLI Tool: {}", cli.name))
            .subtitle(format!(
                "Atomic backend: {}",
                cli.atomic_backend.as_deref().unwrap_or("default")
            ))
            .build();
        r.add_suffix(&build_pill("CLI", "pill-accent", None));
        g.add(&r);
    }
    for img in &drift.missing_appimages {
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(format!("+ Missing AppImage: {}", img.name))
            .subtitle(&img.source)
            .build();
        r.add_suffix(&build_pill("AppImage", "pill-warn", None));
        g.add(&r);
    }
    for pd in &drift.permission_drift {
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(format!("Permission Drift: {}", pd.app_id))
            .subtitle(format!(
                "Missing FS: {:?} · Extra FS: {:?} · Missing Sockets: {:?}",
                pd.missing_filesystems, pd.extra_filesystems, pd.missing_sockets
            ))
            .build();
        r.add_suffix(&build_pill("Perms", "pill-warn", None));
        g.add(&r);
    }
    for rd in &drift.repo_drift {
        let r = adw::ActionRow::builder()
            .use_markup(false)
            .title(format!("Repo Drift: {}", rd.repo_id))
            .subtitle(format!(
                "Live: {:?} -> Desired enabled: {}",
                rd.live_enabled, rd.desired_enabled
            ))
            .build();
        r.add_suffix(&build_pill("Repo", "pill-warn", None));
        g.add(&r);
    }
    if drift.is_converged() && validation_warnings.is_empty() && drift.security_warnings.is_empty()
    {
        g.add(
            &adw::ActionRow::builder()
                .use_markup(false)
                .title("System matches blueprint cleanly")
                .subtitle(format!(
                    "{} undeclared extra app(s) on host.",
                    drift.extra_apps.len()
                ))
                .build(),
        );
    }

    container.append(&g);
}

// ============================================================================
// 4. Sideload Inspector (`gtk4::FileDialog` + `.rpm`/`.flatpak*`/`.AppImage`)
// ============================================================================

/// Open a native `gtk4::FileDialog` filtered to supported sideload package formats
/// and push the Sideload Inspector page upon selection.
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

    let win = ctx.window.borrow().clone();
    let ctx_c = Rc::clone(ctx);
    dlg.open(win.as_ref(), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res
            && let Some(path) = file.path()
        {
            let kind = detect_sideload_kind(&path).unwrap_or(SideloadKind::Rpm);
            open_sideload_inspector(&ctx_c, path, kind);
        }
    });
}

/// Push the Sideload Inspector page for a specific local package path.
pub fn open_sideload_inspector(ctx: &Rc<AppContext>, path: PathBuf, kind: SideloadKind) {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Local Package")
        .to_string();

    let outer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(16)
        .margin_top(18)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();

    let banner = adw::Banner::builder()
        .title("Tier 5 Local Sideload — inspect cryptographic signatures, scripts, and FUSE/sandbox requirements before installing.")
        .revealed(true)
        .build();
    outer.append(&banner);

    let hdr = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .css_classes(["boreal-section-card"])
        .build();
    let ico = gtk4::Image::builder()
        .icon_name(kind.icon_name())
        .pixel_size(48)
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
            .css_classes(["title-2"])
            .build(),
    );
    col.append(
        &gtk4::Label::builder()
            .label(format!("{} · {}", kind.label(), path.display()))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    hdr.append(&col);
    hdr.append(&build_pill("Tier 5 · Local Sideload", "pill-tier5", None));
    outer.append(&hdr);

    let details_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .build();
    details_box.append(&gtk4::Label::new(Some(
        "Inspecting file magic, signatures, and runtime compatibility…",
    )));
    outer.append(&details_box);

    let path_bg = path.clone();
    let path_ui = path.clone();
    let details_weak = details_box.downgrade();
    let ctx_weak = Rc::downgrade(ctx);

    ctx.spawn_bg(
        async move { inspect_sideload_payload(&path_bg, kind).await },
        move |report| {
            let (Some(ctx), Some(box_w)) = (ctx_weak.upgrade(), details_weak.upgrade()) else {
                return;
            };
            while let Some(ch) = box_w.first_child() {
                box_w.remove(&ch);
            }
            render_sideload_report(&ctx, &box_w, &path_ui, kind, report);
        },
    );

    let clamp = adw::Clamp::builder()
        .maximum_size(1000)
        .child(&outer)
        .build();
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&clamp)
        .build();

    let page = adw::NavigationPage::builder()
        .title(format!("Sideload — {file_name}"))
        .tag(format!("sideload:{}", path.display()))
        .child(&scrolled)
        .build();
    ctx.nav_view.push(&page);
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

fn render_sideload_report(
    ctx: &Rc<AppContext>,
    container: &gtk4::Box,
    path: &Path,
    kind: SideloadKind,
    report: SideloadReport,
) {
    match report {
        SideloadReport::AppImage(Ok(info)) => {
            let g = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(
                    "AppImage Binary, Magic & FUSE Inspection",
                ))
                .build();
            g.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title("ELF Header & Payload Magic")
                    .subtitle(format!(
                        "ELF {} · {}-bit · AppImage Type {} · Payload: {:?} @ offset {}",
                        if info.is_elf { "Valid" } else { "INVALID" },
                        info.elf_bits,
                        info.appimage_type,
                        info.payload_kind,
                        info.payload_offset
                    ))
                    .build(),
            );
            g.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title("SHA-256 Digest")
                    .subtitle(&info.sha256_hex)
                    .build(),
            );
            g.add(
                &adw::ActionRow::builder().use_markup(false)
                    .title("Host FUSE Runtime Check")
                    .subtitle(format!(
                        "libfuse.so.2: {} · libfuse3: {} · Extraction required: {} (est. {} unpacked)",
                        info.fuse_support.has_fuse2,
                        info.fuse_support.has_fuse3,
                        info.requires_extraction,
                        format_bytes(info.estimated_unpacked_bytes)
                    ))
                    .build(),
            );
            container.append(&g);

            let btn = gtk4::Button::builder()
                .label("Integrate AppImage into Boreal")
                .halign(gtk4::Align::Start)
                .css_classes(["suggested-action", "pill"])
                .sensitive(info.is_elf)
                .build();
            let ctx_i = Rc::clone(ctx);
            let p_c = path.to_path_buf();
            let sha = info.sha256_hex.clone();
            btn.connect_clicked(move |_| {
                let job = ctx_i.start_activity(format!("Integrate {}", p_c.display()), "appimage");
                let cw = Rc::downgrade(&ctx_i);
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
                    move |res| {
                        if let Some(ctx) = cw.upgrade() {
                            match res {
                                Ok(m) => {
                                    ctx.finish_activity(
                                        job,
                                        true,
                                        &format!("Integrated {}", m.name),
                                    );
                                    ctx.toast(&format!("Integrated AppImage {}", m.name));
                                }
                                Err(err) => {
                                    ctx.finish_activity(job, false, &err);
                                    ctx.toast(&format!("Integration failed: {err}"));
                                }
                            }
                        }
                    },
                );
            });
            container.append(&btn);
        }
        SideloadReport::AppImage(Err(err)) => {
            container.append(&build_pill(
                &format!("AppImage inspection failed: {err}"),
                "pill-danger",
                None,
            ));
        }
        SideloadReport::Rpm {
            size_bytes,
            signature_check,
            metadata_info,
            scripts,
        } => {
            let g = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(&format!(
                    "RPM Inspection ({})",
                    format_bytes(size_bytes)
                )))
                .build();
            g.add(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title("GPG / Digest Signature Check (rpm -K)")
                    .subtitle(&signature_check)
                    .build(),
            );
            let info_exp = adw::ExpanderRow::builder()
                .use_markup(false)
                .title("Package Metadata (rpm -qp --info)")
                .build();
            info_exp.add_row(
                &gtk4::Label::builder()
                    .label(&metadata_info)
                    .xalign(0.0)
                    .selectable(true)
                    .css_classes(["boreal-code", "caption"])
                    .margin_top(6)
                    .margin_bottom(6)
                    .margin_start(10)
                    .margin_end(10)
                    .build(),
            );
            g.add(&info_exp);

            let scripts_exp = adw::ExpanderRow::builder()
                .use_markup(false)
                .title("Inspect Raw %pre / %post Root Scripts (rpm -qp --scripts)")
                .subtitle("RPM install scripts run as root — review carefully before approving.")
                .build();
            scripts_exp.add_row(
                &gtk4::Label::builder()
                    .label(&scripts)
                    .xalign(0.0)
                    .selectable(true)
                    .css_classes(["boreal-code", "caption"])
                    .margin_top(6)
                    .margin_bottom(6)
                    .margin_start(10)
                    .margin_end(10)
                    .build(),
            );
            g.add(&scripts_exp);
            container.append(&g);
        }
        SideloadReport::FlatpakText {
            size_bytes,
            contents,
        } => {
            let g = adw::PreferencesGroup::builder()
                .title(gtk4::glib::markup_escape_text(&format!(
                    "{} ({})",
                    kind.label(),
                    format_bytes(size_bytes)
                )))
                .build();
            let lbl = gtk4::Label::builder()
                .label(&contents)
                .xalign(0.0)
                .wrap(true)
                .selectable(true)
                .css_classes(["boreal-code", "caption"])
                .margin_top(8)
                .margin_bottom(8)
                .margin_start(12)
                .margin_end(12)
                .build();
            g.add(&lbl);
            container.append(&g);
        }
    }
}
