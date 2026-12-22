// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Startup performance tracing (`--perf-trace`), smoke-test hook (`--smoke-exit-after-paint`),
//! and lightweight CLI / URI / sideload argument routing for `boreal-gui`.

use boreal_media::GpuRenderDecision;
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Command-line options for `boreal-gui`.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "boreal-gui",
    version,
    about = "Boreal — Software Store for Linux"
)]
pub struct CliArgs {
    /// Print a single structured JSON startup timing line after Frame-1 paint.
    #[arg(long)]
    pub perf_trace: bool,

    /// Exit cleanly with status code 0 immediately after Frame-1 `after-paint`.
    #[arg(long)]
    pub smoke_exit_after_paint: bool,

    /// Internal QA hook: exercise every screen, dialog, and theme mode under fatal-warnings, then exit.
    #[arg(long, hide = true)]
    pub smoke_audit_views: bool,

    /// Override XDG storage root directory (useful for isolated tests and benchmarks).
    #[arg(long, value_name = "PATH")]
    pub root: Option<PathBuf>,

    /// Optional `boreal://` URI or local package file (`.rpm`, `.AppImage`, `.flatpakref`, etc.).
    #[arg(value_name = "URI_OR_FILE")]
    pub target: Option<String>,
}

/// Supported local package formats for the Sideload Inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideloadKind {
    Rpm,
    AppImage,
    FlatpakRef,
    FlatpakBundle,
    FlatpakRepo,
}

impl SideloadKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rpm => "RPM Package",
            Self::AppImage => "AppImage Executable",
            Self::FlatpakRef => "Flatpak Reference (.flatpakref)",
            Self::FlatpakBundle => "Flatpak Bundle (.flatpak)",
            Self::FlatpakRepo => "Flatpak Repository (.flatpakrepo)",
        }
    }

    pub fn icon_name(self) -> &'static str {
        match self {
            Self::Rpm => "boreal-package-symbolic",
            Self::AppImage => "boreal-launch-symbolic",
            Self::FlatpakRef | Self::FlatpakBundle | Self::FlatpakRepo => {
                "boreal-sideload-symbolic"
            }
        }
    }
}

/// Deep-link / initial route decoded from startup arguments or `gio::Application::open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchTarget {
    None,
    AppDetail(String),
    Search(String),
    Blueprint(String),
    Sideload(PathBuf, SideloadKind),
    Updates,
    Installed,
}

/// Parsed startup configuration passed from `fn main()` into the GTK4 application shell.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub perf_trace: bool,
    pub smoke_exit_after_paint: bool,
    pub smoke_audit_views: bool,
    pub root_override: Option<PathBuf>,
    pub target: LaunchTarget,
}

impl LaunchConfig {
    /// Parse startup flags and optional URI/file target from an argument iterator.
    pub fn parse_from<I, T>(iter: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let parsed = CliArgs::try_parse_from(iter)?;
        let target = parsed
            .target
            .as_deref()
            .map(classify_launch_target)
            .unwrap_or(LaunchTarget::None);
        Ok(Self {
            perf_trace: parsed.perf_trace,
            smoke_exit_after_paint: parsed.smoke_exit_after_paint,
            smoke_audit_views: parsed.smoke_audit_views,
            root_override: parsed.root,
            target,
        })
    }
}

/// Percent-decode a URI path/query segment losslessly into UTF-8.
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() || !s.is_char_boundary(prefix.len()) {
        return None;
    }
    if s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn strip_query_and_fragment(s: &str) -> &str {
    s.split(['?', '#']).next().unwrap_or(s)
}

/// Classify a `boreal://` URI or local filesystem path into a [`LaunchTarget`].
pub fn classify_launch_target(raw: &str) -> LaunchTarget {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return LaunchTarget::None;
    }

    if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "boreal://") {
        let cleaned = strip_query_and_fragment(rest).trim_start_matches('/');
        if let Some(app_id) = strip_ascii_prefix_ignore_case(cleaned, "app/")
            .or_else(|| strip_ascii_prefix_ignore_case(cleaned, "details/"))
        {
            let id = percent_decode(app_id.trim_matches('/').trim());
            let id = id.trim();
            if !id.is_empty() {
                return LaunchTarget::AppDetail(id.to_string());
            }
        }
        if let Some(query) = strip_ascii_prefix_ignore_case(cleaned, "search/") {
            let q = percent_decode(query.trim_matches('/').trim());
            let q = q.trim();
            if !q.is_empty() {
                return LaunchTarget::Search(q.to_string());
            }
        }
        if let Some(bp) = strip_ascii_prefix_ignore_case(cleaned, "blueprint/") {
            let target = percent_decode(bp.trim());
            let target = target.trim();
            if !target.is_empty() {
                return LaunchTarget::Blueprint(target.to_string());
            }
        }
        let route = cleaned.trim_matches('/');
        if route.eq_ignore_ascii_case("updates") {
            return LaunchTarget::Updates;
        }
        if route.eq_ignore_ascii_case("installed") {
            return LaunchTarget::Installed;
        }
        // Bare `boreal://org.mozilla.firefox` shorthand.
        if !cleaned.is_empty() && !cleaned.contains('/') {
            let decoded = percent_decode(cleaned);
            if !decoded.trim().is_empty() {
                return LaunchTarget::AppDetail(decoded.trim().to_string());
            }
        }
        return LaunchTarget::None;
    }

    // Handle `file://` and `file://localhost/` URIs passed by desktop launchers or file managers.
    let path_str = if let Some(after_scheme) = strip_ascii_prefix_ignore_case(trimmed, "file://") {
        let no_qf = strip_query_and_fragment(after_scheme);
        let without_host = strip_ascii_prefix_ignore_case(no_qf, "localhost").unwrap_or(no_qf);
        percent_decode(without_host)
    } else {
        trimmed.to_string()
    };
    let path = PathBuf::from(path_str);

    if let Some(kind) = detect_sideload_kind(&path) {
        return LaunchTarget::Sideload(path, kind);
    }

    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && (ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
    {
        return LaunchTarget::Blueprint(path.display().to_string());
    }

    LaunchTarget::None
}

/// Detect whether a local path corresponds to a supported sideload package format.
pub fn detect_sideload_kind(path: &Path) -> Option<SideloadKind> {
    let ext = path.extension()?.to_str()?;
    match ext.to_ascii_lowercase().as_str() {
        "rpm" => Some(SideloadKind::Rpm),
        "appimage" => Some(SideloadKind::AppImage),
        "flatpakref" => Some(SideloadKind::FlatpakRef),
        "flatpak" => Some(SideloadKind::FlatpakBundle),
        "flatpakrepo" => Some(SideloadKind::FlatpakRepo),
        _ => None,
    }
}

/// Serializable Frame-1 cold-start performance report emitted by `--perf-trace`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfTraceReport {
    pub main_enter_ms: f64,
    pub gpu_probe_ms: f64,
    pub gpu_policy: String,
    pub gtk_init_ms: f64,
    pub db_open_ms: f64,
    pub home_cache_ms: f64,
    pub window_presented_ms: f64,
    pub first_frame_after_paint_ms: f64,
    pub rss_kib: Option<u64>,
}

/// Monotonic cold-start tracer capturing every milestone from line 1 of `fn main()`
/// through `window.frame_clock().connect_after_paint(...)`.
#[derive(Debug, Clone)]
pub struct PerfTrace {
    origin: Instant,
    gpu_probe_ms: f64,
    gpu_policy: String,
    gtk_init_ms: f64,
    db_open_ms: f64,
    home_cache_ms: f64,
    window_presented_ms: f64,
    first_frame_after_paint_ms: f64,
}

impl PerfTrace {
    pub fn new(main_enter: Instant, gpu_probe_done: Instant, decision: &GpuRenderDecision) -> Self {
        let gpu_policy = match decision {
            GpuRenderDecision::SystemDefault => "system_default".to_string(),
            GpuRenderDecision::UserOverride => "user_override".to_string(),
            GpuRenderDecision::ForceGlNoVulkan { reason } => {
                format!("force_gl_no_vulkan: {reason}")
            }
        };
        Self {
            origin: main_enter,
            gpu_probe_ms: elapsed_ms(main_enter, gpu_probe_done),
            gpu_policy,
            gtk_init_ms: 0.0,
            db_open_ms: 0.0,
            home_cache_ms: 0.0,
            window_presented_ms: 0.0,
            first_frame_after_paint_ms: 0.0,
        }
    }

    pub fn mark_gtk_init(&mut self) {
        self.gtk_init_ms = self.since_origin_ms();
    }

    pub fn mark_db_open(&mut self) {
        self.db_open_ms = self.since_origin_ms();
    }

    pub fn mark_home_cache(&mut self) {
        self.home_cache_ms = self.since_origin_ms();
    }

    pub fn mark_window_presented(&mut self) {
        self.window_presented_ms = self.since_origin_ms();
    }

    pub fn mark_first_frame_after_paint(&mut self) {
        self.first_frame_after_paint_ms = self.since_origin_ms();
    }

    pub fn report(&self) -> PerfTraceReport {
        PerfTraceReport {
            main_enter_ms: 0.0,
            gpu_probe_ms: round_ms(self.gpu_probe_ms),
            gpu_policy: self.gpu_policy.clone(),
            gtk_init_ms: round_ms(self.gtk_init_ms),
            db_open_ms: round_ms(self.db_open_ms),
            home_cache_ms: round_ms(self.home_cache_ms),
            window_presented_ms: round_ms(self.window_presented_ms),
            first_frame_after_paint_ms: round_ms(self.first_frame_after_paint_ms),
            rss_kib: read_self_vm_rss_kib(),
        }
    }

    /// Serialize to a single compact JSON line for machine-readable cold-start benchmarking.
    pub fn to_json_line(&self) -> String {
        serde_json::to_string(&self.report()).unwrap_or_else(|_| "{}".to_string())
    }

    fn since_origin_ms(&self) -> f64 {
        elapsed_ms(self.origin, Instant::now())
    }
}

fn elapsed_ms(start: Instant, end: Instant) -> f64 {
    end.saturating_duration_since(start).as_secs_f64() * 1000.0
}

fn round_ms(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Best-effort read of current process `VmRSS` in KiB from `/proc/self/status`.
pub fn read_self_vm_rss_kib() -> Option<u64> {
    let raw = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let num = rest.split_whitespace().next()?;
            return num.parse::<u64>().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_trace_serializes_single_json_line_with_required_fields() {
        let t0 = Instant::now();
        let t1 = Instant::now();
        let mut trace = PerfTrace::new(
            t0,
            t1,
            &GpuRenderDecision::ForceGlNoVulkan {
                reason: "hybrid Intel + NVIDIA".to_string(),
            },
        );
        trace.mark_gtk_init();
        trace.mark_db_open();
        trace.mark_home_cache();
        trace.mark_window_presented();
        trace.mark_first_frame_after_paint();

        let line = trace.to_json_line();
        assert!(
            !line.contains('\n'),
            "perf trace must be a single JSON line"
        );

        let parsed: PerfTraceReport =
            serde_json::from_str(&line).expect("perf trace must round-trip cleanly");
        assert_eq!(parsed.main_enter_ms, 0.0);
        assert!(parsed.gpu_probe_ms >= 0.0);
        assert!(parsed.gtk_init_ms >= parsed.gpu_probe_ms);
        assert!(parsed.db_open_ms >= parsed.gtk_init_ms);
        assert!(parsed.home_cache_ms >= parsed.db_open_ms);
        assert!(parsed.window_presented_ms >= parsed.home_cache_ms);
        assert!(parsed.first_frame_after_paint_ms >= parsed.window_presented_ms);
        assert!(parsed.gpu_policy.contains("force_gl_no_vulkan"));
    }

    #[test]
    fn routes_boreal_uris_and_sideload_files() {
        assert_eq!(
            classify_launch_target("boreal://app/org.mozilla.firefox"),
            LaunchTarget::AppDetail("org.mozilla.firefox".to_string())
        );
        assert_eq!(
            classify_launch_target("Boreal://search/hello%20world?ref=menu#top"),
            LaunchTarget::Search("hello world".to_string())
        );
        assert_eq!(
            classify_launch_target("boreal://blueprint/my%20workstation.yaml?v=1"),
            LaunchTarget::Blueprint("my workstation.yaml".to_string())
        );
        assert_eq!(
            classify_launch_target("boreal://updates"),
            LaunchTarget::Updates
        );
        assert_eq!(
            classify_launch_target("boreal://installed/"),
            LaunchTarget::Installed
        );
        assert_eq!(
            classify_launch_target("/home/user/Downloads/BambuStudio.AppImage"),
            LaunchTarget::Sideload(
                PathBuf::from("/home/user/Downloads/BambuStudio.AppImage"),
                SideloadKind::AppImage
            )
        );
        assert_eq!(
            classify_launch_target("file://localhost/tmp/my%20demo.rpm"),
            LaunchTarget::Sideload(PathBuf::from("/tmp/my demo.rpm"), SideloadKind::Rpm)
        );
        assert_eq!(
            classify_launch_target("FILE:///tmp/My%20App%20%26%20Tool.AppImage"),
            LaunchTarget::Sideload(
                PathBuf::from("/tmp/My App & Tool.AppImage"),
                SideloadKind::AppImage
            )
        );
        assert_eq!(
            classify_launch_target("/tmp/org.gimp.GIMP.flatpakref"),
            LaunchTarget::Sideload(
                PathBuf::from("/tmp/org.gimp.GIMP.flatpakref"),
                SideloadKind::FlatpakRef
            )
        );
        assert_eq!(
            classify_launch_target("/tmp/dev-box.yaml"),
            LaunchTarget::Blueprint("/tmp/dev-box.yaml".to_string())
        );
    }

    #[test]
    fn parses_launch_flags_and_target() {
        let cfg = LaunchConfig::parse_from([
            "boreal-gui",
            "--perf-trace",
            "--smoke-exit-after-paint",
            "--root",
            "/tmp/boreal-test",
            "boreal://app/com.obsproject.Studio",
        ])
        .expect("parse flags");

        assert!(cfg.perf_trace);
        assert!(cfg.smoke_exit_after_paint);
        assert_eq!(cfg.root_override, Some(PathBuf::from("/tmp/boreal-test")));
        assert_eq!(
            cfg.target,
            LaunchTarget::AppDetail("com.obsproject.Studio".to_string())
        );
    }
}
