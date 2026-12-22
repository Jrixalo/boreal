// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `DevToolsBackend`: probes Homebrew, Distrobox, Toolbx, `mise`, and `systemd-sysext`.

use crate::circuit::{CircuitBreaker, CircuitConfig};
use crate::host::command_exists;
use crate::traits::{BackendBase, BackendHealth, DevEnvironment, DevToolBackend, DevToolRecord};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use boreal_core::BackendCaps;
use boreal_core::paths::{HELPER_BUS_NAME, HELPER_BUS_PATH};
use std::path::{Path, PathBuf};

pub const LINUXBREW_BIN: &str = "/home/linuxbrew/.linuxbrew/bin/brew";
pub const SYSEXT_DIRS: &[&str] = &[
    "/var/lib/extensions",
    "/run/extensions",
    "/usr/lib/extensions",
];

/// Developer & CLI tool environment manager (unprivileged except `SysextRefresh`).
pub struct DevToolsBackend {
    breaker: CircuitBreaker,
}

impl Default for DevToolsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl DevToolsBackend {
    pub fn new() -> Self {
        Self {
            breaker: CircuitBreaker::new("devtools", CircuitConfig::default()),
        }
    }

    pub fn brew_path() -> Option<PathBuf> {
        let default = PathBuf::from(LINUXBREW_BIN);
        if default.is_file() {
            return Some(default);
        }
        if command_exists("brew") {
            return Some(PathBuf::from("brew"));
        }
        None
    }

    pub fn mise_path() -> Option<PathBuf> {
        if command_exists("mise") {
            return Some(PathBuf::from("mise"));
        }
        if let Some(home) = std::env::var_os("HOME") {
            let local = Path::new(&home).join(".local/bin/mise");
            if local.is_file() {
                return Some(local);
            }
        }
        None
    }

    /// Probe installed Homebrew formulae with `HOMEBREW_NO_AUTO_UPDATE=1`.
    pub async fn list_homebrew_formulae(&self) -> Result<Vec<DevToolRecord>> {
        let Some(brew) = Self::brew_path() else {
            return Ok(Vec::new());
        };
        let out = tokio::process::Command::new(&brew)
            .env("HOMEBREW_NO_AUTO_UPDATE", "1")
            .args(["list", "--formula", "--versions"])
            .output()
            .await
            .context("failed to query Homebrew installed formulae")?;
        if !out.status.success() {
            return Ok(Vec::new());
        }
        Ok(parse_brew_list_versions(&String::from_utf8_lossy(
            &out.stdout,
        )))
    }

    /// Probe Distrobox containers via `distrobox list --no-color`.
    pub async fn list_distrobox_containers(&self) -> Result<Vec<DevEnvironment>> {
        if !command_exists("distrobox") {
            return Ok(Vec::new());
        }
        let out = tokio::process::Command::new("distrobox")
            .args(["list", "--no-color"])
            .output()
            .await
            .context("failed to run `distrobox list --no-color`")?;
        if !out.status.success() {
            return Ok(Vec::new());
        }
        Ok(parse_distrobox_list(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Probe Toolbx containers via `toolbox list -c`.
    pub async fn list_toolbox_containers(&self) -> Result<Vec<DevEnvironment>> {
        if !command_exists("toolbox") {
            return Ok(Vec::new());
        }
        let out = tokio::process::Command::new("toolbox")
            .args(["list", "-c"])
            .output()
            .await
            .context("failed to run `toolbox list -c`")?;
        if !out.status.success() {
            return Ok(Vec::new());
        }
        Ok(parse_toolbox_list(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Probe installed `mise` tool runtimes via `mise ls --json`.
    pub async fn list_mise_tools(&self) -> Result<Vec<DevToolRecord>> {
        let Some(mise) = Self::mise_path() else {
            return Ok(Vec::new());
        };
        let out = tokio::process::Command::new(&mise)
            .args(["ls", "--json"])
            .output()
            .await
            .context("failed to run `mise ls --json`")?;
        if !out.status.success() {
            return Ok(Vec::new());
        }
        Ok(parse_mise_ls_json(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Inspect `systemd-sysext` extension directories (`/var/lib/extensions`, etc.).
    pub fn list_sysext_extensions() -> Vec<DevEnvironment> {
        let dirs: Vec<PathBuf> = SYSEXT_DIRS.iter().map(PathBuf::from).collect();
        Self::list_sysext_extensions_in(&dirs)
    }

    pub fn list_sysext_extensions_in(dirs: &[PathBuf]) -> Vec<DevEnvironment> {
        let mut exts = Vec::new();
        for dir in dirs {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let ext_name = name.strip_suffix(".raw").unwrap_or(&name).to_string();
                exts.push(DevEnvironment {
                    kind: "systemd-sysext".to_string(),
                    name: ext_name,
                    id: None,
                    status: "present".to_string(),
                    image_or_path: path.display().to_string(),
                    available: true,
                });
            }
        }
        exts.sort_by(|a, b| a.name.cmp(&b.name));
        exts
    }

    /// Request privileged `systemd-sysext` refresh/merge/unmerge via `dev.boreal.Helper1`.
    pub async fn refresh_sysext(&self, action: &str) -> Result<(bool, String)> {
        if !matches!(action, "merge" | "unmerge" | "refresh") {
            bail!("unsupported sysext action '{action}'; expected merge|unmerge|refresh");
        }
        let conn = zbus::Connection::system().await?;
        let proxy =
            zbus::Proxy::new(&conn, HELPER_BUS_NAME, HELPER_BUS_PATH, HELPER_BUS_NAME).await?;
        let res: (bool, String) = proxy
            .call("SysextRefresh", &(action,))
            .await
            .context("dev.boreal.Helper1.SysextRefresh failed")?;
        Ok(res)
    }
}

#[async_trait]
impl BackendBase for DevToolsBackend {
    fn id(&self) -> &'static str {
        "devtools"
    }

    fn display_name(&self) -> &'static str {
        "Developer & CLI Environments"
    }

    fn capabilities(&self) -> BackendCaps {
        BackendCaps::CATALOG_BROWSE | BackendCaps::INSTALL_REMOVE | BackendCaps::LIVE_UPDATES
    }

    fn health(&self) -> BackendHealth {
        self.breaker.health()
    }
}

#[async_trait]
impl DevToolBackend for DevToolsBackend {
    async fn list_environments(&self) -> Result<Vec<DevEnvironment>> {
        let mut envs = Vec::new();
        if let Some(brew) = Self::brew_path() {
            envs.push(DevEnvironment {
                kind: "homebrew".to_string(),
                name: "Homebrew".to_string(),
                id: None,
                status: "available".to_string(),
                image_or_path: brew.display().to_string(),
                available: true,
            });
        }
        if let Some(mise) = Self::mise_path() {
            envs.push(DevEnvironment {
                kind: "mise".to_string(),
                name: "mise".to_string(),
                id: None,
                status: "available".to_string(),
                image_or_path: mise.display().to_string(),
                available: true,
            });
        }
        if let Ok(mut dboxes) = self.list_distrobox_containers().await {
            envs.append(&mut dboxes);
        }
        if let Ok(mut tboxes) = self.list_toolbox_containers().await {
            envs.append(&mut tboxes);
        }
        envs.extend(Self::list_sysext_extensions());
        Ok(envs)
    }

    async fn list_installed_tools(&self) -> Result<Vec<DevToolRecord>> {
        let mut tools = Vec::new();
        if let Ok(mut brew) = self.list_homebrew_formulae().await {
            tools.append(&mut brew);
        }
        if let Ok(mut mise) = self.list_mise_tools().await {
            tools.append(&mut mise);
        }
        Ok(tools)
    }

    async fn install_tool(&self, provider: &str, name: &str) -> Result<String> {
        validate_tool_name(name)?;
        match provider {
            "homebrew" => {
                let brew = Self::brew_path().context("Homebrew is not installed")?;
                let out = tokio::process::Command::new(brew)
                    .env("HOMEBREW_NO_AUTO_UPDATE", "1")
                    .args(["install", "--", name])
                    .output()
                    .await?;
                if !out.status.success() {
                    bail!(
                        "brew install failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            }
            "mise" => {
                let mise = Self::mise_path().context("mise is not installed")?;
                let out = tokio::process::Command::new(mise)
                    .args(["use", "-g", "--", name])
                    .output()
                    .await?;
                if !out.status.success() {
                    bail!("mise use failed: {}", String::from_utf8_lossy(&out.stderr));
                }
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            }
            other => bail!("unsupported devtool provider '{other}'"),
        }
    }

    async fn remove_tool(&self, provider: &str, name: &str) -> Result<String> {
        validate_tool_name(name)?;
        match provider {
            "homebrew" => {
                let brew = Self::brew_path().context("Homebrew is not installed")?;
                let out = tokio::process::Command::new(brew)
                    .env("HOMEBREW_NO_AUTO_UPDATE", "1")
                    .args(["uninstall", "--", name])
                    .output()
                    .await?;
                if !out.status.success() {
                    bail!(
                        "brew uninstall failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            }
            "mise" => {
                let mise = Self::mise_path().context("mise is not installed")?;
                let out = tokio::process::Command::new(mise)
                    .args(["uninstall", "--", name])
                    .output()
                    .await?;
                if !out.status.success() {
                    bail!(
                        "mise uninstall failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            }
            other => bail!("unsupported devtool provider '{other}'"),
        }
    }

    async fn export_desktop_app(
        &self,
        container: &str,
        app_name: &str,
        enable: bool,
    ) -> Result<String> {
        validate_tool_name(container)?;
        validate_tool_name(app_name)?;
        let mut args = vec![
            "enter",
            container,
            "--",
            "distrobox-export",
            "--app",
            app_name,
        ];
        if !enable {
            args.push("--delete");
        }
        let out = tokio::process::Command::new("distrobox")
            .args(&args)
            .output()
            .await
            .context("failed to run distrobox-export")?;
        if !out.status.success() {
            bail!(
                "distrobox-export failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

pub fn parse_brew_list_versions(output: &str) -> Vec<DevToolRecord> {
    let mut records = Vec::new();
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        let version = parts.last().unwrap_or_default().to_string();
        records.push(DevToolRecord {
            provider: "homebrew".to_string(),
            name: name.to_string(),
            version,
            description: None,
            path: None,
        });
    }
    records
}

pub fn parse_distrobox_list(output: &str) -> Vec<DevEnvironment> {
    let mut envs = Vec::new();
    for (idx, line) in output.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || idx == 0 && trimmed.starts_with("ID") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('|').map(str::trim).collect();
        if cols.len() < 4 {
            continue;
        }
        envs.push(DevEnvironment {
            kind: "distrobox".to_string(),
            id: Some(cols[0].to_string()),
            name: cols[1].to_string(),
            status: cols[2].to_string(),
            image_or_path: cols[3].to_string(),
            available: true,
        });
    }
    envs
}

pub fn parse_toolbox_list(output: &str) -> Vec<DevEnvironment> {
    let mut envs = Vec::new();
    for (idx, line) in output.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || (idx == 0 && trimmed.starts_with("CONTAINER ID")) {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        envs.push(DevEnvironment {
            kind: "toolbox".to_string(),
            id: Some(cols[0].to_string()),
            name: cols[1].to_string(),
            status: cols.get(3).copied().unwrap_or("unknown").to_string(),
            image_or_path: cols.last().copied().unwrap_or_default().to_string(),
            available: true,
        });
    }
    envs
}

pub fn parse_mise_ls_json(json: &str) -> Vec<DevToolRecord> {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let mut tools = Vec::new();
    for (name, arr_val) in map {
        if let Some(arr) = arr_val.as_array() {
            for item in arr {
                let version = item
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let path = item
                    .get("install_path")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from);
                tools.push(DevToolRecord {
                    provider: "mise".to_string(),
                    name: name.clone(),
                    version,
                    description: None,
                    path,
                });
            }
        }
    }
    tools
}

fn validate_tool_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.starts_with('-')
        || name.chars().any(char::is_whitespace)
        || name.contains("..")
    {
        bail!("invalid tool/container identifier: '{name}'");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_distrobox_and_mise_outputs() {
        let dbx = "ID           | NAME                 | STATUS             | IMAGE\nabc123456789 | fedora-dev           | Up 2 hours         | registry.fedoraproject.org/fedora-toolbox:45\n";
        let envs = parse_distrobox_list(dbx);
        assert_eq!(envs.len(), 1);
        assert_eq!(envs[0].name, "fedora-dev");
        assert_eq!(envs[0].id.as_deref(), Some("abc123456789"));

        let mise = r#"{"node":[{"version":"22.12.0","install_path":"/home/u/.local/share/mise/installs/node/22.12.0"}]}"#;
        let tools = parse_mise_ls_json(mise);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "node");
        assert_eq!(tools[0].version, "22.12.0");
    }
}
