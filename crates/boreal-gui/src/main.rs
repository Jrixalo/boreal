// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Boreal — Software Store for Linux (`/usr/bin/boreal-gui`).
//!
//! Cold-Start & Hybrid GPU Contract:
//! - Line 1 of `fn main()` calls `boreal_media::apply_pre_gtk_gpu_policy()` synchronously
//!   while strictly single-threaded (zero Rust 2024 `set_var` UB, zero NVIDIA dGPU wake!).
//! - Zero persistent `--gapplication-service` background hold -> exits cleanly on last window
//!   close (0 MiB idle RAM!).
//! - `--perf-trace` prints a single structured JSON timing line on Frame-1 `after-paint`.
//! - `--smoke-exit-after-paint` exits cleanly with code `0` immediately after Frame-1 paint.

mod daemon_client;
mod icons;
mod perf;
mod state;
mod sudo_askpass;
mod theme;
mod views;
mod window;

use crate::perf::{LaunchConfig, LaunchTarget, PerfTrace, classify_launch_target};
use crate::state::{AppContext, UiSettings};
use crate::window::build_main_window;
use boreal_core::{BorealPaths, CatalogDb, paths::APP_ID};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use tracing_subscriber::EnvFilter;

const APP_STYLE_CSS: &str = include_str!("style.css");

fn main() -> glib::ExitCode {
    // Immediate fast-path when invoked by `sudo -A` as Boreal's own `SUDO_ASKPASS` helper.
    if let Some(code) = sudo_askpass::maybe_run_askpass_helper() {
        std::process::exit(code);
    }

    // VERY FIRST LINES OF GUI main() — strictly single-threaded BEFORE any Tokio runtime,
    // tracing subscriber, or gtk4::init()!
    let main_enter = Instant::now();
    let gpu_decision = boreal_media::apply_pre_gtk_gpu_policy();
    let gpu_probe_done = Instant::now();

    let launch_cfg = match LaunchConfig::parse_from(std::env::args_os()) {
        Ok(cfg) => cfg,
        Err(err) => {
            err.print().ok();
            let code = if err.use_stderr() { 2 } else { 0 };
            return glib::ExitCode::from(code);
        }
    };

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .without_time()
        .try_init();

    let trace = Rc::new(RefCell::new(PerfTrace::new(
        main_enter,
        gpu_probe_done,
        &gpu_decision,
    )));

    let paths = launch_cfg
        .root_override
        .as_ref()
        .map(BorealPaths::from_root)
        .unwrap_or_else(BorealPaths::resolve);

    // Preload read-only CatalogDb + Frame-1 `home_cache` + curated YAML tabs in parallel with
    // `gtk4::init()` + `adw::init()` (zero blocking on main thread, strictly after GPU policy!).
    let preload_paths = paths.clone();
    let preload_handle = std::thread::Builder::new()
        .name("boreal-preload".to_string())
        .spawn(move || {
            let catalog = CatalogDb::open_current(&preload_paths).ok();
            let home_cards = catalog
                .as_ref()
                .and_then(|db| db.get_home_section("featured", "C").ok())
                .unwrap_or_default();
            let curated_tabs = crate::state::load_curated_tabs_for_paths(&preload_paths);
            let ui_settings = UiSettings::load_for_paths(&preload_paths);
            (catalog, home_cards, curated_tabs, ui_settings)
        })
        .ok();

    // Initialize GTK4 + Libadwaita concurrently with catalog/YAML preload, and register
    // the Jrixalo Design System v2.0.1 theme + application CSS BEFORE `AdwApplication::startup`
    // so styles cascade in a single pass.
    if let Err(err) = gtk4::init() {
        eprintln!("boreal-gui: failed to initialize GTK4: {err}");
        return glib::ExitCode::FAILURE;
    }
    if let Err(err) = adw::init() {
        eprintln!("boreal-gui: failed to initialize Libadwaita: {err}");
        return glib::ExitCode::FAILURE;
    }
    trace.borrow_mut().mark_gtk_init();

    if let Some(display) = gdk::Display::default() {
        icons::install_custom_icons(&display);
        theme::install_jx_theme(&display, APP_STYLE_CSS);
    }

    let (catalog, home_cards, curated_tabs, ui_settings) = preload_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| {
            let catalog = CatalogDb::open_current(&paths).ok();
            let home_cards = catalog
                .as_ref()
                .and_then(|db| db.get_home_section("featured", "C").ok())
                .unwrap_or_default();
            let curated_tabs = crate::state::load_curated_tabs_for_paths(&paths);
            let ui_settings = UiSettings::load_for_paths(&paths);
            (catalog, home_cards, curated_tabs, ui_settings)
        });
    ui_settings.color_scheme.apply_to_style_manager();
    trace.borrow_mut().mark_db_open();
    trace.borrow_mut().mark_home_cache();

    // Clean exit on last window close — NEVER pass IS_SERVICE or call app.hold()!
    let app_flags = if launch_cfg.perf_trace
        || launch_cfg.smoke_exit_after_paint
        || launch_cfg.smoke_audit_views
    {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::HANDLES_OPEN
    };

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(app_flags)
        .build();

    let catalog_slot = Rc::new(RefCell::new(catalog));
    let home_cards_slot = Rc::new(RefCell::new(home_cards));
    let curated_tabs_slot = Rc::new(RefCell::new(curated_tabs));
    let ui_settings_slot = Rc::new(RefCell::new(ui_settings));
    let target_slot = Rc::new(RefCell::new(launch_cfg.target.clone()));
    let active_ctx: Rc<RefCell<Option<Rc<AppContext>>>> = Rc::new(RefCell::new(None));

    {
        let paths = paths.clone();
        let gpu_decision = gpu_decision.clone();
        let trace = Rc::clone(&trace);
        let catalog_slot = Rc::clone(&catalog_slot);
        let home_cards_slot = Rc::clone(&home_cards_slot);
        let curated_tabs_slot = Rc::clone(&curated_tabs_slot);
        let ui_settings_slot = Rc::clone(&ui_settings_slot);
        let target_slot = Rc::clone(&target_slot);
        let active_ctx = Rc::clone(&active_ctx);
        let perf_trace_enabled = launch_cfg.perf_trace;
        let smoke_exit = launch_cfg.smoke_exit_after_paint;
        let smoke_audit = launch_cfg.smoke_audit_views;

        app.connect_activate(move |adw_app| {
            let pending_target =
                std::mem::replace(&mut *target_slot.borrow_mut(), LaunchTarget::None);

            if let Some(existing) = adw_app.active_window() {
                existing.present();
                if let Some(ctx) = active_ctx.borrow().as_ref() {
                    ctx.route_target(pending_target);
                }
                return;
            }

            let toast_overlay = adw::ToastOverlay::new();
            let nav_view = adw::NavigationView::new();
            let initial_catalog = catalog_slot.borrow_mut().take();
            let initial_cards = std::mem::take(&mut *home_cards_slot.borrow_mut());
            let initial_tabs = std::mem::take(&mut *curated_tabs_slot.borrow_mut());
            let initial_settings = ui_settings_slot.borrow().clone();

            let ctx = AppContext::new(
                paths.clone(),
                gpu_decision.clone(),
                initial_settings,
                initial_catalog,
                initial_cards,
                initial_tabs,
                toast_overlay,
                nav_view,
            );
            *active_ctx.borrow_mut() = Some(Rc::clone(&ctx));

            let win = build_main_window(adw_app, &ctx, pending_target, smoke_audit);

            // Release callbacks, file monitors, and background runtime cleanly on window close
            // so Boreal exits immediately with 0 MiB idle RAM (never blocking on background probes).
            {
                let active_ctx_close = Rc::clone(&active_ctx);
                win.connect_close_request(move |_| {
                    if let Some(closing_ctx) = active_ctx_close.borrow_mut().take() {
                        closing_ctx.shutdown_background();
                    }
                    glib::Propagation::Proceed
                });
            }

            // Hook Frame-1 `after-paint` on the window's GdkFrameClock once mapped.
            let frame1_recorded = Rc::new(Cell::new(false));
            {
                let trace_p = Rc::clone(&trace);
                let recorded = Rc::clone(&frame1_recorded);
                let ctx_post = Rc::clone(&ctx);
                win.connect_map(move |w| {
                    if let Some(clock) = w.frame_clock() {
                        let trace_c = Rc::clone(&trace_p);
                        let rec = Rc::clone(&recorded);
                        let win_weak = w.downgrade();
                        let ctx_idle = Rc::clone(&ctx_post);
                        clock.connect_after_paint(move |_| {
                            if rec.replace(true) {
                                return;
                            }
                            trace_c.borrow_mut().mark_first_frame_after_paint();
                            if perf_trace_enabled {
                                println!("{}", trace_c.borrow().to_json_line());
                            }
                            if smoke_exit {
                                let ww = win_weak.clone();
                                glib::idle_add_local_once(move || {
                                    if let Some(window) = ww.upgrade() {
                                        window.close();
                                    }
                                });
                            } else {
                                // Strictly defer below-the-fold Explore sections, background icon
                                // decoding (4-icon frame chunks), live curated YAML file monitors,
                                // session-bus probe, and updates badge until AFTER Frame-1 paint!
                                let ctx_bg = Rc::clone(&ctx_idle);
                                glib::idle_add_local_once(move || {
                                    ctx_bg.mark_frame1_painted();
                                    ctx_bg.probe_daemon_async();
                                    if let Some(db) = ctx_bg.catalog.borrow().as_ref()
                                        && let Ok(stats) = db.catalog_stats()
                                    {
                                        ctx_bg
                                            .set_updates_badge(stats.updatable_apps_count as usize);
                                    }
                                });
                            }
                        });
                    }
                });
            }

            win.present();
            trace.borrow_mut().mark_window_presented();
        });
    }

    // Handle desktop `.desktop` file/URI launches via `gio::Application::open`
    {
        let target_slot = Rc::clone(&target_slot);
        app.connect_open(move |adw_app, files, _hint| {
            if let Some(first) = files.first() {
                let raw = first
                    .path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| first.uri().to_string());
                *target_slot.borrow_mut() = classify_launch_target(&raw);
            }
            adw_app.activate();
        });
    }

    // Pass empty argv slice so GTK never rejects our custom `--perf-trace`/`--root` flags.
    app.run_with_args::<&str>(&[])
}
