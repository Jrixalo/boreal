// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `FwupdBackend` System D-Bus client for `org.freedesktop.fwupd`.
//!
//! Handles desktop AC-only `BatteryLevel == 101` (`FWUPD_BATTERY_LEVEL_INVALID`),
//! `BatteryThreshold`, UPower `OnBattery`, TPM2/LUKS pre-UEFI-capsule advisories,
//! `GetDevices`, `GetUpgrades`, `GetHistory`, `GetResults(device_id)`, and `OwnedFd` installs.

use crate::circuit::{CircuitBreaker, CircuitConfig};
use crate::traits::{
    BackendBase, BackendHealth, FirmwareBackend, FirmwareBatteryGate, FirmwareDevice,
    FirmwareResult, FirmwareUpdate,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use boreal_core::BackendCaps;
use std::collections::HashMap;
use std::path::Path;
use zbus::zvariant::{Fd, OwnedValue, Value};

pub const FWUPD_BUS_NAME: &str = "org.freedesktop.fwupd";
pub const FWUPD_OBJECT_PATH: &str = "/";
pub const FWUPD_INTERFACE: &str = "org.freedesktop.fwupd";

/// Desktop / AC-only invalid battery level sentinel returned by `fwupd`.
pub const FWUPD_BATTERY_LEVEL_INVALID: u32 = 101;

/// `FwupdFeatureFlags` bits passed to `SetFeatureFlags`.
pub const FWUPD_FEATURE_CAN_REPORT: u64 = 1 << 0;
pub const FWUPD_FEATURE_DETACH_ACTION: u64 = 1 << 1;
pub const FWUPD_FEATURE_UPDATE_ACTION: u64 = 1 << 2;
pub const FWUPD_FEATURE_REQUESTS: u64 = 1 << 4;
pub const FWUPD_FEATURE_FDE_WARNING: u64 = 1 << 5;

/// Common `FwupdDeviceFlags` bit masks from `fwupd-enums.h`.
pub const FWUPD_DEVICE_FLAG_INTERNAL: u64 = 1 << 0;
pub const FWUPD_DEVICE_FLAG_UPDATABLE: u64 = 1 << 1;
pub const FWUPD_DEVICE_FLAG_ONLY_OFFLINE: u64 = 1 << 2;
pub const FWUPD_DEVICE_FLAG_NEEDS_REBOOT: u64 = 1 << 4;
pub const FWUPD_DEVICE_FLAG_NEEDS_BOOTLOADER: u64 = 1 << 6;

/// System D-Bus client for `org.freedesktop.fwupd`.
pub struct FwupdBackend {
    breaker: CircuitBreaker,
}

impl Default for FwupdBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FwupdBackend {
    pub fn new() -> Self {
        Self {
            breaker: CircuitBreaker::new("fwupd", CircuitConfig::default()),
        }
    }

    async fn connect_proxy(&self) -> Result<zbus::Proxy<'static>> {
        let conn = zbus::Connection::system()
            .await
            .context("failed to connect to System D-Bus for fwupd")?;
        let proxy = zbus::Proxy::new(&conn, FWUPD_BUS_NAME, FWUPD_OBJECT_PATH, FWUPD_INTERFACE)
            .await
            .context("failed to create org.freedesktop.fwupd proxy")?;

        // Best-effort feature flags negotiation (`CAN_REPORT | REQUESTS | UPDATE_ACTION | DETACH_ACTION | FDE_WARNING`).
        let flags = FWUPD_FEATURE_CAN_REPORT
            | FWUPD_FEATURE_DETACH_ACTION
            | FWUPD_FEATURE_UPDATE_ACTION
            | FWUPD_FEATURE_REQUESTS
            | FWUPD_FEATURE_FDE_WARNING;
        let _ = proxy.call::<_, _, ()>("SetFeatureFlags", &(flags,)).await;
        Ok(proxy)
    }

    /// Query `GetDevices` from `org.freedesktop.fwupd`.
    pub async fn get_devices(&self) -> Result<Vec<FirmwareDevice>> {
        let proxy = self.connect_proxy().await?;
        let raw: Vec<HashMap<String, OwnedValue>> = proxy
            .call("GetDevices", &())
            .await
            .context("fwupd GetDevices failed")?;

        let mut devices = Vec::with_capacity(raw.len());
        for d in raw {
            let device_id = get_str(&d, "DeviceId").unwrap_or_default();
            if device_id.is_empty() {
                continue;
            }
            let flags = get_u64(&d, "Flags").unwrap_or(0);
            devices.push(FirmwareDevice {
                device_id,
                name: get_str(&d, "Name").unwrap_or_else(|| "Unknown Device".to_string()),
                vendor: get_str(&d, "Vendor").unwrap_or_default(),
                summary: get_str(&d, "Summary").unwrap_or_default(),
                version: get_str(&d, "Version").unwrap_or_default(),
                version_lowest: get_str(&d, "VersionLowest"),
                protocol: get_str(&d, "Protocol"),
                plugin: get_str(&d, "Plugin"),
                flags,
                update_state: get_u32(&d, "UpdateState").unwrap_or(0),
                updatable: (flags & FWUPD_DEVICE_FLAG_UPDATABLE) != 0,
                is_internal: (flags & FWUPD_DEVICE_FLAG_INTERNAL) != 0,
                needs_reboot: (flags & FWUPD_DEVICE_FLAG_NEEDS_REBOOT) != 0,
                needs_bootloader: (flags & FWUPD_DEVICE_FLAG_NEEDS_BOOTLOADER) != 0,
                only_offline: (flags & FWUPD_DEVICE_FLAG_ONLY_OFFLINE) != 0,
                icon: get_str_list(&d, "Icon"),
            });
        }
        Ok(devices)
    }

    /// Query `GetUpgrades(device_id)` for a single device (returns empty Vec on `NothingToDo`).
    pub async fn get_upgrades_for_device(
        &self,
        device: &FirmwareDevice,
    ) -> Result<Vec<FirmwareUpdate>> {
        let proxy = self.connect_proxy().await?;
        let raw_res: zbus::Result<Vec<HashMap<String, OwnedValue>>> = proxy
            .call("GetUpgrades", &(device.device_id.as_str(),))
            .await;

        let raw = match raw_res {
            Ok(v) => v,
            Err(err) => {
                let s = err.to_string();
                if s.contains("NothingToDo")
                    || s.contains("NotSupported")
                    || s.contains("No upgrades")
                    || s.contains("not updatable")
                {
                    return Ok(Vec::new());
                }
                return Err(err).context("fwupd GetUpgrades failed");
            }
        };

        let is_uefi = device
            .plugin
            .as_deref()
            .is_some_and(|p| p.contains("uefi_capsule") || p.contains("uefi"))
            || device
                .protocol
                .as_deref()
                .is_some_and(|p| p.contains("org.uefi.capsule"));

        let mut updates = Vec::with_capacity(raw.len());
        for rel in raw {
            let version = get_str(&rel, "Version").unwrap_or_default();
            if version.is_empty() {
                continue;
            }
            let summary = get_str(&rel, "Summary").unwrap_or_default();
            let description = get_str(&rel, "Description").unwrap_or_default();
            let urgency = get_u32(&rel, "Urgency").unwrap_or(0);
            let size_bytes = get_u64(&rel, "Size").unwrap_or(0);
            let checksums = get_str_list(&rel, "Checksum");
            let locations = get_str_list(&rel, "Locations");
            let needs_reboot = device.needs_reboot || device.only_offline || is_uefi;

            updates.push(FirmwareUpdate {
                device_id: device.device_id.clone(),
                device_name: device.name.clone(),
                version,
                summary,
                description,
                urgency,
                size_bytes,
                checksums,
                locations,
                needs_reboot,
                is_uefi_capsule: is_uefi,
            });
        }
        Ok(updates)
    }

    /// Query `GetHistory` for previous firmware updates across all devices.
    pub async fn get_history(&self) -> Result<Vec<FirmwareResult>> {
        let proxy = self.connect_proxy().await?;
        let raw_res: zbus::Result<Vec<HashMap<String, OwnedValue>>> =
            proxy.call("GetHistory", &()).await;
        let raw = match raw_res {
            Ok(v) => v,
            Err(err) if err.to_string().contains("NothingToDo") => return Ok(Vec::new()),
            Err(err) => return Err(err).context("fwupd GetHistory failed"),
        };

        Ok(raw.into_iter().map(parse_fwupd_result_map).collect())
    }

    /// Query `GetResults(device_id)` (verified 1-argument Fedora 45 signature!).
    pub async fn get_results(&self, device_id: &str) -> Result<Option<FirmwareResult>> {
        let proxy = self.connect_proxy().await?;
        let raw_res: zbus::Result<HashMap<String, OwnedValue>> =
            proxy.call("GetResults", &(device_id,)).await;
        match raw_res {
            Ok(map) => Ok(Some(parse_fwupd_result_map(map))),
            Err(err) => {
                let s = err.to_string();
                if s.contains("NothingToDo") || s.contains("NotFound") {
                    Ok(None)
                } else {
                    Err(err).context("fwupd GetResults failed")
                }
            }
        }
    }

    /// Check battery level (`101` desktop sentinel), battery threshold, UPower AC state,
    /// and TPM2/LUKS presence before authorizing a UEFI capsule update.
    pub async fn check_battery_gate(&self) -> Result<FirmwareBatteryGate> {
        let proxy = self.connect_proxy().await?;
        let battery_level: u32 = proxy
            .get_property("BatteryLevel")
            .await
            .unwrap_or(FWUPD_BATTERY_LEVEL_INVALID);
        let battery_threshold: u32 = proxy.get_property("BatteryThreshold").await.unwrap_or(10);
        let on_battery = query_upower_on_battery().await;
        let tpm2_luks = detect_tpm2_luks_host();

        Ok(evaluate_battery_gate(
            battery_level,
            battery_threshold,
            on_battery,
            tpm2_luks,
        ))
    }
}

/// Pure, testable battery & TPM2/LUKS policy evaluator.
pub fn evaluate_battery_gate(
    battery_level: u32,
    battery_threshold: u32,
    on_battery: Option<bool>,
    tpm2_luks_detected: bool,
) -> FirmwareBatteryGate {
    let is_desktop_ac_sentinel = battery_level == FWUPD_BATTERY_LEVEL_INVALID;
    let (allowed, block_reason) = if is_desktop_ac_sentinel {
        (true, None)
    } else if battery_level < battery_threshold {
        (
            false,
            Some(format!(
                "Battery level ({battery_level}%) is below firmware threshold ({battery_threshold}%)."
            )),
        )
    } else if on_battery == Some(true) && battery_level < 50 {
        (
            false,
            Some(format!(
                "System is running on battery ({battery_level}%); connect AC power before flashing firmware."
            )),
        )
    } else {
        (true, None)
    };

    let tpm2_luks_advisory = if tpm2_luks_detected {
        Some(
            "UEFI firmware updates alter TPM2 PCR measurements and may require your LUKS disk encryption recovery passphrase on next boot."
                .to_string(),
        )
    } else {
        None
    };

    FirmwareBatteryGate {
        battery_level,
        battery_threshold,
        is_desktop_ac_sentinel,
        on_battery,
        allowed,
        block_reason,
        tpm2_luks_detected,
        tpm2_luks_advisory,
    }
}

/// Detect whether the host has a TPM2 device and active LUKS disk encryption.
pub fn detect_tpm2_luks_host() -> bool {
    let has_tpm2 = Path::new("/dev/tpmrm0").exists() || Path::new("/dev/tpm0").exists();
    if !has_tpm2 {
        return false;
    }

    if let Ok(crypttab) = std::fs::read_to_string("/etc/crypttab") {
        let has_entry = crypttab.lines().any(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#')
        });
        if has_entry {
            return true;
        }
    }

    if let Ok(rd) = std::fs::read_dir("/sys/class/block") {
        for entry in rd.flatten() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|n| n.starts_with("dm-")) {
                let uuid_path = entry.path().join("dm/uuid");
                if let Ok(uuid) = std::fs::read_to_string(uuid_path)
                    && uuid.trim().starts_with("CRYPT-LUKS")
                {
                    return true;
                }
            }
        }
    }

    false
}

async fn query_upower_on_battery() -> Option<bool> {
    let conn = zbus::Connection::system().await.ok()?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower",
        "org.freedesktop.UPower",
    )
    .await
    .ok()?;
    proxy.get_property::<bool>("OnBattery").await.ok()
}

#[async_trait]
impl BackendBase for FwupdBackend {
    fn id(&self) -> &'static str {
        "fwupd"
    }

    fn display_name(&self) -> &'static str {
        "Hardware Firmware (fwupd)"
    }

    fn capabilities(&self) -> BackendCaps {
        BackendCaps::CATALOG_BROWSE
            | BackendCaps::LIVE_UPDATES
            | BackendCaps::OFFLINE_UPDATES
            | BackendCaps::HISTORY_READ
            | BackendCaps::LOCAL_FILE_INSTALL
    }

    fn health(&self) -> BackendHealth {
        self.breaker.health()
    }
}

#[async_trait]
impl FirmwareBackend for FwupdBackend {
    async fn list_devices(&self) -> Result<Vec<FirmwareDevice>> {
        self.get_devices().await
    }

    async fn list_updates(&self) -> Result<Vec<FirmwareUpdate>> {
        let devices = self.get_devices().await?;
        let mut updates = Vec::new();
        for dev in devices.iter().filter(|d| d.updatable) {
            if let Ok(mut dev_updates) = self.get_upgrades_for_device(dev).await {
                updates.append(&mut dev_updates);
            }
        }
        Ok(updates)
    }

    async fn battery_gate(&self) -> Result<FirmwareBatteryGate> {
        self.check_battery_gate().await
    }

    async fn install_update(&self, device_id: &str, cab_path: &Path) -> Result<()> {
        let gate = self.check_battery_gate().await?;
        if !gate.allowed {
            anyhow::bail!(
                "firmware install blocked by battery gate: {}",
                gate.block_reason.unwrap_or_default()
            );
        }
        // Pass firmware cabinet via OwnedFd (never passing raw $HOME paths to system daemon!).
        let file = std::fs::File::open(cab_path)
            .with_context(|| format!("failed to open firmware archive {}", cab_path.display()))?;
        let proxy = self.connect_proxy().await?;
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        proxy
            .call::<_, _, ()>("Install", &(device_id, Fd::from(&file), opts))
            .await
            .context("fwupd Install failed")?;
        Ok(())
    }

    async fn last_boot_results(&self) -> Result<Vec<FirmwareResult>> {
        self.get_history().await
    }
}

fn parse_fwupd_result_map(map: HashMap<String, OwnedValue>) -> FirmwareResult {
    FirmwareResult {
        device_id: get_str(&map, "DeviceId").unwrap_or_default(),
        device_name: get_str(&map, "Name").unwrap_or_default(),
        update_state: get_u32(&map, "UpdateState").unwrap_or(0),
        update_error: get_str(&map, "UpdateError").filter(|s| !s.is_empty()),
        version: get_str(&map, "Version").filter(|s| !s.is_empty()),
        modified: get_u64(&map, "Modified").unwrap_or(0),
    }
}

fn get_str(map: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    match &**map.get(key)? {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

fn get_u32(map: &HashMap<String, OwnedValue>, key: &str) -> Option<u32> {
    match &**map.get(key)? {
        Value::U32(n) => Some(*n),
        Value::U64(n) => Some(*n as u32),
        Value::I32(n) if *n >= 0 => Some(*n as u32),
        _ => None,
    }
}

fn get_u64(map: &HashMap<String, OwnedValue>, key: &str) -> Option<u64> {
    match &**map.get(key)? {
        Value::U64(n) => Some(*n),
        Value::U32(n) => Some(*n as u64),
        Value::I64(n) if *n >= 0 => Some(*n as u64),
        _ => None,
    }
}

fn get_str_list(map: &HashMap<String, OwnedValue>, key: &str) -> Vec<String> {
    let Some(v) = map.get(key) else {
        return Vec::new();
    };
    let Value::Array(arr) = &**v else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|elem| match elem {
            Value::Str(s) => Some(s.to_string()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_gate_handles_desktop_sentinel_101_and_low_battery() {
        let desktop = evaluate_battery_gate(101, 10, None, true);
        assert!(desktop.is_desktop_ac_sentinel);
        assert!(desktop.allowed);
        assert!(desktop.tpm2_luks_advisory.is_some());

        let low = evaluate_battery_gate(8, 10, Some(true), false);
        assert!(!low.is_desktop_ac_sentinel);
        assert!(!low.allowed);
        assert!(low.block_reason.is_some());

        let healthy_laptop = evaluate_battery_gate(85, 10, Some(false), false);
        assert!(healthy_laptop.allowed);
        assert!(healthy_laptop.tpm2_luks_advisory.is_none());
    }
}
