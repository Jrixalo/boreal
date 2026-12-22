// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Hybrid NVIDIA dGPU Wake Prevention (GTK 4.24 + Rust 2024 Safe).
//!
//! Pure sysfs DRM card scanner (`<0.3 ms`, zero DRM ioctls) that prevents GTK 4 /
//! Vulkan ICD probing from waking a sleeping secondary NVIDIA dGPU on hybrid
//! Intel/AMD + NVIDIA laptops.
//!
//! # Safety & Call-Site Contract
//!
//! [`apply_pre_gtk_gpu_policy`] **MUST** be called synchronously as the very first
//! statement of plain `fn main()` — strictly before creating a Tokio runtime,
//! spawning background threads, initializing `tracing`, or calling `gtk::init()`.
//! Under Rust 2024, mutating process environment variables is `unsafe` unless the
//! process is guaranteed single-threaded.

use std::fs;
use std::path::Path;

/// Canonical Linux DRM sysfs directory.
pub const DEFAULT_DRM_SYSFS_PATH: &str = "/sys/class/drm";

/// PCI Vendor ID for Intel integrated/discrete GPUs.
pub const VENDOR_INTEL: u16 = 0x8086;
/// PCI Vendor ID for AMD/ATI integrated/discrete GPUs.
pub const VENDOR_AMD: u16 = 0x1002;
/// PCI Vendor ID for NVIDIA GPUs.
pub const VENDOR_NVIDIA: u16 = 0x10de;

/// Linux runtime power management state parsed from
/// `/sys/class/drm/cardN/device/power/runtime_status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimePowerStatus {
    Suspended,
    Active,
    Suspending,
    Resuming,
    Unsupported,
    Unknown(String),
}

impl RuntimePowerStatus {
    /// Parse raw sysfs `power/runtime_status` text.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "suspended" => Self::Suspended,
            "active" => Self::Active,
            "suspending" => Self::Suspending,
            "resuming" => Self::Resuming,
            "unsupported" => Self::Unsupported,
            other => Self::Unknown(other.to_string()),
        }
    }

    /// Human-readable representation for diagnostics.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Suspended => "suspended",
            Self::Active => "active",
            Self::Suspending => "suspending",
            Self::Resuming => "resuming",
            Self::Unsupported => "unsupported",
            Self::Unknown(s) => s.as_str(),
        }
    }
}

/// Hardware summary for one `/sys/class/drm/cardN` PCI graphics device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrmCardInfo {
    /// DRM card directory name (e.g. `"card0"`, `"card1"`).
    pub card_name: String,
    /// PCI vendor ID (e.g. `0x8086`, `0x1002`, `0x10de`).
    pub vendor_id: u16,
    /// Optional PCI device ID from `device/device`.
    pub device_id: Option<u16>,
    /// Value of `device/boot_vga` (`Some(true)` for `"1"`, `Some(false)` for `"0"`,
    /// `None` when absent on non-VGA PCI classes such as `0x038000` / `0x030200`).
    pub boot_vga: Option<bool>,
    /// Runtime PM state from `device/power/runtime_status`.
    pub runtime_status: RuntimePowerStatus,
}

impl DrmCardInfo {
    /// Returns `true` if this card is an Intel GPU (`0x8086`).
    pub fn is_intel(&self) -> bool {
        self.vendor_id == VENDOR_INTEL
    }

    /// Returns `true` if this card is an AMD GPU (`0x1002`).
    pub fn is_amd(&self) -> bool {
        self.vendor_id == VENDOR_AMD
    }

    /// Returns `true` if this card is a typical laptop iGPU vendor (Intel or AMD).
    pub fn is_igpu_vendor(&self) -> bool {
        self.is_intel() || self.is_amd()
    }

    /// Returns `true` if this card is an NVIDIA GPU (`0x10de`).
    pub fn is_nvidia(&self) -> bool {
        self.vendor_id == VENDOR_NVIDIA
    }

    /// Short vendor display label.
    pub fn vendor_name(&self) -> &'static str {
        match self.vendor_id {
            VENDOR_INTEL => "Intel",
            VENDOR_AMD => "AMD",
            VENDOR_NVIDIA => "NVIDIA",
            _ => "Other",
        }
    }
}

/// Decision computed by the pre-GTK GPU policy engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuRenderDecision {
    /// Leave GTK's default renderer and GDK backends untouched.
    SystemDefault,
    /// Force GTK 4's modern OpenGL renderer (`GSK_RENDERER=gl`, never deprecated
    /// `ngl`) and disable Vulkan ICD probing (`GDK_DISABLE=vulkan`).
    ForceGlNoVulkan { reason: String },
    /// User explicitly configured `GSK_RENDERER` or `BOREAL_GPU_POLICY=system|vulkan`.
    UserOverride,
}

/// Scan a DRM sysfs root (normally `/sys/class/drm`) using pure file reads
/// with zero DRM ioctls.
///
/// Only `card<digits>` entries with a readable `device/vendor` file are returned;
/// connectors (`card1-DP-1`), render nodes (`renderD128`), and `version` are ignored.
pub fn probe_drm_cards(drm_root: &Path) -> Vec<DrmCardInfo> {
    let Ok(entries) = fs::read_dir(drm_root) else {
        return Vec::new();
    };

    let mut indexed_cards: Vec<(u32, DrmCardInfo)> = Vec::new();

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };

        // Match strictly `card<digits>` (exclude `card0-DP-1`, `renderD128`, `version`).
        let Some(card_num) = parse_card_index(name) else {
            continue;
        };

        let device_dir = entry.path().join("device");
        let Some(vendor_raw) = read_sysfs_small(&device_dir.join("vendor")) else {
            continue;
        };
        let Some(vendor_id) = parse_pci_hex_u16(&vendor_raw) else {
            continue;
        };

        let device_id =
            read_sysfs_small(&device_dir.join("device")).and_then(|s| parse_pci_hex_u16(&s));

        let boot_vga =
            read_sysfs_small(&device_dir.join("boot_vga")).and_then(|raw| match raw.trim() {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            });

        let runtime_status = read_sysfs_small(&device_dir.join("power/runtime_status"))
            .map(|s| RuntimePowerStatus::parse(&s))
            .unwrap_or(RuntimePowerStatus::Unsupported);

        indexed_cards.push((
            card_num,
            DrmCardInfo {
                card_name: name.to_string(),
                vendor_id,
                device_id,
                boot_vga,
                runtime_status,
            },
        ));
    }

    indexed_cards.sort_by_key(|(idx, _)| *idx);
    indexed_cards.into_iter().map(|(_, card)| card).collect()
}

/// Probe the live system `/sys/class/drm` directory.
pub fn probe_system_drm_cards() -> Vec<DrmCardInfo> {
    probe_drm_cards(Path::new(DEFAULT_DRM_SYSFS_PATH))
}

/// Pure, side-effect-free evaluation of the pre-GTK GPU rendering policy.
///
/// Precedence:
/// 1. Explicit non-empty `GSK_RENDERER` -> [`GpuRenderDecision::UserOverride`].
/// 2. Explicit `BOREAL_GPU_POLICY`:
///    - `"system"` or `"vulkan"` -> [`GpuRenderDecision::UserOverride`].
///    - `"gl"` -> [`GpuRenderDecision::ForceGlNoVulkan`].
/// 3. Auto-detection from sysfs cards:
///    - Primary Intel (`0x8086`) or AMD (`0x1002`) iGPU with `boot_vga == Some(true)`
///      coexisting with a secondary NVIDIA (`0x10de`) dGPU (`boot_vga != Some(true)`),
///      regardless of whether the dGPU is currently `suspended` or transiently `active`
///      in its autosuspend grace window -> [`GpuRenderDecision::ForceGlNoVulkan`].
///    - Single-GPU NVIDIA desktops, MUX-dGPU laptops (`NVIDIA boot_vga == Some(true)`),
///      or Intel/AMD-only hosts -> [`GpuRenderDecision::SystemDefault`].
pub fn evaluate_gpu_policy(
    cards: &[DrmCardInfo],
    gsk_renderer_env: Option<&str>,
    boreal_policy_env: Option<&str>,
) -> GpuRenderDecision {
    if let Some(renderer) = gsk_renderer_env.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = renderer;
        return GpuRenderDecision::UserOverride;
    }

    if let Some(policy) = boreal_policy_env.map(str::trim).filter(|s| !s.is_empty()) {
        match policy.to_ascii_lowercase().as_str() {
            "system" | "vulkan" => return GpuRenderDecision::UserOverride,
            "gl" => {
                return GpuRenderDecision::ForceGlNoVulkan {
                    reason: "explicit BOREAL_GPU_POLICY=gl override".to_string(),
                };
            }
            _ => {
                // Unknown value: ignore and proceed with safe sysfs auto-detection.
            }
        }
    }

    let primary_igpu = cards
        .iter()
        .find(|card| card.is_igpu_vendor() && card.boot_vga == Some(true));

    let secondary_nvidia = cards
        .iter()
        .find(|card| card.is_nvidia() && card.boot_vga != Some(true));

    if let (Some(igpu), Some(dgpu)) = (primary_igpu, secondary_nvidia) {
        return GpuRenderDecision::ForceGlNoVulkan {
            reason: format!(
                "hybrid GPU detected: primary {} iGPU ({}, boot_vga=1) with secondary NVIDIA dGPU ({}, runtime_status={})",
                igpu.vendor_name(),
                igpu.card_name,
                dgpu.card_name,
                dgpu.runtime_status.as_str(),
            ),
        };
    }

    GpuRenderDecision::SystemDefault
}

/// Apply Boreal's pre-GTK hybrid GPU wake-prevention policy to the current process.
///
/// # Call-Site Requirement (Rust 2024 Single-Threaded Safety)
///
/// Call this synchronously as **line 1 of plain `fn main()`**, strictly before
/// starting a Tokio runtime, spawning any threads, initializing `tracing`, or
/// calling `gtk::init()`.
///
/// When [`GpuRenderDecision::ForceGlNoVulkan`] is selected, this sets:
/// - `GSK_RENDERER=gl` (GTK 4.24 modern OpenGL renderer — never deprecated `ngl`)
/// - `GDK_DISABLE=vulkan` (preserving any pre-existing `GDK_DISABLE` tokens)
///
/// When `BOREAL_GPU_POLICY=vulkan` is explicitly set (and `GSK_RENDERER` is unset),
/// this sets `GSK_RENDERER=vulkan` and returns [`GpuRenderDecision::UserOverride`].
pub fn apply_pre_gtk_gpu_policy() -> GpuRenderDecision {
    let gsk_renderer = std::env::var("GSK_RENDERER").ok();
    let boreal_policy = std::env::var("BOREAL_GPU_POLICY").ok();
    let existing_gdk_disable = std::env::var("GDK_DISABLE").ok();
    let cards = probe_system_drm_cards();

    let (decision, env_updates) = compute_env_updates(
        &cards,
        gsk_renderer.as_deref(),
        boreal_policy.as_deref(),
        existing_gdk_disable.as_deref(),
    );

    for (key, value) in env_updates {
        // SAFETY: Documented contract requires `apply_pre_gtk_gpu_policy()` to be
        // called as line 1 of single-threaded `fn main()` prior to Tokio/GTK/thread
        // initialization.
        unsafe {
            std::env::set_var(key, value);
        }
    }

    decision
}

/// Compute exact environment variable mutations for a given policy evaluation
/// without performing global side effects (enables deterministic parallel unit tests).
pub(crate) fn compute_env_updates(
    cards: &[DrmCardInfo],
    gsk_renderer_env: Option<&str>,
    boreal_policy_env: Option<&str>,
    existing_gdk_disable: Option<&str>,
) -> (GpuRenderDecision, Vec<(&'static str, String)>) {
    let decision = evaluate_gpu_policy(cards, gsk_renderer_env, boreal_policy_env);
    let mut updates = Vec::new();

    match &decision {
        GpuRenderDecision::ForceGlNoVulkan { .. } => {
            updates.push(("GSK_RENDERER", "gl".to_string()));
            updates.push((
                "GDK_DISABLE",
                merge_gdk_disable_vulkan(existing_gdk_disable),
            ));
        }
        GpuRenderDecision::UserOverride => {
            let has_gsk_renderer = gsk_renderer_env
                .map(str::trim)
                .is_some_and(|s| !s.is_empty());
            let wants_vulkan = boreal_policy_env
                .map(str::trim)
                .is_some_and(|s| s.eq_ignore_ascii_case("vulkan"));
            if !has_gsk_renderer && wants_vulkan {
                updates.push(("GSK_RENDERER", "vulkan".to_string()));
            }
        }
        GpuRenderDecision::SystemDefault => {}
    }

    (decision, updates)
}

/// Merge `"vulkan"` into an existing comma/colon/whitespace-separated `GDK_DISABLE`
/// list without clobbering user-provided debug/disable tokens.
pub(crate) fn merge_gdk_disable_vulkan(existing: Option<&str>) -> String {
    let Some(raw) = existing.map(str::trim).filter(|s| !s.is_empty()) else {
        return "vulkan".to_string();
    };

    let already_present = raw
        .split([',', ':', ' ', '\t'])
        .filter(|tok| !tok.is_empty())
        .any(|tok| tok.eq_ignore_ascii_case("vulkan"));

    if already_present {
        raw.to_string()
    } else {
        format!("{raw},vulkan")
    }
}

fn parse_card_index(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("card")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok()
}

fn parse_pci_hex_u16(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u16::from_str_radix(hex, 16).ok()
}

fn read_sysfs_small(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tempfile::TempDir;

    fn write_mock_card(
        root: &Path,
        name: &str,
        vendor: &str,
        device: Option<&str>,
        boot_vga: Option<&str>,
        runtime_status: Option<&str>,
    ) {
        let dev = root.join(name).join("device");
        fs::create_dir_all(dev.join("power")).unwrap();
        fs::write(dev.join("vendor"), format!("{vendor}\n")).unwrap();
        if let Some(d) = device {
            fs::write(dev.join("device"), format!("{d}\n")).unwrap();
        }
        if let Some(b) = boot_vga {
            fs::write(dev.join("boot_vga"), format!("{b}\n")).unwrap();
        }
        if let Some(r) = runtime_status {
            fs::write(dev.join("power/runtime_status"), format!("{r}\n")).unwrap();
        }
    }

    #[test]
    fn optimus_intel_plus_suspended_nvidia_forces_gl_no_vulkan() {
        let tmp = TempDir::new().unwrap();
        write_mock_card(
            tmp.path(),
            "card0",
            "0x8086",
            Some("0x9a49"),
            Some("1"),
            Some("active"),
        );
        write_mock_card(
            tmp.path(),
            "card1",
            "0x10de",
            Some("0x25a0"),
            Some("0"),
            Some("suspended"),
        );
        // Add connector & render node noise that must be ignored.
        fs::create_dir_all(tmp.path().join("card0-eDP-1/device")).unwrap();
        fs::write(tmp.path().join("card0-eDP-1/device/vendor"), "0x10de\n").unwrap();
        fs::create_dir_all(tmp.path().join("renderD128")).unwrap();
        fs::write(tmp.path().join("version"), "drm 1.1.0\n").unwrap();

        let cards = probe_drm_cards(tmp.path());
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].card_name, "card0");
        assert!(cards[0].is_intel());
        assert_eq!(cards[0].boot_vga, Some(true));
        assert_eq!(cards[1].card_name, "card1");
        assert!(cards[1].is_nvidia());
        assert_eq!(cards[1].boot_vga, Some(false));
        assert_eq!(cards[1].runtime_status, RuntimePowerStatus::Suspended);

        let (decision, env_updates) = compute_env_updates(&cards, None, None, None);
        assert!(
            matches!(decision, GpuRenderDecision::ForceGlNoVulkan { ref reason } if reason.contains("Intel") && reason.contains("suspended")),
            "unexpected decision: {decision:?}"
        );
        assert_eq!(
            env_updates,
            vec![
                ("GSK_RENDERER", "gl".to_string()),
                ("GDK_DISABLE", "vulkan".to_string()),
            ]
        );
    }

    #[test]
    fn amd_plus_active_grace_nvidia_forces_gl_no_vulkan() {
        let tmp = TempDir::new().unwrap();
        write_mock_card(
            tmp.path(),
            "card0",
            "0x1002",
            Some("0x15bf"),
            Some("1"),
            Some("active"),
        );
        // Modern NVIDIA 3D controller (class 0x030200) often lacks boot_vga file
        // and may be transiently `active` during its 5s autosuspend grace window.
        write_mock_card(
            tmp.path(),
            "card1",
            "0x10de",
            Some("0x28e0"),
            None,
            Some("active"),
        );

        let cards = probe_drm_cards(tmp.path());
        let (decision, env_updates) = compute_env_updates(&cards, None, None, Some("dmabuf"));
        assert!(
            matches!(decision, GpuRenderDecision::ForceGlNoVulkan { ref reason } if reason.contains("AMD") && reason.contains("active")),
            "unexpected decision: {decision:?}"
        );
        assert_eq!(
            env_updates,
            vec![
                ("GSK_RENDERER", "gl".to_string()),
                ("GDK_DISABLE", "dmabuf,vulkan".to_string()),
            ]
        );
    }

    #[test]
    fn single_gpu_nvidia_desktop_never_triggers() {
        let tmp = TempDir::new().unwrap();
        write_mock_card(
            tmp.path(),
            "card0",
            "0x10de",
            Some("0x2684"),
            Some("1"),
            Some("active"),
        );

        let cards = probe_drm_cards(tmp.path());
        assert_eq!(cards.len(), 1);
        let (decision, env_updates) = compute_env_updates(&cards, None, None, None);
        assert_eq!(decision, GpuRenderDecision::SystemDefault);
        assert!(env_updates.is_empty());
    }

    #[test]
    fn mux_dgpu_primary_nvidia_with_unused_igpu_never_triggers() {
        let tmp = TempDir::new().unwrap();
        write_mock_card(
            tmp.path(),
            "card0",
            "0x10de",
            Some("0x2684"),
            Some("1"),
            Some("active"),
        );
        write_mock_card(
            tmp.path(),
            "card1",
            "0x1002",
            Some("0x164e"),
            Some("0"),
            Some("suspended"),
        );

        let cards = probe_drm_cards(tmp.path());
        let (decision, env_updates) = compute_env_updates(&cards, None, None, None);
        assert_eq!(decision, GpuRenderDecision::SystemDefault);
        assert!(env_updates.is_empty());
    }

    #[test]
    fn explicit_gsk_renderer_and_boreal_gpu_policy_overrides_respected() {
        let hybrid_cards = vec![
            DrmCardInfo {
                card_name: "card0".to_string(),
                vendor_id: VENDOR_INTEL,
                device_id: Some(0x9a49),
                boot_vga: Some(true),
                runtime_status: RuntimePowerStatus::Active,
            },
            DrmCardInfo {
                card_name: "card1".to_string(),
                vendor_id: VENDOR_NVIDIA,
                device_id: Some(0x25a0),
                boot_vga: Some(false),
                runtime_status: RuntimePowerStatus::Suspended,
            },
        ];

        // Explicit GSK_RENDERER wins over everything and leaves env untouched.
        let (d, updates) = compute_env_updates(&hybrid_cards, Some("vulkan"), None, None);
        assert_eq!(d, GpuRenderDecision::UserOverride);
        assert!(updates.is_empty());

        // BOREAL_GPU_POLICY=system disables hybrid intervention.
        let (d, updates) = compute_env_updates(&hybrid_cards, None, Some("system"), None);
        assert_eq!(d, GpuRenderDecision::UserOverride);
        assert!(updates.is_empty());

        // BOREAL_GPU_POLICY=vulkan explicitly requests Vulkan without disabling it.
        let (d, updates) = compute_env_updates(&hybrid_cards, None, Some("vulkan"), None);
        assert_eq!(d, GpuRenderDecision::UserOverride);
        assert_eq!(updates, vec![("GSK_RENDERER", "vulkan".to_string())]);

        // BOREAL_GPU_POLICY=gl forces gl + GDK_DISABLE=vulkan even on single GPU.
        let single_amd = vec![DrmCardInfo {
            card_name: "card1".to_string(),
            vendor_id: VENDOR_AMD,
            device_id: Some(0x1586),
            boot_vga: None,
            runtime_status: RuntimePowerStatus::Active,
        }];
        let (d, updates) = compute_env_updates(&single_amd, None, Some("gl"), Some("vulkan"));
        assert!(matches!(d, GpuRenderDecision::ForceGlNoVulkan { .. }));
        assert_eq!(
            updates,
            vec![
                ("GSK_RENDERER", "gl".to_string()),
                ("GDK_DISABLE", "vulkan".to_string()),
            ]
        );
    }

    #[test]
    fn live_system_sysfs_drm_probe_is_fast_and_valid() {
        let start = Instant::now();
        let cards = probe_system_drm_cards();
        let elapsed = start.elapsed();

        assert!(
            elapsed.as_millis() < 50,
            "sysfs DRM probe took unexpectedly long: {elapsed:?}"
        );
        // On a live desktop/laptop Linux host with /sys/class/drm present,
        // verify card names are strictly `card<digits>` and policy evaluation succeeds.
        if Path::new(DEFAULT_DRM_SYSFS_PATH).is_dir() {
            for card in &cards {
                assert!(
                    parse_card_index(&card.card_name).is_some(),
                    "non-card entry leaked into DRM probe: {}",
                    card.card_name
                );
                assert_ne!(card.vendor_id, 0);
            }
            let decision = evaluate_gpu_policy(&cards, None, None);
            // If no NVIDIA GPU is attached on this host, decision must be SystemDefault.
            if !cards.iter().any(DrmCardInfo::is_nvidia) {
                assert_eq!(decision, GpuRenderDecision::SystemDefault);
            }
        }
    }
}
