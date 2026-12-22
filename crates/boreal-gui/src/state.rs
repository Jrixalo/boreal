// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared application state, ViewMode / NavPage enums, SearchDebounceState,
//! Activity Queue model, YAML curated storefront loader, formatting helpers,
//! and background async/search runtime bridge.

use crate::daemon_client::DaemonClient;
use crate::perf::LaunchTarget;
use crate::sudo_askpass::{SudoPromptHandle, attach_ui_prompt_loop};
use crate::views::vendor_apps::{VendorApp, load_vendor_apps};
use crate::views::widgets::{plain_action_row, plain_toast};
use boreal_backends::{CoexistenceBackupEntry, CoexistenceBackupStore};
use boreal_core::{
    BorealPaths, CatalogDb, CliOverlayEntry, ConfinementTier, HomeCardDto, HostProfile,
    SearchEngine, SearchFilters, SearchHit, StateDb, TrustTier, WaylandFit, source_bits,
};
use boreal_media::{GpuRenderDecision, LocalIconResolver, decode_rgba_safe};
use directories::BaseDirs;
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Number of decoded card icons swapped onto GTK widgets per frame tick (Frames 2–5).
pub const ICON_SWAP_CHUNK_SIZE: usize = 12;

/// Maximum cached textures kept in RAM before evicting the least recently used entries.
const MAX_TEXTURE_CACHE_ENTRIES: usize = 256;

/// Persisted user color scheme preference (`~/.config/boreal/ui-settings.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiColorScheme {
    #[default]
    System,
    Dark,
    Light,
}

impl UiColorScheme {
    pub fn as_action_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_action_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "Follow Desktop System",
            Self::Dark => "JX Dark (Coral & Cream)",
            Self::Light => "JX Light (Warm Paper)",
        }
    }

    pub fn icon_name(self) -> &'static str {
        match self {
            Self::System => "boreal-theme-auto-symbolic",
            Self::Dark => "boreal-moon-symbolic",
            Self::Light => "boreal-sun-symbolic",
        }
    }

    pub fn apply_to_style_manager(self) {
        let sm = adw::StyleManager::default();
        let scheme = match self {
            Self::System => adw::ColorScheme::Default,
            Self::Dark => adw::ColorScheme::ForceDark,
            Self::Light => adw::ColorScheme::ForceLight,
        };
        sm.set_color_scheme(scheme);
    }
}

/// Persisted GUI preferences stored at `~/.config/boreal/ui-settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSettings {
    #[serde(default)]
    pub color_scheme: UiColorScheme,
    #[serde(default)]
    pub default_power_mode: bool,
    #[serde(default = "default_true")]
    pub show_status_bar: bool,
    /// Explore landing tab: a curated tab id, or `"categories"`.
    #[serde(default)]
    pub default_explore_tab: String,
    /// Sync the catalog automatically once after Frame-1 (default off: zero idle RAM).
    #[serde(default)]
    pub auto_sync_on_start: bool,
    /// Include library/runtime apps in headerbar search and category counts.
    #[serde(default)]
    pub search_include_libraries: bool,
    /// Whether the first-launch welcome screen has been acknowledged for this profile.
    #[serde(default)]
    pub welcome_acknowledged: bool,
}

fn default_true() -> bool {
    true
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            color_scheme: UiColorScheme::System,
            default_power_mode: false,
            show_status_bar: true,
            default_explore_tab: String::new(),
            auto_sync_on_start: false,
            search_include_libraries: false,
            welcome_acknowledged: false,
        }
    }
}

impl UiSettings {
    pub fn load_for_paths(paths: &BorealPaths) -> Self {
        let path = paths.config_dir.join("ui-settings.json");
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        // Profiles created before the welcome screen existed are treated as acknowledged
        // once, so upgrading never repeatedly interrupts existing users.
        if let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(obj) = value.as_object_mut()
                && !obj.contains_key("welcome_acknowledged")
            {
                obj.insert(
                    "welcome_acknowledged".to_string(),
                    serde_json::Value::Bool(true),
                );
            }
            if let Ok(parsed) = serde_json::from_value::<Self>(value) {
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save_for_paths(&self, paths: &BorealPaths) -> std::io::Result<()> {
        std::fs::create_dir_all(&paths.config_dir)?;
        let target = paths.config_dir.join("ui-settings.json");
        let tmp = paths.config_dir.join(".ui-settings.json.tmp");
        let payload = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&tmp, payload)?;
        std::fs::rename(&tmp, &target)?;
        Ok(())
    }
}

/// Progressive disclosure mode toggled globally via `Ctrl+Shift+D`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Standard,
    Power,
}

impl ViewMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Standard => Self::Power,
            Self::Power => Self::Standard,
        }
    }

    pub fn is_power(self) -> bool {
        matches!(self, Self::Power)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Power => "Power",
        }
    }
}

/// Top-level navigation destinations in the left sidebar rail (`Alt+1`..`Alt+7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavPage {
    Explore,
    Installed,
    Updates,
    CliDev,
    StorageHealth,
    HistoryRecovery,
    Blueprints,
}

impl NavPage {
    pub const ALL: [Self; 7] = [
        Self::Explore,
        Self::Installed,
        Self::Updates,
        Self::CliDev,
        Self::StorageHealth,
        Self::HistoryRecovery,
        Self::Blueprints,
    ];

    pub fn as_id(self) -> &'static str {
        match self {
            Self::Explore => "explore",
            Self::Installed => "installed",
            Self::Updates => "updates",
            Self::CliDev => "cli-dev",
            Self::StorageHealth => "storage-health",
            Self::HistoryRecovery => "history-recovery",
            Self::Blueprints => "blueprints",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Explore => "Explore",
            Self::Installed => "Installed",
            Self::Updates => "Updates",
            Self::CliDev => "CLI & Dev Tools",
            Self::StorageHealth => "Storage & Health",
            Self::HistoryRecovery => "History & Recovery",
            Self::Blueprints => "Blueprints",
        }
    }

    pub fn icon_name(self) -> &'static str {
        match self {
            Self::Explore => "boreal-explore-symbolic",
            Self::Installed => "boreal-installed-symbolic",
            Self::Updates => "boreal-updates-symbolic",
            Self::CliDev => "boreal-terminal-symbolic",
            Self::StorageHealth => "boreal-doctor-symbolic",
            Self::HistoryRecovery => "boreal-history-symbolic",
            Self::Blueprints => "boreal-blueprint-symbolic",
        }
    }

    pub fn is_power_only(self) -> bool {
        matches!(
            self,
            Self::CliDev | Self::HistoryRecovery | Self::Blueprints
        )
    }

    pub fn from_shortcut_index(idx: u8) -> Option<Self> {
        match idx {
            1 => Some(Self::Explore),
            2 => Some(Self::Installed),
            3 => Some(Self::Updates),
            4 => Some(Self::CliDev),
            5 => Some(Self::StorageHealth),
            6 => Some(Self::HistoryRecovery),
            7 => Some(Self::Blueprints),
            _ => None,
        }
    }
}

/// Generation-guarded 16 ms search debounce tracker (unit-testable without a display).
#[derive(Debug)]
pub struct SearchDebounceState {
    generation: AtomicU64,
    latest_query: Mutex<String>,
    debounce_ms: u64,
}

impl Default for SearchDebounceState {
    fn default() -> Self {
        Self::new(16)
    }
}

impl SearchDebounceState {
    pub fn new(debounce_ms: u64) -> Self {
        Self {
            generation: AtomicU64::new(0),
            latest_query: Mutex::new(String::new()),
            debounce_ms,
        }
    }

    pub fn debounce_ms(&self) -> u64 {
        self.debounce_ms
    }

    /// Record a new query string and return the monotonically increasing generation number.
    pub fn bump(&self, query: &str) -> u64 {
        if let Ok(mut guard) = self.latest_query.lock() {
            *guard = query.to_string();
        }
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    #[allow(dead_code)]
    pub fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn is_current(&self, gen_id: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == gen_id
    }

    #[allow(dead_code)]
    pub fn latest_query(&self) -> String {
        self.latest_query
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

/// Curated storefront tab definition loaded from `data/curated.d/*.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedTab {
    #[serde(default = "default_schema_v1")]
    pub schema_version: u32,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub order: i32,
    #[serde(default = "default_audience")]
    pub audience: String,
    #[serde(default)]
    pub hero: Option<CuratedHero>,
    #[serde(default)]
    pub sections: Vec<CuratedSection>,
}

fn default_schema_v1() -> u32 {
    1
}

fn default_audience() -> String {
    "all".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedHero {
    pub app_id: String,
    pub headline: String,
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub accent_color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuratedSection {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub layout: String,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub cli_tools: Vec<String>,
    #[serde(default)]
    pub vendor_apps: Vec<String>,
}

/// Ordered candidate directories for curated storefront YAML tabs (highest precedence first).
pub fn curated_search_dirs(paths: &BorealPaths) -> Vec<PathBuf> {
    let mut raw = Vec::new();
    raw.push(paths.config_dir.join("curated.d"));
    raw.push(paths.data_dir.join("curated.d"));
    if let Some(base) = BaseDirs::new() {
        raw.push(base.config_dir().join("boreal/curated.d"));
    }
    raw.push(PathBuf::from("/etc/boreal/curated.d"));
    raw.push(PathBuf::from("/usr/share/boreal/curated.d"));
    raw.push(PathBuf::from("data/curated.d"));
    raw.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/curated.d"));

    let mut deduped = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for dir in raw {
        let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.insert(key) {
            deduped.push(dir);
        }
    }
    deduped
}

/// Existing directories to monitor via `gio::File::monitor_directory` for live YAML reloads.
pub fn curated_watch_dirs(paths: &BorealPaths) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in curated_search_dirs(paths) {
        if dir.is_dir() {
            out.push(dir);
        }
    }
    out
}

/// Load curated storefront YAML tabs from XDG/system/dev `curated.d/` directories,
/// with a built-in fallback if no YAML files exist on disk.
#[cfg(test)]
pub fn load_curated_tabs() -> Vec<CuratedTab> {
    load_curated_tabs_for_paths(&BorealPaths::resolve())
}

/// Load curated storefront YAML tabs honoring an explicit [`BorealPaths`] config root.
pub fn load_curated_tabs_for_paths(paths: &BorealPaths) -> Vec<CuratedTab> {
    let dirs = curated_search_dirs(paths);

    let mut by_id: HashMap<String, CuratedTab> = HashMap::new();
    // Iterate lowest-precedence first so user/etc overrides take precedence.
    for dir in dirs.into_iter().rev() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut yaml_files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                        e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml")
                    })
            })
            .collect();
        yaml_files.sort();

        for path in yaml_files {
            if let Ok(raw) = std::fs::read_to_string(&path)
                && let Ok(tab) = serde_saphyr::from_str::<CuratedTab>(&raw)
            {
                by_id.insert(tab.id.clone(), tab);
            }
        }
    }

    if by_id.is_empty() {
        return vec![builtin_fallback_curated_tab()];
    }

    let mut tabs: Vec<CuratedTab> = by_id.into_values().collect();
    tabs.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.title.cmp(&b.title)));
    tabs
}

fn builtin_fallback_curated_tab() -> CuratedTab {
    CuratedTab {
        schema_version: 1,
        id: "featured".to_string(),
        title: "Featured".to_string(),
        subtitle: "Open-source software for Linux desktops".to_string(),
        icon: Some("boreal-featured-symbolic".to_string()),
        order: 10,
        audience: "all".to_string(),
        hero: Some(CuratedHero {
            app_id: "org.mozilla.firefox".to_string(),
            headline: "Firefox".to_string(),
            tagline:
                "Open-source web browser with native Wayland support and built-in tracking protection"
                    .to_string(),
            accent_color: Some("#FF7055".to_string()),
        }),
        sections: vec![CuratedSection {
            id: "editors-picks".to_string(),
            title: "Picked for You".to_string(),
            subtitle: "Well-maintained desktop applications for daily work".to_string(),
            layout: "grid".to_string(),
            badge: Some("Verified FOSS".to_string()),
            apps: vec![
                "org.mozilla.firefox".to_string(),
                "org.libreoffice.LibreOffice".to_string(),
                "org.gimp.GIMP".to_string(),
                "com.obsproject.Studio".to_string(),
                "org.blender.Blender".to_string(),
                "org.keepassxc.KeePassXC".to_string(),
            ],
            cli_tools: Vec::new(),
            vendor_apps: Vec::new(),
        }],
    }
}

/// Load curated CLI overlay metadata (`data/cli-overlay.json`) for instant CLI browsing.
pub fn load_cli_overlay() -> Vec<CliOverlayEntry> {
    let mut candidates = vec![PathBuf::from("/usr/share/boreal/cli-overlay.json")];
    if let Some(base) = BaseDirs::new() {
        candidates.push(base.data_dir().join("boreal/cli-overlay.json"));
    }
    candidates.push(PathBuf::from("data/cli-overlay.json"));
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/cli-overlay.json"));
    for p in candidates {
        if p.is_file()
            && let Ok(raw) = std::fs::read_to_string(&p)
            && let Ok(entries) = serde_json::from_str::<Vec<CliOverlayEntry>>(&raw)
        {
            return entries;
        }
    }
    const FALLBACK_CLI_OVERLAY_JSON: &str = include_str!("../../../data/cli-overlay.json");
    serde_json::from_str(FALLBACK_CLI_OVERLAY_JSON).unwrap_or_default()
}

/// Lifecycle state for a background job shown in the persistent Activity Queue footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Paused,
    Succeeded,
    Failed,
    Canceled,
}

#[derive(Debug, Clone)]
pub struct ActivityJob {
    pub id: u64,
    pub title: String,
    pub backend: String,
    pub phase: String,
    pub progress: f64,
    pub rate_bps: Option<u64>,
    pub status: JobStatus,
    pub cancellable: bool,
    pub pausable: bool,
}

#[derive(Debug, Default)]
pub struct ActivityQueueModel {
    next_id: u64,
    pub jobs: Vec<ActivityJob>,
    pub console_lines: Vec<String>,
}

impl ActivityQueueModel {
    pub fn start_job(&mut self, title: impl Into<String>, backend: impl Into<String>) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let title = title.into();
        let backend = backend.into();
        self.append_console(format!("[#{id} {backend}] Started: {title}"));
        self.jobs.insert(
            0,
            ActivityJob {
                id,
                title,
                backend,
                phase: "Running".to_string(),
                progress: 0.12,
                rate_bps: None,
                status: JobStatus::Running,
                cancellable: true,
                pausable: false,
            },
        );
        if self.jobs.len() > 25 {
            self.jobs.truncate(25);
        }
        id
    }

    pub fn update_job(&mut self, id: u64, phase: &str, progress: f64, rate_bps: Option<u64>) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id)
            && matches!(job.status, JobStatus::Running | JobStatus::Paused)
        {
            job.phase = phase.to_string();
            job.progress = progress.clamp(0.0, 1.0);
            job.rate_bps = rate_bps;
        }
    }

    pub fn finish_job(&mut self, id: u64, ok: bool, summary: &str) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            // Never overwrite an explicit user cancellation with Succeeded/Failed.
            if job.status == JobStatus::Canceled {
                return;
            }
            job.status = if ok {
                JobStatus::Succeeded
            } else {
                JobStatus::Failed
            };
            job.progress = if ok { 1.0 } else { job.progress };
            job.phase = summary.to_string();
            job.cancellable = false;
            job.pausable = false;
        }
        let tag = if ok { "OK" } else { "ERR" };
        self.append_console(format!("[#{id} {tag}] {summary}"));
    }

    pub fn toggle_pause(&mut self, id: u64) -> Option<JobStatus> {
        let job = self.jobs.iter_mut().find(|j| j.id == id)?;
        match job.status {
            JobStatus::Running => {
                job.status = JobStatus::Paused;
                job.phase = "Paused".to_string();
            }
            JobStatus::Paused => {
                job.status = JobStatus::Running;
                job.phase = "Resumed".to_string();
            }
            _ => {}
        }
        let st = job.status;
        self.append_console(format!("[#{id}] Status -> {st:?}"));
        Some(st)
    }

    pub fn cancel_job(&mut self, id: u64) -> bool {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id)
            && job.cancellable
            && matches!(job.status, JobStatus::Running | JobStatus::Paused)
        {
            job.status = JobStatus::Canceled;
            job.phase = "Canceled by user".to_string();
            job.cancellable = false;
            job.pausable = false;
            self.append_console(format!("[#{id}] Canceled by user"));
            return true;
        }
        false
    }

    pub fn append_console(&mut self, line: String) {
        self.console_lines.push(line);
        if self.console_lines.len() > 400 {
            let drain = self.console_lines.len() - 400;
            self.console_lines.drain(0..drain);
        }
    }

    pub fn active_count(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| matches!(j.status, JobStatus::Running | JobStatus::Paused))
            .count()
    }

    pub fn active_job(&self) -> Option<&ActivityJob> {
        self.jobs
            .iter()
            .find(|j| matches!(j.status, JobStatus::Running | JobStatus::Paused))
    }

    pub fn summary_line(&self) -> String {
        if let Some(job) = self.active_job() {
            let pct = (job.progress * 100.0).round() as u32;
            let rate = job
                .rate_bps
                .map(|b| format!(" · {}/s", format_bytes(b)))
                .unwrap_or_default();
            let extra = self.active_count().saturating_sub(1);
            let extra_str = if extra > 0 {
                format!(" · +{extra} queued")
            } else {
                String::new()
            };
            format!("{} — {} ({}%{rate}){extra_str}", job.title, job.phase, pct)
        } else if let Some(last) = self.jobs.first() {
            format!("Last: {} ({})", last.title, last.phase)
        } else {
            "Ready · 0 background tasks".to_string()
        }
    }
}

/// UI widget handles for updating the persistent Desktop Status Bar & Activity Drawer.
/// The expanded drawer (`queue_list`, `console_view`, `console_buffer`) is constructed lazily on
/// first expand so Frame-0 never realizes a hidden `gtk4::TextView` or monospace font!
#[derive(Clone)]
pub struct ActivityUiHandles {
    pub status_bar: gtk4::Box,
    pub status_dot: gtk4::Box,
    pub summary_label: gtk4::Label,
    pub progress_bar: gtk4::ProgressBar,
    pub toggle_pill_label: gtk4::Label,
    pub catalog_status_label: gtk4::Label,
    pub theme_status_icon: gtk4::Image,
    pub pause_btn: gtk4::Button,
    pub cancel_btn: gtk4::Button,
    pub drawer_widgets: Rc<RefCell<Option<(gtk4::ListBox, gtk4::TextView, gtk4::TextBuffer)>>>,
}

/// Adapter letting `boreal_backends::CoexistenceManager` persist backups directly in `StateDb`.
pub struct StateDbBackupStore {
    db: StateDb,
}

impl StateDbBackupStore {
    pub fn open(paths: &BorealPaths) -> anyhow::Result<Self> {
        Ok(Self {
            db: StateDb::open(paths)?,
        })
    }
}

impl CoexistenceBackupStore for StateDbBackupStore {
    fn get_backup(&self, key: &str) -> anyhow::Result<Option<CoexistenceBackupEntry>> {
        Ok(self
            .db
            .get_coexistence_backup(key)?
            .map(|b| CoexistenceBackupEntry {
                key: b.key,
                orig_value: b.orig_value,
                saved_at: b.saved_at,
            }))
    }

    fn set_backup(&mut self, key: &str, orig_value: &str) -> anyhow::Result<()> {
        let now = jiff::Timestamp::now().as_second();
        self.db.save_coexistence_backup(key, orig_value, now)?;
        Ok(())
    }

    fn delete_backup(&mut self, key: &str) -> anyhow::Result<()> {
        self.db.remove_coexistence_backup(key)?;
        Ok(())
    }
}

/// Request sent to the dedicated background search worker thread.
pub struct SearchWorkItem {
    pub generation: u64,
    pub query: String,
    pub filters: SearchFilters,
    pub reply: tokio::sync::oneshot::Sender<(u64, Result<Vec<SearchHit>, String>)>,
}

/// Wrapper callback around `rusqlite::InterruptHandle::interrupt()` so `boreal-gui`
/// cancels superseded search queries in `<0.2 ms` without importing `rusqlite` directly.
pub type InterruptCallback = Arc<dyn Fn() + Send + Sync>;

pub struct BackgroundSearchClient {
    tx: std::sync::mpsc::Sender<SearchWorkItem>,
    interrupt: Arc<Mutex<Option<InterruptCallback>>>,
    reload_flag: Arc<std::sync::atomic::AtomicBool>,
}

impl BackgroundSearchClient {
    pub fn spawn(paths: BorealPaths) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<SearchWorkItem>();
        let interrupt: Arc<Mutex<Option<InterruptCallback>>> = Arc::new(Mutex::new(None));
        let reload_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let interrupt_bg = Arc::clone(&interrupt);
        let reload_bg = Arc::clone(&reload_flag);

        let _ = std::thread::Builder::new()
            .name("boreal-search".to_string())
            .spawn(move || {
                let engine = SearchEngine::new();
                let mut catalog: Option<CatalogDb> = None;

                while let Ok(mut item) = rx.recv() {
                    // Drain any superseded requests already queued in channel.
                    while let Ok(newer) = rx.try_recv() {
                        item = newer;
                    }

                    if reload_bg.swap(false, Ordering::SeqCst) || catalog.is_none() {
                        catalog = CatalogDb::open_current(&paths).ok();
                        if let Some(ref db) = catalog {
                            let handle = db.interrupt_handle();
                            if let Ok(mut guard) = interrupt_bg.lock() {
                                *guard = Some(Arc::new(move || {
                                    handle.interrupt();
                                }));
                            }
                        }
                    }

                    let res = match catalog.as_ref() {
                        Some(db) => engine
                            .search(db, &item.query, &item.filters)
                            .map_err(|e| e.to_string()),
                        None => Ok(Vec::new()),
                    };

                    let _ = item.reply.send((item.generation, res));
                }
            });

        Self {
            tx,
            interrupt,
            reload_flag,
        }
    }

    /// Cancel any in-flight SQLite search query in `<0.2 ms` and submit a new search request.
    pub fn query(
        &self,
        generation: u64,
        query: String,
        filters: SearchFilters,
    ) -> tokio::sync::oneshot::Receiver<(u64, Result<Vec<SearchHit>, String>)> {
        if let Ok(guard) = self.interrupt.lock()
            && let Some(cb) = guard.as_ref()
        {
            cb();
        }
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        let _ = self.tx.send(SearchWorkItem {
            generation,
            query,
            filters,
            reply: reply_tx,
        });
        reply_rx
    }

    pub fn request_reload(&self) {
        self.reload_flag.store(true, Ordering::SeqCst);
    }
}

/// Deferred icon decode request queued on Frame-0 and decoded strictly AFTER Frame-1 paint.
pub struct DeferredIconRequest {
    pub image: glib::WeakRef<gtk4::Image>,
    pub local_path: Option<String>,
    pub canonical_id: String,
    pub origin_hint: Option<String>,
    pub pixel_size: i32,
    pub cache_key: String,
}

enum DecodedIconPayload {
    Rgba {
        width: i32,
        height: i32,
        bytes: Vec<u8>,
    },
    Path(PathBuf),
}

struct ReadyIconSwap {
    cache_key: String,
    payload: DecodedIconPayload,
    targets: Vec<glib::WeakRef<gtk4::Image>>,
}

/// Live deep-link / sideload route handler registered by the main window.
pub type RouteHandler = Rc<dyn Fn(LaunchTarget)>;

/// Tokio runtime wrapper that shuts down in the background on drop so closing the window
/// never blocks process exit waiting on slow `spawn_blocking` DNF5/Flatpak/fwupd probes.
struct BackgroundRuntime(Option<tokio::runtime::Runtime>);

impl BackgroundRuntime {
    fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("boreal-async")
            .build()
            .expect("failed to build boreal-gui background tokio runtime");
        Self(Some(rt))
    }

    fn handle(&self) -> Option<tokio::runtime::Handle> {
        self.0.as_ref().map(|rt| rt.handle().clone())
    }

    fn shutdown(&mut self) {
        if let Some(rt) = self.0.take() {
            rt.shutdown_background();
        }
    }
}

impl Drop for BackgroundRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Live navigation handler registered by the main window.
pub type NavPageHandler = Rc<dyn Fn(NavPage)>;

/// Shared GTK-thread application context passed to all views (`Rc<AppContext>`).
pub struct AppContext {
    pub paths: BorealPaths,
    pub gpu_decision: GpuRenderDecision,
    pub ui_settings: RefCell<UiSettings>,
    pub catalog: RefCell<Option<CatalogDb>>,
    pub home_cards: RefCell<Vec<HomeCardDto>>,
    pub curated_tabs: RefCell<Vec<CuratedTab>>,
    cli_overlay: OnceLock<Arc<Vec<CliOverlayEntry>>>,
    vendor_apps: OnceLock<Arc<Vec<VendorApp>>>,
    pub host_profile: RefCell<Option<HostProfile>>,
    pub view_mode: Cell<ViewMode>,
    pub daemon_active: Cell<bool>,
    frame1_painted: Cell<bool>,
    post_frame1_hooks: RefCell<Vec<Box<dyn FnOnce()>>>,
    deferred_icons: RefCell<Vec<DeferredIconRequest>>,
    icon_drain_scheduled: Cell<bool>,
    ready_icon_swaps: RefCell<VecDeque<ReadyIconSwap>>,
    icon_swap_scheduled: Cell<bool>,
    pub curated_monitors: RefCell<Vec<gio::FileMonitor>>,
    icon_resolver: Arc<OnceLock<Arc<LocalIconResolver>>>,
    texture_cache: RefCell<HashMap<String, gdk::Texture>>,
    texture_cache_order: RefCell<VecDeque<String>>,
    pub search_debounce: Arc<SearchDebounceState>,
    search_client: OnceLock<BackgroundSearchClient>,
    pub activity_model: RefCell<ActivityQueueModel>,
    pub activity_ui: RefCell<Option<ActivityUiHandles>>,
    cancel_callbacks: RefCell<HashMap<u64, Box<dyn FnOnce()>>>,
    daemon_tx_ids: RefCell<HashMap<u64, String>>,
    sync_in_flight: Cell<bool>,
    pub toast_overlay: adw::ToastOverlay,
    pub nav_view: adw::NavigationView,
    window: glib::WeakRef<adw::ApplicationWindow>,
    route_handler: RefCell<Option<RouteHandler>>,
    nav_page_handler: RefCell<Option<NavPageHandler>>,
    pub pending_blueprint_path: RefCell<Option<String>>,
    pub updates_badge: RefCell<Option<gtk4::Label>>,
    on_catalog_reloaded: RefCell<HashMap<String, Rc<dyn Fn()>>>,
    on_tx_finished: RefCell<HashMap<String, Rc<dyn Fn()>>>,
    sudo_handle: SudoPromptHandle,
    explore_category_dd: RefCell<Option<glib::WeakRef<gtk4::DropDown>>>,
    tokio_rt: RefCell<Option<BackgroundRuntime>>,
}

impl AppContext {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        paths: BorealPaths,
        gpu_decision: GpuRenderDecision,
        ui_settings: UiSettings,
        catalog: Option<CatalogDb>,
        home_cards: Vec<HomeCardDto>,
        curated_tabs: Vec<CuratedTab>,
        toast_overlay: adw::ToastOverlay,
        nav_view: adw::NavigationView,
    ) -> Rc<Self> {
        let curated_tabs = if curated_tabs.is_empty() {
            load_curated_tabs_for_paths(&paths)
        } else {
            curated_tabs
        };
        let initial_mode = if ui_settings.default_power_mode {
            ViewMode::Power
        } else {
            ViewMode::Standard
        };
        let (sudo_handle, sudo_ui_rx) = SudoPromptHandle::new_channel();
        let ctx = Rc::new(Self {
            paths,
            gpu_decision,
            ui_settings: RefCell::new(ui_settings),
            catalog: RefCell::new(catalog),
            home_cards: RefCell::new(home_cards),
            curated_tabs: RefCell::new(curated_tabs),
            cli_overlay: OnceLock::new(),
            vendor_apps: OnceLock::new(),
            host_profile: RefCell::new(None),
            view_mode: Cell::new(initial_mode),
            daemon_active: Cell::new(false),
            frame1_painted: Cell::new(false),
            post_frame1_hooks: RefCell::new(Vec::new()),
            deferred_icons: RefCell::new(Vec::new()),
            icon_drain_scheduled: Cell::new(false),
            ready_icon_swaps: RefCell::new(VecDeque::new()),
            icon_swap_scheduled: Cell::new(false),
            curated_monitors: RefCell::new(Vec::new()),
            icon_resolver: Arc::new(OnceLock::new()),
            texture_cache: RefCell::new(HashMap::new()),
            texture_cache_order: RefCell::new(VecDeque::new()),
            search_debounce: Arc::new(SearchDebounceState::default()),
            search_client: OnceLock::new(),
            activity_model: RefCell::new(ActivityQueueModel::default()),
            activity_ui: RefCell::new(None),
            cancel_callbacks: RefCell::new(HashMap::new()),
            daemon_tx_ids: RefCell::new(HashMap::new()),
            sync_in_flight: Cell::new(false),
            toast_overlay,
            nav_view,
            window: glib::WeakRef::new(),
            route_handler: RefCell::new(None),
            nav_page_handler: RefCell::new(None),
            pending_blueprint_path: RefCell::new(None),
            updates_badge: RefCell::new(None),
            on_catalog_reloaded: RefCell::new(HashMap::new()),
            on_tx_finished: RefCell::new(HashMap::new()),
            sudo_handle,
            explore_category_dd: RefCell::new(None),
            tokio_rt: RefCell::new(None),
        });
        attach_ui_prompt_loop(Rc::downgrade(&ctx), sudo_ui_rx);
        ctx
    }

    /// Return a thread-safe `SudoPromptHandle` for executing privileged `sudo -A` actions from
    /// background Tokio tasks with native in-window Libadwaita password prompts.
    pub fn sudo(&self) -> SudoPromptHandle {
        self.sudo_handle.clone()
    }

    /// Register the Explore Filters-bar category dropdown so category tiles can drive it.
    pub fn set_explore_category_dropdown(&self, dd: &gtk4::DropDown) {
        *self.explore_category_dd.borrow_mut() = Some(dd.downgrade());
    }

    /// Select a category bucket in the Explore dropdown (index 0 = All, 1.. = buckets).
    /// Triggers the dropdown's notify handler, which re-renders filtered results.
    pub fn set_explore_category_selection(&self, index: u32) {
        if let Some(dd) = self
            .explore_category_dd
            .borrow()
            .as_ref()
            .and_then(|w| w.upgrade())
        {
            dd.set_selected(index);
        }
    }

    /// Store a weak reference to the main window (avoids an `Rc` -> `ApplicationWindow` -> `Rc` leak).
    pub fn set_window(&self, win: &adw::ApplicationWindow) {
        self.window.set(Some(win));
    }

    /// Upgrade the main window reference if it is still alive.
    pub fn window(&self) -> Option<adw::ApplicationWindow> {
        self.window.upgrade()
    }

    /// Upgrade the main window as a `gtk4::Widget` suitable for `adw::Dialog::present`.
    pub fn window_widget(&self) -> Option<gtk4::Widget> {
        self.window().map(|w| w.upcast::<gtk4::Widget>())
    }

    /// Register the live deep-link / sideload route handler used by single-instance `connect_open`.
    pub fn set_route_handler(&self, handler: RouteHandler) {
        *self.route_handler.borrow_mut() = Some(handler);
    }

    /// Route a `LaunchTarget` into the already-open window.
    pub fn route_target(&self, target: LaunchTarget) {
        if matches!(target, LaunchTarget::None) {
            return;
        }
        let handler = self.route_handler.borrow().clone();
        if let Some(cb) = handler {
            cb(target);
        }
    }

    /// Register the live top-level navigation page switcher used by dialogs and actions.
    pub fn set_nav_page_handler(&self, handler: NavPageHandler) {
        *self.nav_page_handler.borrow_mut() = Some(handler);
    }

    /// Navigate to a top-level destination page in the main shell.
    pub fn navigate_to_page(&self, page: NavPage) {
        let handler = self.nav_page_handler.borrow().clone();
        if let Some(cb) = handler {
            cb(page);
        }
    }

    /// Apply and persist an updated `UiColorScheme`, synchronizing window actions & status bar.
    pub fn set_color_scheme(&self, scheme: UiColorScheme) {
        scheme.apply_to_style_manager();
        {
            let mut settings = self.ui_settings.borrow_mut();
            settings.color_scheme = scheme;
            let _ = settings.save_for_paths(&self.paths);
        }
        if let Some(win) = self.window() {
            let _ = gtk4::prelude::WidgetExt::activate_action(
                &win,
                "win.sync-theme-state",
                Some(&scheme.as_action_str().to_variant()),
            );
        }
        self.sync_activity_ui();
    }

    /// Toggle and persist status bar visibility.
    pub fn set_status_bar_visible(&self, visible: bool) {
        {
            let mut settings = self.ui_settings.borrow_mut();
            settings.show_status_bar = visible;
            let _ = settings.save_for_paths(&self.paths);
        }
        self.sync_activity_ui();
    }

    /// Number of decoded textures currently resident in the bounded RAM LRU cache.
    pub fn texture_cache_len(&self) -> usize {
        self.texture_cache.borrow().len()
    }

    /// Clear decoded icon textures from RAM and return the evicted count.
    pub fn clear_texture_cache(&self) -> usize {
        let count = self.texture_cache.borrow().len();
        self.texture_cache.borrow_mut().clear();
        self.texture_cache_order.borrow_mut().clear();
        count
    }

    /// Retrieve a cached icon texture and refresh its recency in the bounded LRU queue.
    pub fn get_cached_texture(&self, key: &str) -> Option<gdk::Texture> {
        let tex = self.texture_cache.borrow().get(key).cloned()?;
        let mut order = self.texture_cache_order.borrow_mut();
        if let Some(pos) = order.iter().position(|k| k == key) {
            order.remove(pos);
        }
        order.push_back(key.to_string());
        Some(tex)
    }

    fn insert_cached_texture(&self, key: String, tex: gdk::Texture) {
        let mut cache = self.texture_cache.borrow_mut();
        let mut order = self.texture_cache_order.borrow_mut();

        if cache.contains_key(&key) {
            if let Some(pos) = order.iter().position(|k| k == &key) {
                order.remove(pos);
            }
        } else {
            while cache.len() >= MAX_TEXTURE_CACHE_ENTRIES {
                let Some(evict) = order.pop_front() else {
                    break;
                };
                cache.remove(&evict);
            }
        }
        order.push_back(key.clone());
        cache.insert(key, tex);
    }

    /// Lazily spawn the background search worker thread on first search query (zero Frame-0 threads).
    pub fn search_client(&self) -> &BackgroundSearchClient {
        self.search_client
            .get_or_init(|| BackgroundSearchClient::spawn(self.paths.clone()))
    }

    /// Returns `true` strictly after Frame-1 `after-paint` has completed.
    pub fn is_frame1_painted(&self) -> bool {
        self.frame1_painted.get()
    }

    /// Register work that MUST run strictly AFTER Frame-1 `after-paint` (e.g., below-the-fold
    /// sections and `gio::FileMonitor` setup). Runs on idle immediately if Frame-1 already painted.
    pub fn schedule_after_frame1(&self, hook: impl FnOnce() + 'static) {
        if self.frame1_painted.get() {
            glib::idle_add_local_once(hook);
        } else {
            self.post_frame1_hooks.borrow_mut().push(Box::new(hook));
        }
    }

    /// Called once from `frame_clock.connect_after_paint` after Frame-1 is on screen.
    pub fn mark_frame1_painted(self: &Rc<Self>) {
        if self.frame1_painted.replace(true) {
            return;
        }
        let hooks: Vec<Box<dyn FnOnce()>> =
            std::mem::take(&mut *self.post_frame1_hooks.borrow_mut());
        for hook in hooks {
            hook();
        }
        // First-launch welcome is shown once per profile; network auto-sync waits until the
        // user has dismissed it (and thus had a chance to read the privacy information).
        let needs_welcome = !self.ui_settings.borrow().welcome_acknowledged;
        if needs_welcome {
            crate::views::legal::open_welcome_dialog(self);
        } else if self.ui_settings.borrow().auto_sync_on_start {
            self.trigger_catalog_sync();
        }
        self.schedule_deferred_icon_decode();
    }

    /// Persist the welcome acknowledgement and start deferred auto-sync if configured.
    pub fn acknowledge_welcome(self: &Rc<Self>) {
        let auto_sync = {
            let mut settings = self.ui_settings.borrow_mut();
            let was_pending = !settings.welcome_acknowledged;
            settings.welcome_acknowledged = true;
            let _ = settings.save_for_paths(&self.paths);
            was_pending && settings.auto_sync_on_start
        };
        if auto_sync {
            self.trigger_catalog_sync();
        }
    }

    /// Enqueue a card icon for off-thread decoding strictly after Frame-1 paint.
    pub fn enqueue_deferred_icon(self: &Rc<Self>, req: DeferredIconRequest) {
        self.deferred_icons.borrow_mut().push(req);
        if self.frame1_painted.get() {
            self.schedule_deferred_icon_decode();
        }
    }

    /// Coalesced async icon decoder triggered strictly AFTER Frame-1 paint.
    /// Decodes visible card icons off-thread (`LocalIconResolver` + `decode_rgba_safe`) and
    /// swaps `gdk::MemoryTexture` onto `gtk4::Image` widgets in smooth 4-icon frame chunks.
    pub fn schedule_deferred_icon_decode(self: &Rc<Self>) {
        if !self.frame1_painted.get() || self.deferred_icons.borrow().is_empty() {
            return;
        }
        if self.icon_drain_scheduled.replace(true) {
            return;
        }
        let ctx_weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(ctx) = ctx_weak.upgrade() else {
                return;
            };
            ctx.icon_drain_scheduled.set(false);
            let batch = std::mem::take(&mut *ctx.deferred_icons.borrow_mut());
            if batch.is_empty() {
                return;
            }

            // Deduplicate by cache_key, bind already-cached RAM textures immediately, drop dead refs.
            struct UniqueDecodeJob {
                cache_key: String,
                local_path: Option<String>,
                canonical_id: String,
                origin_hint: Option<String>,
                scale: u32,
            }

            let mut jobs: Vec<UniqueDecodeJob> = Vec::new();
            let mut targets_by_key: HashMap<String, Vec<glib::WeakRef<gtk4::Image>>> =
                HashMap::new();

            for req in batch {
                let Some(img) = req.image.upgrade() else {
                    continue;
                };
                if let Some(tex) = ctx.get_cached_texture(&req.cache_key) {
                    img.set_paintable(Some(&tex));
                    continue;
                }
                let entry = targets_by_key.entry(req.cache_key.clone());
                match entry {
                    std::collections::hash_map::Entry::Occupied(mut occ) => {
                        occ.get_mut().push(req.image);
                    }
                    std::collections::hash_map::Entry::Vacant(vac) => {
                        let scale = if req.pixel_size >= 64 { 2 } else { 1 };
                        jobs.push(UniqueDecodeJob {
                            cache_key: req.cache_key,
                            local_path: req.local_path,
                            canonical_id: req.canonical_id,
                            origin_hint: req.origin_hint,
                            scale,
                        });
                        vac.insert(vec![req.image]);
                    }
                }
            }

            if jobs.is_empty() {
                return;
            }

            let (tx, mut rx) =
                tokio::sync::mpsc::unbounded_channel::<(String, DecodedIconPayload)>();
            // Initialize `LocalIconResolver::system()` strictly inside `spawn_blocking` so icon
            // root filesystem probes NEVER stall the GTK main thread!
            let resolver_cell = Arc::clone(&ctx.icon_resolver);

            ctx.runtime().spawn_blocking(move || {
                for job in jobs {
                    let direct_path = job
                        .local_path
                        .as_deref()
                        .map(PathBuf::from)
                        .filter(|p| p.is_absolute() && p.is_file());

                    let resolved = direct_path.or_else(|| {
                        let r = resolver_cell.get_or_init(|| Arc::new(LocalIconResolver::system()));
                        job.local_path
                            .as_deref()
                            .and_then(|p| r.resolve(p, job.origin_hint.as_deref(), job.scale))
                            .or_else(|| {
                                r.resolve(&job.canonical_id, job.origin_hint.as_deref(), job.scale)
                            })
                    });

                    let Some(path) = resolved else {
                        continue;
                    };

                    let payload = if let Some(ext) = path.extension().and_then(|e| e.to_str())
                        && matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "png" | "webp" | "jpg" | "jpeg"
                        )
                        && let Ok(raw) = std::fs::read(&path)
                        && let Ok(decoded) = decode_rgba_safe(&raw)
                    {
                        DecodedIconPayload::Rgba {
                            width: decoded.width as i32,
                            height: decoded.height as i32,
                            bytes: decoded.rgba.to_vec(),
                        }
                    } else {
                        DecodedIconPayload::Path(path)
                    };

                    if tx.send((job.cache_key, payload)).is_err() {
                        break;
                    }
                }
            });

            let ctx_recv = Rc::downgrade(&ctx);
            glib::MainContext::default().spawn_local(async move {
                let mut targets_map = targets_by_key;
                while let Some((cache_key, payload)) = rx.recv().await {
                    let Some(ctx) = ctx_recv.upgrade() else {
                        break;
                    };
                    if let Some(targets) = targets_map.remove(&cache_key) {
                        ctx.ready_icon_swaps.borrow_mut().push_back(ReadyIconSwap {
                            cache_key,
                            payload,
                            targets,
                        });
                        ctx.schedule_icon_swap_chunk();
                    }
                }
            });
        });
    }

    /// Swap decoded icons onto `gtk4::Image` widgets in smooth 4-icon chunks per frame tick.
    fn schedule_icon_swap_chunk(self: &Rc<Self>) {
        if self.icon_swap_scheduled.replace(true) {
            return;
        }
        let ctx_weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let Some(ctx) = ctx_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let mut applied = 0usize;
            while applied < ICON_SWAP_CHUNK_SIZE {
                let Some(item) = ctx.ready_icon_swaps.borrow_mut().pop_front() else {
                    break;
                };
                let tex_opt: Option<gdk::Texture> = match item.payload {
                    DecodedIconPayload::Rgba {
                        width,
                        height,
                        bytes,
                    } => {
                        let stride = (width as usize).saturating_mul(4);
                        let mem = gdk::MemoryTexture::new(
                            width,
                            height,
                            gdk::MemoryFormat::R8g8b8a8,
                            &glib::Bytes::from_owned(bytes),
                            stride,
                        );
                        Some(mem.upcast())
                    }
                    DecodedIconPayload::Path(path) => gdk::Texture::from_filename(&path).ok(),
                };
                if let Some(tex) = tex_opt {
                    ctx.insert_cached_texture(item.cache_key, tex.clone());
                    for img_weak in item.targets {
                        if let Some(img) = img_weak.upgrade() {
                            img.set_paintable(Some(&tex));
                        }
                    }
                }
                applied += 1;
            }
            if ctx.ready_icon_swaps.borrow().is_empty() {
                ctx.icon_swap_scheduled.set(false);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    /// Lazily load the 164-tool curated CLI overlay on first demand (zero Frame-1 startup cost).
    pub fn cli_overlay(&self) -> Arc<Vec<CliOverlayEntry>> {
        self.cli_overlay
            .get_or_init(|| Arc::new(load_cli_overlay()))
            .clone()
    }

    /// Lazily load official vendor app definitions (ChatGPT, Google Antigravity, ...).
    pub fn vendor_apps(&self) -> Arc<Vec<VendorApp>> {
        self.vendor_apps
            .get_or_init(|| Arc::new(load_vendor_apps(&self.paths)))
            .clone()
    }

    /// Lazily create the background Tokio runtime (strictly AFTER `apply_pre_gtk_gpu_policy()`
    /// and Frame-1 setup so cold start stays sub-150ms!).
    pub fn runtime(&self) -> tokio::runtime::Handle {
        let mut slot = self.tokio_rt.borrow_mut();
        if let Some(handle) = slot.as_ref().and_then(BackgroundRuntime::handle) {
            return handle;
        }
        let rt = BackgroundRuntime::new();
        let handle = rt.handle().expect("fresh background runtime has handle");
        *slot = Some(rt);
        handle
    }

    /// Release UI callbacks, file monitors, cancellable jobs, and background Tokio worker threads
    /// cleanly when the main window closes (preserves the 0 MiB idle RAM immediate-exit contract).
    pub fn shutdown_background(&self) {
        let cancels: Vec<Box<dyn FnOnce()>> = self
            .cancel_callbacks
            .borrow_mut()
            .drain()
            .map(|(_, cb)| cb)
            .collect();
        for cancel in cancels {
            cancel();
        }
        for monitor in self.curated_monitors.borrow_mut().drain(..) {
            monitor.cancel();
        }
        self.on_catalog_reloaded.borrow_mut().clear();
        self.on_tx_finished.borrow_mut().clear();
        *self.route_handler.borrow_mut() = None;
        *self.nav_page_handler.borrow_mut() = None;
        *self.activity_ui.borrow_mut() = None;
        if let Some(mut rt) = self.tokio_rt.borrow_mut().take() {
            rt.shutdown();
        }
    }

    /// Spawn a Tokio async future and deliver its result back onto the GTK main thread.
    pub fn spawn_bg<T, Fut, Cb>(&self, fut: Fut, on_done: Cb)
    where
        T: Send + 'static,
        Fut: std::future::Future<Output = T> + Send + 'static,
        Cb: FnOnce(T) + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel::<T>();
        self.runtime().spawn(async move {
            let val = fut.await;
            let _ = tx.send(val);
        });
        glib::MainContext::default().spawn_local(async move {
            if let Ok(val) = rx.await {
                on_done(val);
            }
        });
    }

    /// Show a plain-text toast in the main window overlay (safe with `&`, `<`, `>`).
    pub fn toast(&self, msg: &str) {
        self.toast_overlay.add_toast(plain_toast(msg));
    }

    pub fn is_power_mode(&self) -> bool {
        self.view_mode.get().is_power()
    }

    pub fn set_updates_badge(&self, count: usize) {
        if let Some(badge) = self.updates_badge.borrow().as_ref() {
            if count > 0 {
                badge.set_label(&count.to_string());
                badge.set_visible(true);
            } else {
                badge.set_visible(false);
            }
        }
    }

    /// Reload `CatalogDb` after `boreal-sync` finishes and notify active views safely
    /// (cloning hooks out BEFORE invoking so re-entrant registration never panics on `RefCell`).
    pub fn reload_catalog(&self) -> bool {
        let reopened = CatalogDb::open_current(&self.paths).ok();
        let has_db = reopened.is_some();
        let cards = reopened
            .as_ref()
            .and_then(|db| db.get_home_section("featured", "C").ok())
            .unwrap_or_default();
        let updatable_count = reopened
            .as_ref()
            .and_then(|db| db.catalog_stats().ok())
            .map(|s| s.updatable_apps_count as usize);

        *self.catalog.borrow_mut() = reopened;
        *self.home_cards.borrow_mut() = cards;
        if let Some(count) = updatable_count {
            self.set_updates_badge(count);
        }
        if let Some(client) = self.search_client.get() {
            client.request_reload();
        }
        self.sync_activity_ui();

        let callbacks: Vec<Rc<dyn Fn()>> = self
            .on_catalog_reloaded
            .borrow()
            .values()
            .cloned()
            .collect();
        for cb in callbacks {
            cb();
        }
        has_db
    }

    /// Register or replace a catalog-reload hook keyed by view name so re-mounting a view
    /// replaces its previous closure instead of leaking unbounded dead widget trees.
    pub fn register_reload_hook_keyed(&self, key: impl Into<String>, cb: impl Fn() + 'static) {
        self.on_catalog_reloaded
            .borrow_mut()
            .insert(key.into(), Rc::new(cb));
    }

    /// Register or replace a post-transaction refresh hook keyed by view name.
    pub fn register_tx_hook_keyed(&self, key: impl Into<String>, cb: impl Fn() + 'static) {
        self.on_tx_finished
            .borrow_mut()
            .insert(key.into(), Rc::new(cb));
    }

    /// Notify active views that a package transaction completed so badges and state stay fresh.
    pub fn notify_tx_finished(&self) {
        let callbacks: Vec<Rc<dyn Fn()>> = self.on_tx_finished.borrow().values().cloned().collect();
        for cb in callbacks {
            cb();
        }
    }

    /// Start a tracked job in the persistent Activity Queue footer bar.
    pub fn start_activity(&self, title: impl Into<String>, backend: impl Into<String>) -> u64 {
        let id = self.activity_model.borrow_mut().start_job(title, backend);
        self.sync_activity_ui();
        id
    }

    /// Attach a real cancellation callback (e.g., aborting a child process or `CancellationToken`)
    /// to an active job.
    pub fn register_job_cancel(&self, id: u64, on_cancel: impl FnOnce() + 'static) {
        self.cancel_callbacks
            .borrow_mut()
            .insert(id, Box::new(on_cancel));
    }

    /// Associate a `boreald` transaction ID with an Activity Queue job for remote `CancelTx`.
    #[allow(dead_code)]
    pub fn bind_job_daemon_tx(&self, id: u64, tx_id: String) {
        self.daemon_tx_ids.borrow_mut().insert(id, tx_id);
    }

    /// Cancel an active job, invoking any registered cancellation handler and notifying `boreald`.
    pub fn cancel_activity(self: &Rc<Self>, id: u64) -> bool {
        let canceled = self.activity_model.borrow_mut().cancel_job(id);
        if !canceled {
            return false;
        }
        let cb = self.cancel_callbacks.borrow_mut().remove(&id);
        if let Some(cancel_fn) = cb {
            cancel_fn();
        }
        if let Some(daemon_tx_id) = self.daemon_tx_ids.borrow_mut().remove(&id) {
            let ctx_weak = Rc::downgrade(self);
            self.spawn_bg(
                async move { DaemonClient::cancel_tx_if_running(&daemon_tx_id).await },
                move |res| {
                    if let Some(ctx) = ctx_weak.upgrade()
                        && let Some((_, msg)) = res
                    {
                        ctx.log_activity(format!("[boreald] CancelTx: {msg}"));
                    }
                },
            );
        }
        self.sync_activity_ui();
        true
    }

    pub fn update_activity(&self, id: u64, phase: &str, progress: f64, rate_bps: Option<u64>) {
        self.activity_model
            .borrow_mut()
            .update_job(id, phase, progress, rate_bps);
        self.sync_activity_ui();
    }

    pub fn log_activity(&self, line: impl Into<String>) {
        self.activity_model.borrow_mut().append_console(line.into());
        self.sync_activity_ui();
    }

    pub fn finish_activity(&self, id: u64, ok: bool, summary: &str) {
        self.cancel_callbacks.borrow_mut().remove(&id);
        self.daemon_tx_ids.borrow_mut().remove(&id);
        self.activity_model.borrow_mut().finish_job(id, ok, summary);
        self.sync_activity_ui();
    }

    pub fn sync_activity_ui(&self) {
        let ui_opt = self.activity_ui.borrow().clone();
        let Some(ui) = ui_opt else {
            return;
        };
        let model = self.activity_model.borrow();
        let active_count = model.active_count();
        let settings = self.ui_settings.borrow().clone();

        ui.status_bar
            .set_visible(settings.show_status_bar || active_count > 0);
        ui.theme_status_icon
            .set_icon_name(Some(settings.color_scheme.icon_name()));

        let catalog_summary = self
            .catalog
            .borrow()
            .as_ref()
            .and_then(|db| db.catalog_stats().ok())
            .map(|st| format!("{} apps · {} pkgs", st.apps_count, st.packages_count))
            .unwrap_or_else(|| "Catalog unsynced".to_string());
        ui.catalog_status_label.set_label(&catalog_summary);

        ui.status_dot.remove_css_class("jx-dot-ready");
        ui.status_dot.remove_css_class("jx-dot-active");
        ui.status_dot.remove_css_class("jx-dot-warn");
        ui.status_dot.remove_css_class("jx-dot-danger");

        ui.summary_label.set_label(&model.summary_line());
        if let Some(active) = model.active_job() {
            if active.status == JobStatus::Paused {
                ui.status_dot.add_css_class("jx-dot-warn");
            } else {
                ui.status_dot.add_css_class("jx-dot-active");
            }
            ui.progress_bar.set_fraction(active.progress);
            ui.progress_bar.set_visible(true);
            ui.pause_btn.set_visible(active.pausable);
            ui.pause_btn.set_sensitive(active.pausable);
            ui.pause_btn
                .set_label(if active.status == JobStatus::Paused {
                    "Resume"
                } else {
                    "Pause"
                });
            ui.cancel_btn.set_visible(active.cancellable);
            ui.cancel_btn.set_sensitive(active.cancellable);
            ui.toggle_pill_label
                .set_label(&format!("Activity ({active_count})"));
        } else {
            if model
                .jobs
                .first()
                .is_some_and(|j| j.status == JobStatus::Failed)
            {
                ui.status_dot.add_css_class("jx-dot-danger");
            } else {
                ui.status_dot.add_css_class("jx-dot-ready");
            }
            ui.progress_bar.set_fraction(0.0);
            ui.progress_bar.set_visible(false);
            ui.pause_btn.set_visible(false);
            ui.pause_btn.set_sensitive(false);
            ui.cancel_btn.set_visible(false);
            ui.cancel_btn.set_sensitive(false);
            ui.toggle_pill_label.set_label("Activity");
        }

        // Refresh expanded queue list & console ONLY once the drawer has been expanded.
        if let Some((queue_list, console_view, console_buffer)) =
            ui.drawer_widgets.borrow().as_ref()
        {
            while let Some(child) = queue_list.first_child() {
                queue_list.remove(&child);
            }
            if model.jobs.is_empty() {
                let empty_lbl = gtk4::Label::builder()
                    .label(
                        "No recent transactions. Installs, updates, and catalog syncs appear here.",
                    )
                    .xalign(0.0)
                    .wrap(true)
                    .css_classes(["dim-label"])
                    .margin_top(8)
                    .margin_bottom(8)
                    .margin_start(12)
                    .margin_end(12)
                    .build();
                queue_list.append(&empty_lbl);
            } else {
                for job in model.jobs.iter().take(12) {
                    let subtitle = format!("{} · {}", job.backend, job.phase);
                    let row = plain_action_row(&job.title, Some(&subtitle));
                    let pct = (job.progress * 100.0).round() as u32;
                    let (badge_txt, css) = match job.status {
                        JobStatus::Running => (format!("{pct}%"), "pill-accent"),
                        JobStatus::Paused => ("Paused".to_string(), "pill-warn"),
                        JobStatus::Succeeded => ("Done".to_string(), "pill-safe"),
                        JobStatus::Failed => ("Failed".to_string(), "pill-danger"),
                        JobStatus::Canceled => ("Canceled".to_string(), "pill-muted"),
                    };
                    let pill = gtk4::Label::builder()
                        .label(&badge_txt)
                        .valign(gtk4::Align::Center)
                        .css_classes(["boreal-pill", css])
                        .build();
                    row.add_suffix(&pill);
                    queue_list.append(&row);
                }
            }

            let console_text = model.console_lines.join("\n");
            console_buffer.set_text(&console_text);
            let mut end_iter = console_buffer.end_iter();
            let mark = console_buffer.create_mark(None, &end_iter, false);
            console_view.scroll_to_mark(&mark, 0.0, false, 0.0, 1.0);
            console_buffer.delete_mark(&mark);
            let _ = &mut end_iter;
        }
    }

    /// Spawn `boreal-sync` in the background (coalesced with an in-flight guard and cancellable),
    /// streaming output into the Activity Console and hot-reloading `CatalogDb` upon completion.
    pub fn trigger_catalog_sync(self: &Rc<Self>) {
        if self.sync_in_flight.replace(true) {
            self.toast("Catalog sync is already running…");
            return;
        }
        let job_id = self.start_activity("Sync Fedora & Flatpak Catalog", "boreal-sync");
        self.update_activity(job_id, "Indexing AppStream, Flatpak & RPMs", 0.35, None);
        self.toast("Building Boreal software catalog in background…");

        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let cancel_tx_slot = Rc::new(RefCell::new(Some(cancel_tx)));
        {
            let slot = Rc::clone(&cancel_tx_slot);
            self.register_job_cancel(job_id, move || {
                if let Some(tx) = slot.borrow_mut().take() {
                    let _ = tx.send(());
                }
            });
        }

        let paths = self.paths.clone();
        let ctx_weak = Rc::downgrade(self);
        self.spawn_bg(
            async move {
                let work = async move {
                    if let Some(daemon_res) = DaemonClient::trigger_sync_if_running(false).await {
                        return daemon_res
                            .map(|summary| vec![format!("[boreald] {summary}")])
                            .map_err(|e| format!("boreald TriggerSync failed: {e}"));
                    }
                    run_boreal_sync_process(&paths).await
                };
                tokio::select! {
                    res = work => Some(res),
                    _ = cancel_rx => None,
                }
            },
            move |outcome| {
                let Some(ctx) = ctx_weak.upgrade() else {
                    return;
                };
                ctx.sync_in_flight.set(false);
                let Some(result) = outcome else {
                    return;
                };
                match result {
                    Ok(output_lines) => {
                        for line in output_lines.iter().take(40) {
                            ctx.log_activity(line.clone());
                        }
                        let reloaded = ctx.reload_catalog();
                        let summary = if reloaded {
                            "Catalog synced and reloaded"
                        } else {
                            "Sync completed (no catalog.current found)"
                        };
                        ctx.finish_activity(job_id, reloaded, summary);
                        ctx.toast(summary);
                    }
                    Err(err) => {
                        ctx.finish_activity(job_id, false, &err);
                        ctx.toast(&format!("Catalog sync failed: {err}"));
                    }
                }
            },
        );
    }

    /// Ping `dev.boreal.Store1` on the session D-Bus strictly after Frame-1 (never auto-activates).
    pub fn probe_daemon_async(self: &Rc<Self>) {
        let ctx_weak = Rc::downgrade(self);
        self.spawn_bg(
            async move {
                let running = DaemonClient::is_running().await;
                let stats = if running {
                    DaemonClient::catalog_stats_if_running().await
                } else {
                    None
                };
                (running, stats)
            },
            move |(active, stats)| {
                if let Some(ctx) = ctx_weak.upgrade() {
                    ctx.daemon_active.set(active);
                    tracing::debug!(boreald_active = active, "post-frame-1 session bus probe");
                    if let Some(s) = stats {
                        ctx.set_updates_badge(s.updatable_apps_count as usize);
                    }
                }
            },
        );
    }
}

async fn run_boreal_sync_process(paths: &BorealPaths) -> Result<Vec<String>, String> {
    let bin = find_boreal_sync_binary();
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.kill_on_drop(true);
    // Pass `--root` only if running against a custom root directory
    if let Some(parent) = paths.cache_dir.parent()
        && paths.cache_dir.ends_with("cache")
        && paths.state_dir.ends_with("state")
        && !parent.ends_with(".cache")
    {
        cmd.arg("--root").arg(parent);
    }

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("unable to spawn '{}': {e}", bin.display()))?;

    let mut lines = Vec::new();
    for l in String::from_utf8_lossy(&output.stdout).lines() {
        if !l.trim().is_empty() {
            lines.push(l.to_string());
        }
    }
    for l in String::from_utf8_lossy(&output.stderr).lines() {
        if !l.trim().is_empty() {
            lines.push(l.to_string());
        }
    }

    if output.status.success() {
        Ok(lines)
    } else {
        let tail = lines
            .last()
            .cloned()
            .unwrap_or_else(|| format!("exit code {:?}", output.status.code()));
        Err(tail)
    }
}

/// Locate the `boreal-sync` executable (sibling, prefix `libexec/boreal`
/// layout, `/usr/libexec` layouts, or `PATH`).
pub fn find_boreal_sync_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(found) = find_boreal_sync_near(&exe)
    {
        return found;
    }
    for candidate in [
        PathBuf::from("/usr/libexec/boreal-sync"),
        PathBuf::from("/usr/libexec/boreal/boreal-sync"),
    ] {
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("boreal-sync")
}

/// Find `boreal-sync` relative to a GUI executable: first as a sibling, then in
/// the installed prefix layout (`<prefix>/bin/boreal-gui` ->
/// `<prefix>/libexec/boreal/boreal-sync`).
fn find_boreal_sync_near(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let sibling = dir.join("boreal-sync");
    if sibling.is_file() {
        return Some(sibling);
    }
    let prefix = dir.parent()?;
    for relative in ["libexec/boreal/boreal-sync", "libexec/boreal-sync"] {
        let candidate = prefix.join(relative);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

// ==================== Pure Formatting & Badge Helpers ====================

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_timestamp_short(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return "Unknown".to_string();
    }
    jiff::Timestamp::from_second(unix_secs)
        .map(|ts| ts.strftime("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|_| unix_secs.to_string())
}

/// Map a 5-tier provenance rating to `(short_label, css_class, icon_name)`.
pub fn trust_tier_badge(tier: TrustTier) -> (&'static str, &'static str, &'static str) {
    match tier {
        TrustTier::Tier1OfficialOrVerifiedFoss => (
            "Tier 1 · Verified FOSS",
            "pill-tier1",
            "boreal-verified-symbolic",
        ),
        TrustTier::Tier2VerifiedUpstreamBinary => (
            "Tier 2 · Verified Binary",
            "pill-tier2",
            "boreal-check-symbolic",
        ),
        TrustTier::Tier3CommunityPackaged => (
            "Tier 3 · Community",
            "pill-tier3",
            "boreal-community-symbolic",
        ),
        TrustTier::Tier4UnreviewedThirdParty => (
            "Tier 4 · Third-Party",
            "pill-tier4",
            "boreal-warning-symbolic",
        ),
        TrustTier::Tier5UnverifiedLocal => (
            "Tier 5 · Unverified",
            "pill-tier5",
            "boreal-danger-symbolic",
        ),
    }
}

/// Map confinement tier to `(short_label, css_class)` enforcing the Anti-Paradox Law.
pub fn confinement_badge(tier: ConfinementTier) -> (&'static str, &'static str) {
    match tier {
        ConfinementTier::StrictSandbox => ("Strict Sandbox", "pill-safe"),
        ConfinementTier::ScopedSandboxTight => ("Scoped Sandbox", "pill-safe"),
        ConfinementTier::ScopedSandboxBroad => ("Broad Sandbox", "pill-warn"),
        ConfinementTier::EscapeCapableSandbox => ("Sandbox Escape", "pill-danger"),
        ConfinementTier::UnsandboxedHost => ("Unsandboxed Host", "pill-warn"),
        ConfinementTier::Unknown => ("Unknown", "pill-muted"),
    }
}

/// Map Wayland display fit to `(short_label, css_class)`.
pub fn wayland_badge(fit: WaylandFit) -> (&'static str, &'static str) {
    match fit {
        WaylandFit::WaylandNative => ("Wayland Native", "pill-safe"),
        WaylandFit::WaylandReadyNeedsToggle => ("Wayland Ready", "pill-accent"),
        WaylandFit::XWaylandLegacy => ("XWayland", "pill-warn"),
        WaylandFit::TerminalOrHeadless => ("CLI / Terminal", "pill-muted"),
        WaylandFit::Unknown => ("Host Display", "pill-muted"),
    }
}

/// Decode `source_mask` bitflags into human-readable source labels.
pub fn source_mask_labels(mask: i64) -> Vec<&'static str> {
    let mut out = Vec::new();
    if mask & source_bits::FLATPAK_FLATHUB != 0 {
        out.push("Flathub");
    }
    if mask & source_bits::FLATPAK_FEDORA_OCI != 0 {
        out.push("Fedora Flatpak");
    }
    if mask & source_bits::FLATPAK_OTHER != 0 {
        out.push("Flatpak");
    }
    if mask & source_bits::RPM_FEDORA != 0 {
        out.push("Fedora RPM");
    }
    if mask & source_bits::RPM_THIRDPARTY != 0 {
        out.push("Third-Party RPM");
    }
    if mask & source_bits::HOMEBREW != 0 {
        out.push("Homebrew");
    }
    if mask & source_bits::APPIMAGE != 0 {
        out.push("AppImage");
    }
    if mask & source_bits::DISTROBOX != 0 {
        out.push("Distrobox");
    }
    out
}

pub fn primary_source_badge(source: &str) -> (&'static str, &'static str) {
    let lower = source.trim().to_ascii_lowercase();
    if lower.contains("flathub") {
        ("Flathub", "pill-accent")
    } else if lower.contains("fedora") && lower.contains("flatpak") {
        ("Fedora Flatpak", "pill-tier1")
    } else if lower.contains("flatpak") {
        ("Flatpak", "pill-accent")
    } else if lower.contains("homebrew") || lower == "brew" {
        ("Homebrew", "pill-muted")
    } else if lower.contains("appimage") {
        ("AppImage", "pill-warn")
    } else if lower.contains("copr") {
        ("COPR RPM", "pill-tier4")
    } else if lower.contains("cargo") || lower.contains("rustup") {
        ("Cargo / Rust", "pill-muted")
    } else if lower.contains("pipx") || lower == "uv" || lower.contains("python") {
        ("Python Tool", "pill-muted")
    } else if lower.contains("npm") || lower.contains("pnpm") || lower.contains("node") {
        ("Node / npm", "pill-muted")
    } else if lower.contains("distrobox") {
        ("Distrobox", "pill-info")
    } else if lower.contains("mise") {
        ("mise Runtime", "pill-info")
    } else if lower.contains("rpm") || lower.contains("fedora") || lower.contains("dnf") {
        ("Fedora RPM", "pill-tier1")
    } else if lower.contains("vendor") {
        ("Official Vendor", "pill-tier2")
    } else if lower.is_empty() || lower == "installed" || lower == "local" {
        ("Local Package", "pill-muted")
    } else {
        ("Third-Party", "pill-tier3")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_debounce_state_tracks_monotonic_generations() {
        let deb = SearchDebounceState::default();
        assert_eq!(deb.debounce_ms(), 16);
        assert_eq!(deb.current_generation(), 0);

        let g1 = deb.bump("f");
        assert_eq!(g1, 1);
        assert!(deb.is_current(g1));

        let g2 = deb.bump("firefox");
        assert_eq!(g2, 2);
        assert!(!deb.is_current(g1));
        assert!(deb.is_current(g2));
        assert_eq!(deb.latest_query(), "firefox");
    }

    #[test]
    fn view_mode_and_nav_page_transitions() {
        let m = ViewMode::Standard;
        assert!(!m.is_power());
        assert_eq!(m.label(), "Standard");

        let p = m.toggle();
        assert!(p.is_power());
        assert_eq!(p.label(), "Power");
        assert_eq!(p.toggle(), ViewMode::Standard);

        assert!(!NavPage::Explore.is_power_only());
        assert!(NavPage::CliDev.is_power_only());
        assert!(NavPage::HistoryRecovery.is_power_only());
        assert!(NavPage::Blueprints.is_power_only());
        assert_eq!(NavPage::from_shortcut_index(1), Some(NavPage::Explore));
        assert_eq!(NavPage::from_shortcut_index(7), Some(NavPage::Blueprints));
        assert_eq!(NavPage::from_shortcut_index(9), None);
    }

    #[test]
    fn badge_and_byte_formatters_are_honest_and_consistent() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(4096), "4 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GiB");

        let (t1, c1, _) = trust_tier_badge(TrustTier::Tier1OfficialOrVerifiedFoss);
        assert!(t1.contains("Tier 1"));
        assert_eq!(c1, "pill-tier1");

        let (t5, c5, _) = trust_tier_badge(TrustTier::Tier5UnverifiedLocal);
        assert!(t5.contains("Tier 5"));
        assert_eq!(c5, "pill-tier5");

        let (strict, sc) = confinement_badge(ConfinementTier::StrictSandbox);
        let (host, hc) = confinement_badge(ConfinementTier::UnsandboxedHost);
        assert_eq!(strict, "Strict Sandbox");
        assert_eq!(sc, "pill-safe");
        assert_eq!(host, "Unsandboxed Host");
        assert_eq!(hc, "pill-warn");

        let sources = source_mask_labels(source_bits::FLATPAK_FLATHUB | source_bits::RPM_FEDORA);
        assert_eq!(sources, vec!["Flathub", "Fedora RPM"]);
    }

    #[test]
    fn activity_queue_model_manages_lifecycle_and_respects_cancel() {
        let mut q = ActivityQueueModel::default();
        assert_eq!(q.active_count(), 0);
        let id = q.start_job("Install OBS Studio", "flatpak");
        assert_eq!(q.active_count(), 1);
        q.update_job(id, "Downloading", 0.5, Some(10 * 1024 * 1024));
        assert!(q.summary_line().contains("50%"));
        assert!(q.summary_line().contains("10.0 MiB/s"));
        assert_eq!(q.toggle_pause(id), Some(JobStatus::Paused));
        assert!(q.cancel_job(id));
        assert_eq!(q.active_count(), 0);
        // Subsequent finish_job must NOT overwrite Canceled.
        q.finish_job(id, true, "Done");
        assert_eq!(q.jobs[0].status, JobStatus::Canceled);
    }

    #[test]
    fn curated_yaml_and_cli_overlay_load_cleanly() {
        let tabs = load_curated_tabs();
        assert!(!tabs.is_empty());
        assert!(tabs.iter().any(|t| t.id == "featured"));

        let cli = load_cli_overlay();
        assert!(cli.len() >= 100);
    }

    #[test]
    fn user_curated_yaml_overrides_default_tabs_cleanly() {
        let root =
            std::env::temp_dir().join(format!("boreal-gui-curated-test-{}", std::process::id()));
        let curated_dir = root.join("config/curated.d");
        std::fs::create_dir_all(&curated_dir).expect("mkdir");
        std::fs::write(
            curated_dir.join("99-custom.yaml"),
            "schema_version: 1\nid: custom-live\ntitle: \"Custom Live Tab\"\norder: 1\nsections: []\n",
        )
        .expect("write yaml");

        let paths = BorealPaths::from_root(&root);
        let tabs = load_curated_tabs_for_paths(&paths);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(tabs.first().map(|t| t.id.as_str()), Some("custom-live"));
        assert_eq!(
            tabs.first().map(|t| t.title.as_str()),
            Some("Custom Live Tab")
        );
    }

    fn temp_sync_test_root(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root =
            std::env::temp_dir().join(format!("boreal-gui-{label}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).expect("mkdir temp root");
        root
    }

    #[test]
    fn find_boreal_sync_prefers_sibling_binary() {
        let root = temp_sync_test_root("sync-sibling");
        let bin_dir = root.join("bin");
        let libexec_dir = root.join("libexec/boreal");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        std::fs::create_dir_all(&libexec_dir).expect("mkdir libexec");
        let exe = bin_dir.join("boreal-gui");
        let sibling = bin_dir.join("boreal-sync");
        let libexec = libexec_dir.join("boreal-sync");
        std::fs::write(&exe, "").expect("write exe");
        std::fs::write(&sibling, "").expect("write sibling");
        std::fs::write(&libexec, "").expect("write libexec");

        let found = find_boreal_sync_near(&exe);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(found, Some(sibling));
    }

    #[test]
    fn find_boreal_sync_finds_prefix_libexec_binary() {
        let root = temp_sync_test_root("sync-libexec");
        let bin_dir = root.join("bin");
        let libexec_dir = root.join("libexec/boreal");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        std::fs::create_dir_all(&libexec_dir).expect("mkdir libexec");
        let exe = bin_dir.join("boreal-gui");
        let libexec = libexec_dir.join("boreal-sync");
        std::fs::write(&exe, "").expect("write exe");
        std::fs::write(&libexec, "").expect("write libexec");

        let found = find_boreal_sync_near(&exe);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(found, Some(libexec));
    }

    #[test]
    fn find_boreal_sync_near_returns_none_when_absent() {
        let root = temp_sync_test_root("sync-none");
        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let exe = bin_dir.join("boreal-gui");
        std::fs::write(&exe, "").expect("write exe");

        let found = find_boreal_sync_near(&exe);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(found, None);
    }

    #[test]
    fn css_uses_libadwaita_semantic_colors_only() {
        let css = include_str!("style.css");
        assert!(css.contains("@card_bg_color"));
        assert!(css.contains("@accent_bg_color"));
        assert!(css.contains("@jx_border"));
        assert!(css.contains("@success_color"));
        assert!(css.contains("@warning_color"));
        assert!(css.contains("@error_color"));
        assert!(css.contains("@jx_canvas"));
        assert!(css.contains("@jx_accent"));
        assert!(css.contains("@jx_on_accent"));
        assert!(
            !css.contains('#'),
            "style.css must reference dynamic @jx_* and Libadwaita tokens only (no raw hex)"
        );
        assert!(
            !css.contains("linear-gradient") && !css.contains("radial-gradient"),
            "style.css must stay flat (no gradients or shiny effects)"
        );
        assert!(
            !css.contains("box-shadow: 0") && !css.contains("box-shadow: inset"),
            "style.css must not use decorative elevation or inset shadows"
        );
    }

    #[test]
    fn wayland_and_source_badges_cover_all_variants() {
        assert_eq!(
            wayland_badge(WaylandFit::WaylandNative),
            ("Wayland Native", "pill-safe")
        );
        assert_eq!(
            wayland_badge(WaylandFit::WaylandReadyNeedsToggle),
            ("Wayland Ready", "pill-accent")
        );
        assert_eq!(
            wayland_badge(WaylandFit::XWaylandLegacy),
            ("XWayland", "pill-warn")
        );
        assert_eq!(
            wayland_badge(WaylandFit::TerminalOrHeadless),
            ("CLI / Terminal", "pill-muted")
        );
        assert_eq!(primary_source_badge("flathub"), ("Flathub", "pill-accent"));
        assert_eq!(
            primary_source_badge("copr:foo/bar"),
            ("COPR RPM", "pill-tier4")
        );
        assert_eq!(primary_source_badge("homebrew"), ("Homebrew", "pill-muted"));
        assert_eq!(
            primary_source_badge("cargo"),
            ("Cargo / Rust", "pill-muted")
        );
        assert_eq!(primary_source_badge("pipx"), ("Python Tool", "pill-muted"));
        assert_eq!(primary_source_badge("npm"), ("Node / npm", "pill-muted"));
        assert_eq!(
            primary_source_badge("installed"),
            ("Local Package", "pill-muted")
        );
    }
}
