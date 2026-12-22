// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Full interactive `ratatui 0.29` + `crossterm 0.29` Terminal UI for `boreal tui`.
//!
//! Architecture:
//! - Pure state container [`AppState`] and pure renderer [`render_frame(&mut Frame, &AppState)`]
//!   for deterministic headless testing with `ratatui::backend::TestBackend`.
//! - 7-tab interface: `[1] Explore`, `[2] Installed`, `[3] Updates`, `[4] CLI & Dev`,
//!   `[5] Storage`, `[6] History`, `[7] Blueprints`.
//! - Live `<10ms` search via `SearchEngine`, `f` filter cycling, `j`/`k`/`Up`/`Down` navigation,
//!   and modal overlays for `p` (Permissions Matrix), `s` (Source Comparison), and `?` (Help).

use crate::cli::TuiTabArg;
use crate::commands::{
    StorageAuditReport, UnifiedHistoryRow, assess_bundle_trust, collect_live_blueprint_and_state,
    collect_storage_audit, collect_unified_history,
};
use crate::format::{
    app_kind_short, format_bytes, format_timestamp, source_mask_tags, truncate_ellipsis,
    trust_tier_short,
};
use anyhow::Result;
use boreal_backends::{
    CatalogBackend, DevEnvironment, DevToolBackend, DevToolRecord, DevToolsBackend, Dnf5Backend,
    EffectivePermissions, FirmwareBackend, FlatpakBackend, FwupdBackend, HostProbe,
    TwoLaneClassifier, TwoLanePlan, UpdateItem,
};
use boreal_core::blueprint::to_yaml;
use boreal_core::{
    AntiFeature, AppRecord, BinaryRecord, BorealPaths, CatalogDb, CatalogStats, ConfinementTier,
    HostMode, PackageRecord, PermissionEntry, SearchEngine, SearchFilters, SearchHit, SourceKind,
    StateDb, TrustAssessment, TrustTier, WaylandFit,
};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Clear, List, ListItem, ListState, Paragraph, Row, Table, Tabs, Wrap,
};
use std::io;
use std::time::{Duration, Instant};

/// The 7 primary tabs of the Boreal TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiTab {
    Explore = 0,
    Installed = 1,
    Updates = 2,
    CliDev = 3,
    Storage = 4,
    History = 5,
    Blueprints = 6,
}

impl TuiTab {
    pub const ALL: [Self; 7] = [
        Self::Explore,
        Self::Installed,
        Self::Updates,
        Self::CliDev,
        Self::Storage,
        Self::History,
        Self::Blueprints,
    ];

    pub fn from_arg(arg: TuiTabArg) -> Self {
        match arg {
            TuiTabArg::Explore => Self::Explore,
            TuiTabArg::Installed => Self::Installed,
            TuiTabArg::Updates => Self::Updates,
            TuiTabArg::Cli => Self::CliDev,
            TuiTabArg::Storage => Self::Storage,
            TuiTabArg::History => Self::History,
            TuiTabArg::Blueprints => Self::Blueprints,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(Self::Explore)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Explore => "[1] Explore",
            Self::Installed => "[2] Installed",
            Self::Updates => "[3] Updates",
            Self::CliDev => "[4] CLI & Dev",
            Self::Storage => "[5] Storage",
            Self::History => "[6] History",
            Self::Blueprints => "[7] Blueprints",
        }
    }

    pub fn is_catalog_tab(self) -> bool {
        matches!(self, Self::Explore | Self::Installed | Self::CliDev)
    }
}

/// Filter toggle cycled with `f` in catalog tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TuiFilter {
    #[default]
    All,
    Verified,
    Foss,
    CliOnly,
    Installed,
}

impl TuiFilter {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Verified,
            Self::Verified => Self::Foss,
            Self::Foss => Self::CliOnly,
            Self::CliOnly => Self::Installed,
            Self::Installed => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Verified => "Verified",
            Self::Foss => "FOSS",
            Self::CliOnly => "CLI Only",
            Self::Installed => "Installed",
        }
    }
}

/// Active modal context overlay (`p`, `s`, `?`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveOverlay {
    #[default]
    None,
    Permissions,
    Sources,
    Help,
}

/// Hydrated detail record for the currently selected app in catalog tabs.
#[derive(Debug, Clone)]
pub struct TuiAppDetail {
    pub app: AppRecord,
    pub packages: Vec<PackageRecord>,
    pub binaries: Vec<BinaryRecord>,
    pub permissions: Vec<PermissionEntry>,
    pub anti_features: Vec<AntiFeature>,
    pub trust: TrustAssessment,
    pub live_flatpak_perms: Option<EffectivePermissions>,
}

/// Complete, pure UI state rendered by [`render_frame`].
#[derive(Debug, Clone)]
pub struct AppState {
    pub host_label: String,
    pub catalog_stats: CatalogStats,
    pub active_tab: TuiTab,
    pub search_query: String,
    pub search_focused: bool,
    pub filter_mode: TuiFilter,
    pub results: Vec<SearchHit>,
    pub selected_index: usize,
    pub selected_detail: Option<TuiAppDetail>,
    pub updates_plan: TwoLanePlan,
    pub updates_selected: usize,
    pub dev_envs: Vec<DevEnvironment>,
    pub dev_tools: Vec<DevToolRecord>,
    pub storage: StorageAuditReport,
    pub storage_selected: usize,
    pub history: Vec<UnifiedHistoryRow>,
    pub history_selected: usize,
    pub blueprint_yaml: String,
    pub blueprint_scroll: u16,
    pub blueprint_app_count: usize,
    pub blueprint_cli_count: usize,
    pub blueprint_repo_count: usize,
    pub overlay: ActiveOverlay,
    pub status_message: String,
    pub queue_count: usize,
    pub last_search_ms: Option<f64>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            host_label: "Fedora · Mutable".to_string(),
            catalog_stats: CatalogStats::default(),
            active_tab: TuiTab::Explore,
            search_query: String::new(),
            search_focused: false,
            filter_mode: TuiFilter::All,
            results: Vec::new(),
            selected_index: 0,
            selected_detail: None,
            updates_plan: TwoLanePlan {
                lane1_live: Vec::new(),
                lane2_offline_reboot: Vec::new(),
                rpm_lane: None,
                rpm_reboot_reasons: Vec::new(),
                staged_offline_pending: false,
                invalidation_warning: None,
                has_uefi_capsule: false,
                tpm2_luks_advisory: false,
            },
            updates_selected: 0,
            dev_envs: Vec::new(),
            dev_tools: Vec::new(),
            storage: StorageAuditReport {
                orphaned_var_app_count: 0,
                orphaned_var_app_bytes: 0,
                orphans: Vec::new(),
                duplicate_runtimes_count: 0,
                duplicate_runtimes_wasted_bytes: 0,
                duplicate_runtimes: Vec::new(),
                snapshots_count: 0,
                snapshots_bytes: 0,
                managed_appimages_count: 0,
                managed_appimages_bytes: 0,
                dnf5_cache_bytes: 0,
                boreal_media_cache_bytes: 0,
                boreal_catalog_cache_bytes: 0,
                boreal_downloads_bytes: 0,
                total_reclaimable_bytes: 0,
            },
            storage_selected: 0,
            history: Vec::new(),
            history_selected: 0,
            blueprint_yaml: String::new(),
            blueprint_scroll: 0,
            blueprint_app_count: 0,
            blueprint_cli_count: 0,
            blueprint_repo_count: 0,
            overlay: ActiveOverlay::None,
            status_message: "Ready".to_string(),
            queue_count: 0,
            last_search_ms: None,
        }
    }
}

impl AppState {
    /// Execute an instant catalog search against `db` based on active tab, query, and filter pill.
    pub fn refresh_search(&mut self, db: Option<&CatalogDb>, engine: &SearchEngine) {
        let Some(db) = db else {
            self.results.clear();
            self.selected_index = 0;
            self.selected_detail = None;
            self.status_message =
                "Catalog not synced yet — run `boreal sync --local-only`".to_string();
            return;
        };

        let started = Instant::now();
        let filters = SearchFilters {
            verified_only: self.filter_mode == TuiFilter::Verified,
            foss_only: self.filter_mode == TuiFilter::Foss,
            installed_only: self.active_tab == TuiTab::Installed
                || self.filter_mode == TuiFilter::Installed,
            cli_only: self.active_tab == TuiTab::CliDev || self.filter_mode == TuiFilter::CliOnly,
            limit: 100,
            ..Default::default()
        };

        match engine.search(db, &self.search_query, &filters) {
            Ok(hits) => {
                let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                self.last_search_ms = Some(elapsed_ms);
                self.results = hits;
                self.selected_index = 0;
                self.status_message =
                    format!("{} result(s) in {:.1} ms", self.results.len(), elapsed_ms);
                self.hydrate_selected(db);
            }
            Err(err) => {
                self.status_message = format!("Search error: {err}");
            }
        }
    }

    /// Hydrate right-pane detail view for the currently highlighted search hit.
    pub fn hydrate_selected(&mut self, db: &CatalogDb) {
        let Some(hit) = self.results.get(self.selected_index) else {
            self.selected_detail = None;
            return;
        };
        let Ok(Some(app)) = db.get_app_by_id(hit.app_id) else {
            self.selected_detail = None;
            return;
        };
        let packages = db.get_packages_for_app(app.app_id).unwrap_or_default();
        let binaries = db.get_binaries_for_app(app.app_id).unwrap_or_default();
        let permissions = db.get_permissions_for_app(app.app_id).unwrap_or_default();
        let anti_features = db.get_anti_features_for_app(app.app_id).unwrap_or_default();
        let trust = assess_bundle_trust(&app, &packages, &permissions, &anti_features);

        let live_flatpak_perms = packages
            .iter()
            .find(|p| p.source_kind == SourceKind::Flatpak && p.is_installed)
            .and_then(|p| {
                FlatpakBackend::new()
                    .get_effective_permissions(&p.pkg_name)
                    .ok()
            });

        self.selected_detail = Some(TuiAppDetail {
            app,
            packages,
            binaries,
            permissions,
            anti_features,
            trust,
            live_flatpak_perms,
        });
    }

    pub fn all_updates(&self) -> Vec<(bool, &UpdateItem)> {
        self.updates_plan
            .lane1_live
            .iter()
            .map(|u| (true, u))
            .chain(
                self.updates_plan
                    .lane2_offline_reboot
                    .iter()
                    .map(|u| (false, u)),
            )
            .collect()
    }
}

/// Pure keyboard event handler returning `true` if the application should exit.
pub fn handle_key_event(
    state: &mut AppState,
    key: KeyEvent,
    db: Option<&CatalogDb>,
    engine: &SearchEngine,
) -> bool {
    if key.kind != KeyEventKind::Press {
        return false;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return true;
    }

    // Active modal overlay intercepts Escape, toggle key, or `q`
    if state.overlay != ActiveOverlay::None {
        match key.code {
            KeyCode::Esc => {
                state.overlay = ActiveOverlay::None;
            }
            KeyCode::Char('p') if state.overlay == ActiveOverlay::Permissions => {
                state.overlay = ActiveOverlay::None;
            }
            KeyCode::Char('s') if state.overlay == ActiveOverlay::Sources => {
                state.overlay = ActiveOverlay::None;
            }
            KeyCode::Char('?') if state.overlay == ActiveOverlay::Help => {
                state.overlay = ActiveOverlay::None;
            }
            KeyCode::Char('q') => return true,
            _ => {}
        }
        return false;
    }

    // Focused live search input bar (`/`)
    if state.search_focused {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                state.search_focused = false;
            }
            KeyCode::Backspace => {
                state.search_query.pop();
                state.refresh_search(db, engine);
            }
            KeyCode::Char(c) => {
                state.search_query.push(c);
                state.refresh_search(db, engine);
            }
            KeyCode::Down => {
                move_selection(state, 1, db);
            }
            KeyCode::Up => {
                move_selection(state, -1, db);
            }
            _ => {}
        }
        return false;
    }

    match key.code {
        KeyCode::Char('q') => return true,
        KeyCode::Char('?') => {
            state.overlay = ActiveOverlay::Help;
        }
        KeyCode::Char('p') => {
            state.overlay = ActiveOverlay::Permissions;
        }
        KeyCode::Char('s') => {
            state.overlay = ActiveOverlay::Sources;
        }
        KeyCode::Char('/') => {
            if !state.active_tab.is_catalog_tab() {
                state.active_tab = TuiTab::Explore;
            }
            state.search_focused = true;
            state.status_message = "Typing search query (Esc/Enter to finish)".to_string();
        }
        KeyCode::Char('f') => {
            state.filter_mode = state.filter_mode.next();
            if state.active_tab.is_catalog_tab() {
                state.refresh_search(db, engine);
            }
        }
        KeyCode::Char('1') => switch_tab(state, TuiTab::Explore, db, engine),
        KeyCode::Char('2') => switch_tab(state, TuiTab::Installed, db, engine),
        KeyCode::Char('3') => switch_tab(state, TuiTab::Updates, db, engine),
        KeyCode::Char('4') => switch_tab(state, TuiTab::CliDev, db, engine),
        KeyCode::Char('5') => switch_tab(state, TuiTab::Storage, db, engine),
        KeyCode::Char('6') => switch_tab(state, TuiTab::History, db, engine),
        KeyCode::Char('7') => switch_tab(state, TuiTab::Blueprints, db, engine),
        KeyCode::Tab => {
            let next = (state.active_tab as usize + 1) % TuiTab::ALL.len();
            switch_tab(state, TuiTab::from_index(next), db, engine);
        }
        KeyCode::BackTab => {
            let prev = (state.active_tab as usize + TuiTab::ALL.len() - 1) % TuiTab::ALL.len();
            switch_tab(state, TuiTab::from_index(prev), db, engine);
        }
        KeyCode::Char('j') | KeyCode::Down => move_selection(state, 1, db),
        KeyCode::Char('k') | KeyCode::Up => move_selection(state, -1, db),
        KeyCode::PageDown => move_selection(state, 10, db),
        KeyCode::PageUp => move_selection(state, -10, db),
        KeyCode::Esc if !state.search_query.is_empty() => {
            state.search_query.clear();
            state.refresh_search(db, engine);
        }
        _ => {}
    }
    false
}

fn switch_tab(state: &mut AppState, tab: TuiTab, db: Option<&CatalogDb>, engine: &SearchEngine) {
    state.active_tab = tab;
    state.search_focused = false;
    if tab.is_catalog_tab() {
        state.refresh_search(db, engine);
    } else {
        state.status_message = format!("Viewing {}", tab.title());
    }
}

fn move_selection(state: &mut AppState, delta: isize, db: Option<&CatalogDb>) {
    match state.active_tab {
        TuiTab::Explore | TuiTab::Installed | TuiTab::CliDev => {
            if state.results.is_empty() {
                return;
            }
            let max_idx = state.results.len().saturating_sub(1);
            let next = (state.selected_index as isize + delta).clamp(0, max_idx as isize) as usize;
            if next != state.selected_index {
                state.selected_index = next;
                if let Some(db) = db {
                    state.hydrate_selected(db);
                }
            }
        }
        TuiTab::Updates => {
            let total =
                state.updates_plan.lane1_live.len() + state.updates_plan.lane2_offline_reboot.len();
            if total == 0 {
                return;
            }
            let max_idx = total.saturating_sub(1);
            state.updates_selected =
                (state.updates_selected as isize + delta).clamp(0, max_idx as isize) as usize;
        }
        TuiTab::Storage => {
            let total = state.storage.orphans.len() + state.storage.duplicate_runtimes.len();
            if total == 0 {
                return;
            }
            let max_idx = total.saturating_sub(1);
            state.storage_selected =
                (state.storage_selected as isize + delta).clamp(0, max_idx as isize) as usize;
        }
        TuiTab::History => {
            if state.history.is_empty() {
                return;
            }
            let max_idx = state.history.len().saturating_sub(1);
            state.history_selected =
                (state.history_selected as isize + delta).clamp(0, max_idx as isize) as usize;
        }
        TuiTab::Blueprints => {
            let next = (state.blueprint_scroll as isize + delta).max(0) as u16;
            state.blueprint_scroll = next;
        }
    }
}

/// Launch the live interactive Ratatui TUI in the alternate terminal screen.
pub async fn run_tui(paths: BorealPaths, initial_tab: TuiTabArg) -> Result<()> {
    let mut state = load_live_state(&paths, initial_tab).await;
    let db = CatalogDb::open_current(&paths).ok();
    let engine = SearchEngine::new();
    if state.active_tab.is_catalog_tab() {
        state.refresh_search(db.as_ref(), &engine);
    }

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let run_result = (|| -> Result<()> {
        loop {
            terminal.draw(|frame| render_frame(frame, &state))?;
            if event::poll(Duration::from_millis(120))?
                && let Event::Key(key) = event::read()?
                && handle_key_event(&mut state, key, db.as_ref(), &engine)
            {
                break;
            }
        }
        Ok(())
    })();

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();

    run_result
}

async fn load_live_state(paths: &BorealPaths, initial_tab: TuiTabArg) -> AppState {
    let host = HostProbe::detect().await;
    let mode_tag = match host.mode {
        HostMode::MutableFedora => "Mutable",
        HostMode::AtomicRpmOstree => "Atomic · rpm-ostree",
        HostMode::AtomicBootc => "Atomic · bootc",
        HostMode::UniversalBlue => "Atomic · Universal Blue",
        HostMode::Unsupported => "Unsupported (non-Fedora)",
    };
    let host_label = format!("{} {} · {mode_tag}", host.os_name, host.version_id);

    let catalog_stats = CatalogDb::open_current(paths)
        .ok()
        .and_then(|db| db.catalog_stats().ok())
        .unwrap_or_default();

    let queue_count = StateDb::open(paths)
        .ok()
        .and_then(|s| s.list_active_transactions().ok())
        .map(|v| v.len())
        .unwrap_or(0);

    let storage = collect_storage_audit(paths).await;
    let history = collect_unified_history(paths, 50).await;

    let dev = DevToolsBackend::new();
    let dev_envs = dev.list_environments().await.unwrap_or_default();
    let dev_tools = dev.list_installed_tools().await.unwrap_or_default();

    let (bp, _live) = collect_live_blueprint_and_state(paths, None).await;
    let blueprint_app_count = bp.apps.len();
    let blueprint_cli_count = bp.cli_tools.len();
    let blueprint_repo_count = bp.repositories.len();
    let blueprint_yaml = to_yaml(&bp).unwrap_or_else(|e| format!("# Error generating YAML: {e}"));

    // Lightweight live update probe (Flatpak + offline status + fwupd)
    let fp = FlatpakBackend::new();
    let dnf = Dnf5Backend::new();
    let fw = FwupdBackend::new();
    let mut update_items = fp.list_updates().await.unwrap_or_default();
    if let Ok(mut rpm_up) = dnf.list_upgrades().await {
        update_items.append(&mut rpm_up);
    }
    let staged_offline = dnf
        .offline_status()
        .await
        .map(|s| s.pending)
        .unwrap_or(false);
    let fw_updates = fw.list_updates().await.unwrap_or_default();
    let tpm2_luks = fw
        .battery_gate()
        .await
        .map(|g| g.tpm2_luks_detected)
        .unwrap_or(false);
    let updates_plan = TwoLaneClassifier::new().classify_with_firmware(
        &update_items,
        &fw_updates,
        staged_offline,
        tpm2_luks,
    );

    AppState {
        host_label,
        catalog_stats,
        active_tab: TuiTab::from_arg(initial_tab),
        updates_plan,
        dev_envs,
        dev_tools,
        storage,
        history,
        blueprint_yaml,
        blueprint_app_count,
        blueprint_cli_count,
        blueprint_repo_count,
        queue_count,
        status_message: "Ready".to_string(),
        ..AppState::default()
    }
}

// ============================================================================
// Pure Ratatui Renderer (`render_frame` — Tested with `TestBackend`)
// ============================================================================

/// Render the full Boreal TUI frame deterministically from [`AppState`].
pub fn render_frame(frame: &mut Frame, state: &AppState) {
    let area = frame.area();
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header bar
            Constraint::Length(3), // 7-tab strip
            Constraint::Min(8),    // Main content
            Constraint::Length(1), // Bottom status bar
        ])
        .split(area);

    render_header(frame, root[0], state);
    render_tabs(frame, root[1], state);

    match state.active_tab {
        TuiTab::Explore | TuiTab::Installed | TuiTab::CliDev => {
            render_catalog_split(frame, root[2], state);
        }
        TuiTab::Updates => render_updates_tab(frame, root[2], state),
        TuiTab::Storage => render_storage_tab(frame, root[2], state),
        TuiTab::History => render_history_tab(frame, root[2], state),
        TuiTab::Blueprints => render_blueprints_tab(frame, root[2], state),
    }

    render_status_bar(frame, root[3], state);

    // Context modal overlays (`p`, `s`, `?`)
    match state.overlay {
        ActiveOverlay::None => {}
        ActiveOverlay::Permissions => render_permissions_overlay(frame, area, state),
        ActiveOverlay::Sources => render_sources_overlay(frame, area, state),
        ActiveOverlay::Help => render_help_overlay(frame, area),
    }
}

fn render_header(frame: &mut Frame, area: Rect, state: &AppState) {
    let filter_pill = match state.filter_mode {
        TuiFilter::All => Span::styled(" [Filter: All] ", Style::default().fg(Color::DarkGray)),
        other => Span::styled(
            format!(" [Filter: {}] ", other.label()),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
    };

    let updates_total =
        state.updates_plan.lane1_live.len() + state.updates_plan.lane2_offline_reboot.len();
    let counts = format!(
        "Apps: {} │ Installed: {} │ Updates: {}",
        state.catalog_stats.apps_count,
        state.catalog_stats.installed_apps_count,
        updates_total.max(state.catalog_stats.updatable_apps_count as usize),
    );

    let line = Line::from(vec![
        Span::styled(
            " BOREAL ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            &state.host_label,
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        filter_pill,
        Span::raw("  "),
        Span::styled(counts, Style::default().fg(Color::Gray)),
    ]);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));
    let header = Paragraph::new(line).block(block);
    frame.render_widget(header, area);
}

fn render_tabs(frame: &mut Frame, area: Rect, state: &AppState) {
    let titles: Vec<Line<'_>> = TuiTab::ALL
        .iter()
        .map(|t| Line::from(Span::raw(t.title())))
        .collect();
    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Navigation ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .select(state.active_tab as usize)
        .style(Style::default().fg(Color::Gray))
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        );
    frame.render_widget(tabs, area);
}

fn render_catalog_split(frame: &mut Frame, area: Rect, state: &AppState) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(area);

    // Left pane: search bar + hit list
    let left = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(4)])
        .split(panes[0]);

    let search_border_color = if state.search_focused {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let search_text = if state.search_query.is_empty() && !state.search_focused {
        Span::styled(
            "Press / to search apps, binaries (rg), or operators (bin:, cve:)...",
            Style::default().fg(Color::DarkGray),
        )
    } else if state.search_focused {
        Span::styled(
            format!("{}▏", state.search_query),
            Style::default().fg(Color::White),
        )
    } else {
        Span::styled(&state.search_query, Style::default().fg(Color::White))
    };

    let search_title = match state.last_search_ms {
        Some(ms) => format!(" Search ({ms:.1} ms) "),
        None => " Search ".to_string(),
    };
    let search_box = Paragraph::new(Line::from(search_text)).block(
        Block::default()
            .borders(Borders::ALL)
            .title(search_title)
            .border_style(Style::default().fg(search_border_color)),
    );
    frame.render_widget(search_box, left[0]);

    // Hit list
    let items: Vec<ListItem<'_>> = if state.results.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "No matching items. Press / to search or run `boreal sync`.",
            Style::default().fg(Color::DarkGray),
        )))]
    } else {
        state
            .results
            .iter()
            .map(|h| {
                let inst = if h.installed_mask != 0 { "● " } else { "  " };
                let inst_color = if h.has_security_update {
                    Color::Red
                } else if h.has_update {
                    Color::Yellow
                } else if h.installed_mask != 0 {
                    Color::Green
                } else {
                    Color::DarkGray
                };
                let tier_tag = format!("T{}", h.trust_tier.as_i64());
                let tier_color = trust_color(h.trust_tier);
                let line = Line::from(vec![
                    Span::styled(inst, Style::default().fg(inst_color)),
                    Span::styled(
                        format!("[{tier_tag}] "),
                        Style::default().fg(tier_color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        truncate_ellipsis(&h.display_name, 26),
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" "),
                    Span::styled(
                        format!("({})", app_kind_short(h.app_kind)),
                        Style::default().fg(Color::DarkGray),
                    ),
                ]);
                ListItem::new(line)
            })
            .collect()
    };

    let list_title = format!(
        " {} ({}) ",
        match state.active_tab {
            TuiTab::Explore => "Catalog",
            TuiTab::Installed => "Installed Apps",
            TuiTab::CliDev => "CLI & Developer Tools",
            _ => "Items",
        },
        state.results.len()
    );
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(list_title)
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .highlight_style(
            Style::default()
                .bg(Color::Rgb(30, 50, 75))
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

    let mut list_state = ListState::default();
    if !state.results.is_empty() {
        list_state.select(Some(state.selected_index.min(state.results.len() - 1)));
    }
    frame.render_stateful_widget(list, left[1], &mut list_state);

    // Right pane: Live detail view (4-pillar trust strip, description, binaries, installed status)
    render_detail_pane(frame, panes[1], state);
}

fn render_detail_pane(frame: &mut Frame, area: Rect, state: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Application Details ")
        .border_style(Style::default().fg(Color::DarkGray));

    let Some(detail) = &state.selected_detail else {
        let mut lines = vec![Line::from(Span::styled(
            "Select an application to inspect its 4-Pillar Trust & Fit profile.",
            Style::default().fg(Color::DarkGray),
        ))];
        if state.active_tab == TuiTab::CliDev && !state.dev_envs.is_empty() {
            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "Detected Developer Environments:",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));
            for env in &state.dev_envs {
                lines.push(Line::from(format!(
                    "  • [{}] {} — {} ({})",
                    env.kind, env.name, env.status, env.image_or_path
                )));
            }
            if !state.dev_tools.is_empty() {
                lines.push(Line::raw(""));
                lines.push(Line::from(Span::styled(
                    format!("Installed Dev Tools ({}):", state.dev_tools.len()),
                    Style::default().fg(Color::Green),
                )));
                for t in state.dev_tools.iter().take(12) {
                    lines.push(Line::from(format!(
                        "  • {} {} ({})",
                        t.name, t.version, t.provider
                    )));
                }
            }
        }
        let p = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
        frame.render_widget(p, area);
        return;
    };

    let app = &detail.app;
    let trust = &detail.trust;
    let mut lines: Vec<Line<'_>> = Vec::new();

    // Title & canonical ID
    lines.push(Line::from(vec![
        Span::styled(
            &app.display_name,
            Style::default()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!("({})", app.canonical_id),
            Style::default().fg(Color::DarkGray),
        ),
    ]));
    if !app.summary.is_empty() {
        lines.push(Line::from(Span::styled(
            &app.summary,
            Style::default().fg(Color::White),
        )));
    }
    lines.push(Line::raw(""));

    // 4-Pillar Trust & Fit Badges
    let af_text = if trust.anti_features.is_empty() {
        Span::styled(" 0 Anti-Features ", Style::default().fg(Color::Green))
    } else {
        Span::styled(
            format!(" {} Anti-Feature(s) ", trust.anti_features.len()),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
    };
    lines.push(Line::from(vec![
        Span::styled("Trust: ", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(
            trust_tier_short(trust.provenance),
            Style::default()
                .fg(trust_color(trust.provenance))
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  │  "),
        Span::styled(
            trust.confinement.label(),
            Style::default().fg(confinement_color(trust.confinement)),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Fit:   ", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(
            trust.wayland_fit.label(),
            Style::default().fg(wayland_color(trust.wayland_fit)),
        ),
        Span::raw("  │ "),
        af_text,
    ]));
    lines.push(Line::from(Span::styled(
        format!("  {}", trust.provenance_reason),
        Style::default().fg(Color::DarkGray),
    )));
    lines.push(Line::raw(""));

    // Status, Sources, License, Developer
    let status_span = if app.installed_mask != 0 {
        Span::styled(
            "Installed",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled("Available", Style::default().fg(Color::Gray))
    };
    let sources_list = source_mask_tags(app.source_mask).join(", ");
    lines.push(Line::from(vec![
        Span::styled("Status:  ", Style::default().add_modifier(Modifier::BOLD)),
        status_span,
        Span::raw("   "),
        Span::styled("Sources: ", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(if sources_list.is_empty() {
            "-".to_string()
        } else {
            sources_list
        }),
    ]));

    if let Some(lic) = &app.license_spdx {
        lines.push(Line::from(vec![
            Span::styled("License: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(lic),
            Span::raw(if app.is_foss {
                " (FOSS)"
            } else {
                " (Non-FOSS)"
            }),
        ]));
    }

    if !detail.binaries.is_empty() {
        let bin_str = detail
            .binaries
            .iter()
            .map(|b| b.bin_name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(Line::from(vec![
            Span::styled("Binaries:", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(" "),
            Span::styled(bin_str, Style::default().fg(Color::Cyan)),
        ]));
    }

    if !detail.anti_features.is_empty() {
        let codes = detail
            .anti_features
            .iter()
            .map(|af| af.code.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(Line::from(vec![
            Span::styled("Flags:   ", Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(codes, Style::default().fg(Color::Yellow)),
        ]));
    }

    if !app.categories.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("Tags:    ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(app.categories.join(", ")),
        ]));
    }

    if let Some(desc) = &app.description_md
        && !desc.trim().is_empty()
    {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            "Description:",
            Style::default().add_modifier(Modifier::BOLD),
        )));
        for dline in desc.lines().take(10) {
            lines.push(Line::from(dline.to_string()));
        }
    }

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(
            " [p] Permissions Matrix ",
            Style::default().fg(Color::Black).bg(Color::Cyan),
        ),
        Span::raw("  "),
        Span::styled(
            " [s] Source Comparison ",
            Style::default().fg(Color::Black).bg(Color::Green),
        ),
    ]));

    let p = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
    frame.render_widget(p, area);
}

fn render_updates_tab(frame: &mut Frame, area: Rect, state: &AppState) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);

    let all = state.all_updates();
    let items: Vec<ListItem<'_>> = if all.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "System is up to date — no pending updates.",
            Style::default().fg(Color::Green),
        )))]
    } else {
        all.iter()
            .map(|(is_live, u)| {
                let lane_badge = if *is_live {
                    Span::styled("[LIVE] ", Style::default().fg(Color::Green))
                } else {
                    Span::styled("[REBOOT] ", Style::default().fg(Color::Yellow))
                };
                let sec = if u.is_security {
                    Span::styled(
                        "[CVE] ",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::raw("")
                };
                ListItem::new(Line::from(vec![
                    lane_badge,
                    sec,
                    Span::styled(&u.pkg_name, Style::default().add_modifier(Modifier::BOLD)),
                    Span::raw(format!("  {} ({})", u.available_evr, u.origin)),
                ]))
            })
            .collect()
    };

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(
                    " Two-Lane Updates (Live: {} │ Reboot: {}) ",
                    state.updates_plan.lane1_live.len(),
                    state.updates_plan.lane2_offline_reboot.len()
                ))
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .highlight_style(Style::default().bg(Color::Rgb(30, 50, 75)))
        .highlight_symbol("▸ ");

    let mut lstate = ListState::default();
    if !all.is_empty() {
        lstate.select(Some(state.updates_selected.min(all.len() - 1)));
    }
    frame.render_stateful_widget(list, panes[0], &mut lstate);

    let mut right_lines = vec![
        Line::from(Span::styled(
            "Two-Lane Update Policy",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from(format!(
            "Lane 1 (Instant / Zero Reboot): {}",
            state.updates_plan.lane1_live.len()
        )),
        Line::from(format!(
            "Lane 2 (System / Drivers / Next Restart): {}",
            state.updates_plan.lane2_offline_reboot.len()
        )),
        Line::from(format!(
            "Staged Offline Transaction Pending: {}",
            state.updates_plan.staged_offline_pending
        )),
    ];
    if let Some(w) = &state.updates_plan.invalidation_warning {
        right_lines.push(Line::raw(""));
        right_lines.push(Line::from(Span::styled(
            format!("WARNING: {w}"),
            Style::default().fg(Color::Yellow),
        )));
    }
    if state.updates_plan.tpm2_luks_advisory {
        right_lines.push(Line::raw(""));
        right_lines.push(Line::from(Span::styled(
            "TPM2/LUKS Advisory: UEFI firmware capsule updates may require your LUKS recovery passphrase.",
            Style::default().fg(Color::Yellow),
        )));
    }
    if let Some((_, item)) = all.get(state.updates_selected) {
        right_lines.push(Line::raw(""));
        right_lines.push(Line::from(Span::styled(
            format!("Selected: {} ({})", item.pkg_name, item.origin),
            Style::default().add_modifier(Modifier::BOLD),
        )));
        right_lines.push(Line::from(format!("Version: {}", item.available_evr)));
        if !item.summary.is_empty() {
            right_lines.push(Line::from(item.summary.clone()));
        }
    }
    let right = Paragraph::new(right_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Update Details ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(right, panes[1]);
}

fn render_storage_tab(frame: &mut Frame, area: Rect, state: &AppState) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);

    let mut items: Vec<ListItem<'_>> = Vec::new();
    for o in &state.storage.orphans {
        items.push(ListItem::new(Line::from(vec![
            Span::styled("[ORPHAN] ", Style::default().fg(Color::Yellow)),
            Span::raw(format!("{}  ({})", o.app_id, format_bytes(o.bytes))),
        ])));
    }
    for d in &state.storage.duplicate_runtimes {
        items.push(ListItem::new(Line::from(vec![
            Span::styled("[DUP-RT] ", Style::default().fg(Color::Red)),
            Span::raw(format!(
                "{}/{}  wasted ~{}",
                d.runtime_id,
                d.branch,
                format_bytes(d.wasted_bytes)
            )),
        ])));
    }
    if items.is_empty() {
        items.push(ListItem::new(Line::from(Span::styled(
            "No orphaned ~/.var/app directories or duplicate runtimes detected.",
            Style::default().fg(Color::Green),
        ))));
    }

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Orphaned App Data & Duplicate Runtimes ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .highlight_style(Style::default().bg(Color::Rgb(30, 50, 75)))
        .highlight_symbol("▸ ");

    let mut lstate = ListState::default();
    let total = state.storage.orphans.len() + state.storage.duplicate_runtimes.len();
    if total > 0 {
        lstate.select(Some(state.storage_selected.min(total - 1)));
    }
    frame.render_stateful_widget(list, panes[0], &mut lstate);

    let s = &state.storage;
    let right_lines = vec![
        Line::from(Span::styled(
            "Disk Usage Breakdown",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from(format!(
            "Orphaned ~/.var/app ({}): {}",
            s.orphaned_var_app_count,
            format_bytes(s.orphaned_var_app_bytes)
        )),
        Line::from(format!(
            "Cross-Scope Duplicate Runtimes ({}): {}",
            s.duplicate_runtimes_count,
            format_bytes(s.duplicate_runtimes_wasted_bytes)
        )),
        Line::from(format!(
            "Flatpak Snapshots ({}): {}",
            s.snapshots_count,
            format_bytes(s.snapshots_bytes)
        )),
        Line::from(format!(
            "Managed AppImages ({}): {}",
            s.managed_appimages_count,
            format_bytes(s.managed_appimages_bytes)
        )),
        Line::from(format!(
            "DNF5 Cache (/var/cache/libdnf5): {}",
            format_bytes(s.dnf5_cache_bytes)
        )),
        Line::from(format!(
            "Boreal Media Cache: {}",
            format_bytes(s.boreal_media_cache_bytes)
        )),
        Line::from(format!(
            "Boreal Catalog DB Cache: {}",
            format_bytes(s.boreal_catalog_cache_bytes)
        )),
        Line::from(format!(
            "Boreal Downloads (removable): {}",
            format_bytes(s.boreal_downloads_bytes)
        )),
        Line::raw(""),
        Line::from(Span::styled(
            format!(
                "Reclaimable Estimate: {}",
                format_bytes(s.total_reclaimable_bytes)
            ),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            "CLI: `boreal clean --unused-runtimes --orphans --cache`",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let right = Paragraph::new(right_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Storage Summary ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(right, panes[1]);
}

fn render_history_tab(frame: &mut Frame, area: Rect, state: &AppState) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);

    let items: Vec<ListItem<'_>> = if state.history.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "No DNF5 or Boreal transaction history records found.",
            Style::default().fg(Color::DarkGray),
        )))]
    } else {
        state
            .history
            .iter()
            .map(|h| {
                ListItem::new(Line::from(vec![
                    Span::styled(format!("[{}] ", h.source), Style::default().fg(Color::Cyan)),
                    Span::styled(
                        format!("#{} ", truncate_ellipsis(&h.id, 10)),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(truncate_ellipsis(&h.description, 34)),
                ]))
            })
            .collect()
    };

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" Unified Timeline ({}) ", state.history.len()))
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .highlight_style(Style::default().bg(Color::Rgb(30, 50, 75)))
        .highlight_symbol("▸ ");

    let mut lstate = ListState::default();
    if !state.history.is_empty() {
        lstate.select(Some(state.history_selected.min(state.history.len() - 1)));
    }
    frame.render_stateful_widget(list, panes[0], &mut lstate);

    let detail_lines = if let Some(row) = state.history.get(state.history_selected) {
        vec![
            Line::from(Span::styled(
                format!("Transaction #{}", row.id),
                Style::default()
                    .fg(Color::LightCyan)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::raw(""),
            Line::from(format!("Backend:     {}", row.source)),
            Line::from(format!("Timestamp:   {}", format_timestamp(row.timestamp))),
            Line::from(format!("Status:      {}", row.status)),
            Line::from(format!("Items:       {}", row.items_count)),
            Line::from(format!("Description: {}", row.description)),
            Line::raw(""),
            Line::from(Span::styled(
                if row.source == "dnf5" {
                    format!("Undo dry-run: `boreal undo {}`", row.id)
                } else {
                    "Boreal state journal record".to_string()
                },
                Style::default().fg(Color::DarkGray),
            )),
        ]
    } else {
        vec![Line::from("Select a transaction entry to inspect details.")]
    };

    let right = Paragraph::new(detail_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Transaction Details ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(right, panes[1]);
}

fn render_blueprints_tab(frame: &mut Frame, area: Rect, state: &AppState) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
        .split(area);

    let summary_lines = vec![
        Line::from(Span::styled(
            "Declarative Workstation Blueprint",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from(format!(
            "Exported Apps:       {}",
            state.blueprint_app_count
        )),
        Line::from(format!(
            "Exported CLI Tools:  {}",
            state.blueprint_cli_count
        )),
        Line::from(format!(
            "Tracked Repos:       {}",
            state.blueprint_repo_count
        )),
        Line::raw(""),
        Line::from(Span::styled(
            "Commands:",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from("  • boreal blueprint export bp.yaml"),
        Line::from("  • boreal blueprint diff bp.yaml"),
        Line::from("  • boreal blueprint apply bp.yaml"),
        Line::raw(""),
        Line::from(Span::styled(
            "Use j/k or Up/Down to scroll the live YAML preview.",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let left = Paragraph::new(summary_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Blueprint Summary ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(left, panes[0]);

    let yaml_preview = if state.blueprint_yaml.is_empty() {
        "# No blueprint data loaded yet.".to_string()
    } else {
        state.blueprint_yaml.clone()
    };
    let right = Paragraph::new(yaml_preview)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Live Canonical YAML Preview ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .scroll((state.blueprint_scroll, 0));
    frame.render_widget(right, panes[1]);
}

fn render_status_bar(frame: &mut Frame, area: Rect, state: &AppState) {
    let shortcuts =
        " 1-7 Tabs │ / Search │ f Filter │ j/k Move │ p Perms │ s Sources │ ? Help │ q Quit ";
    let queue_str = format!("Queue: {} │ {} ", state.queue_count, state.status_message);

    let line = Line::from(vec![
        Span::styled(shortcuts, Style::default().fg(Color::Black).bg(Color::Gray)),
        Span::raw(" "),
        Span::styled(queue_str, Style::default().fg(Color::Cyan)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

// ============================================================================
// Context Modal Overlays (`p` Permissions, `s` Sources, `?` Help)
// ============================================================================

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

fn render_permissions_overlay(frame: &mut Frame, area: Rect, state: &AppState) {
    let popup = centered_rect(76, 72, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Permissions Matrix [Esc/p to close] ")
        .border_style(Style::default().fg(Color::Cyan));

    let Some(detail) = &state.selected_detail else {
        let p = Paragraph::new("No application selected.").block(block);
        frame.render_widget(p, popup);
        return;
    };

    let mut lines: Vec<Line<'_>> = vec![
        Line::from(vec![
            Span::styled(
                &detail.app.display_name,
                Style::default()
                    .fg(Color::LightCyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  │  "),
            Span::styled(
                detail.trust.confinement.label(),
                Style::default()
                    .fg(confinement_color(detail.trust.confinement))
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::raw(""),
    ];

    if detail.trust.confinement == ConfinementTier::UnsandboxedHost {
        lines.push(Line::from(Span::styled(
            "HOST ACCESS CARD (Unsandboxed Native Package)",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(
            "This package runs directly on the Fedora host without a Flatpak bubblewrap sandbox.",
        ));
        lines.push(Line::from(
            "• Full read/write access to your $HOME directory, network, and Wayland/X11 session.",
        ));
        lines.push(Line::from(format!(
            "• Root install scriptlets: {}",
            if detail.trust.has_root_install_scripts {
                "Yes (RPM install scripts run as root)"
            } else {
                "No"
            }
        )));
    } else {
        let perms_src: &[PermissionEntry] = detail
            .live_flatpak_perms
            .as_ref()
            .map(|e| e.entries.as_slice())
            .unwrap_or(&detail.permissions);

        let portals: Vec<&PermissionEntry> = perms_src
            .iter()
            .filter(|p| p.source == "portal_runtime" || p.perm_category == "portal")
            .collect();
        let statics: Vec<&PermissionEntry> = perms_src
            .iter()
            .filter(|p| p.source != "portal_runtime" && p.perm_category != "portal")
            .collect();

        lines.push(Line::from(Span::styled(
            format!("Dynamic XDG Portals ({}):", portals.len()),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )));
        if portals.is_empty() {
            lines.push(Line::from(
                "  (Handled dynamically on demand via xdg-desktop-portal)",
            ));
        } else {
            for p in portals {
                lines.push(Line::from(format!(
                    "  • {} ({})",
                    p.perm_target, p.access_mode
                )));
            }
        }

        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            format!("Static Sandbox Permissions & Holes ({}):", statics.len()),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )));
        if statics.is_empty() {
            lines.push(Line::from("  None — strict portals-only confinement."));
        } else {
            for p in statics.iter().take(16) {
                let ov = if p.is_overridden { " [override]" } else { "" };
                lines.push(Line::from(format!(
                    "  • [{}] {}={} ({}){ov}",
                    p.risk_tier, p.perm_category, p.perm_target, p.access_mode
                )));
            }
        }
    }

    let p = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
    frame.render_widget(p, popup);
}

fn render_sources_overlay(frame: &mut Frame, area: Rect, state: &AppState) {
    let popup = centered_rect(82, 66, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Source Comparison [Esc/s to close] ")
        .border_style(Style::default().fg(Color::Green));

    let Some(detail) = &state.selected_detail else {
        let p = Paragraph::new("No application selected.").block(block);
        frame.render_widget(p, popup);
        return;
    };

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(5), Constraint::Length(3)])
        .split(inner);

    let header = Row::new([
        "Origin",
        "Kind",
        "Scope",
        "Version",
        "Install Size",
        "Status",
    ])
    .style(
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row<'_>> = detail
        .packages
        .iter()
        .map(|p| {
            let ver = p
                .installed_evr
                .as_deref()
                .or(p.available_evr.as_deref())
                .unwrap_or("-");
            let size = if p.install_bytes > 0 {
                format_bytes(p.install_bytes as u64)
            } else {
                "-".to_string()
            };
            let st = if p.is_installed {
                "installed"
            } else {
                "available"
            };
            Row::new([
                p.origin.clone(),
                p.source_kind.as_str().to_string(),
                p.scope.as_str().to_string(),
                truncate_ellipsis(ver, 18),
                size,
                st.to_string(),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Length(10),
            Constraint::Length(8),
            Constraint::Length(20),
            Constraint::Length(12),
            Constraint::Min(10),
        ],
    )
    .header(header);
    frame.render_widget(table, sections[0]);

    let has_fedora_oci = detail
        .packages
        .iter()
        .any(|p| p.source_kind == SourceKind::Flatpak && p.origin == "fedora");
    let has_flathub = detail
        .packages
        .iter()
        .any(|p| p.source_kind == SourceKind::Flatpak && p.origin == "flathub");
    let hint = if has_fedora_oci && has_flathub {
        format!(
            "Migration Hint: `boreal migrate {} --to flathub` (6-phase zero-data-loss switch)",
            detail.app.canonical_id
        )
    } else {
        format!(
            "Install Hint: `boreal install {} --source <origin>`",
            detail.app.canonical_id
        )
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            hint,
            Style::default().fg(Color::Yellow),
        )))
        .wrap(Wrap { trim: true }),
        sections[1],
    );
}

fn render_help_overlay(frame: &mut Frame, area: Rect) {
    let popup = centered_rect(68, 68, area);
    frame.render_widget(Clear, popup);

    let lines = vec![
        Line::from(Span::styled(
            "Boreal TUI Keyboard Shortcuts",
            Style::default()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from("  1 .. 7          Jump directly to tab (Explore..Blueprints)"),
        Line::from("  Tab / Shift-Tab Cycle tabs forward / backward"),
        Line::from("  /               Focus instant live search bar (<10ms)"),
        Line::from("  f               Cycle filter pill (All → Verified → FOSS → CLI → Installed)"),
        Line::from("  j / k / ↑ / ↓   Navigate list or scroll Blueprint YAML"),
        Line::from("  PgUp / PgDn     Jump 10 items"),
        Line::from("  p               Toggle Permissions Matrix overlay (Portals vs Static Holes)"),
        Line::from("  s               Toggle Source Comparison & Migration overlay"),
        Line::from("  ?               Toggle this Keyboard Help overlay"),
        Line::from("  Esc             Close overlay, exit search focus, or clear query"),
        Line::from("  q / Ctrl-C      Quit Boreal TUI"),
    ];

    let p = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Keyboard Help [Esc/? to close] ")
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(p, popup);
}

fn trust_color(tier: TrustTier) -> Color {
    match tier {
        TrustTier::Tier1OfficialOrVerifiedFoss => Color::Green,
        TrustTier::Tier2VerifiedUpstreamBinary => Color::Cyan,
        TrustTier::Tier3CommunityPackaged => Color::Yellow,
        TrustTier::Tier4UnreviewedThirdParty => Color::LightRed,
        TrustTier::Tier5UnverifiedLocal => Color::Red,
    }
}

fn confinement_color(tier: ConfinementTier) -> Color {
    match tier {
        ConfinementTier::StrictSandbox => Color::Green,
        ConfinementTier::ScopedSandboxTight => Color::LightGreen,
        ConfinementTier::ScopedSandboxBroad => Color::Yellow,
        ConfinementTier::EscapeCapableSandbox => Color::LightRed,
        ConfinementTier::UnsandboxedHost => Color::Red,
        ConfinementTier::Unknown => Color::DarkGray,
    }
}

fn wayland_color(fit: WaylandFit) -> Color {
    match fit {
        WaylandFit::WaylandNative => Color::Green,
        WaylandFit::WaylandReadyNeedsToggle => Color::Yellow,
        WaylandFit::XWaylandLegacy => Color::LightRed,
        WaylandFit::TerminalOrHeadless => Color::Cyan,
        WaylandFit::Unknown => Color::Gray,
    }
}
