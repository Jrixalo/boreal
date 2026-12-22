// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `boreal-sync` — Oneshot catalog & metadata synchronization worker for Boreal.

use anyhow::Result;
use boreal_core::BorealPaths;
use boreald::sync::{SyncConfig, run_sync};
use clap::Parser;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "boreal-sync",
    version,
    about = "Synchronize Fedora AppStream, RPM, Flatpak, and curated CLI catalogs into Boreal's atomic WAL database"
)]
struct Cli {
    /// Force a full catalog rebuild even if pre-flight checks show no changes.
    #[arg(long)]
    force: bool,

    /// Skip remote metadata pulls; perform fast local-only rpmdb/AppStream/Flatpak re-index.
    #[arg(long)]
    local_only: bool,

    /// Skip live RPM streaming via dnf5daemon (index AppStream, Flatpak, and curated CLI overlay only).
    #[arg(long)]
    skip_rpm: bool,

    /// Respect NetworkManager metered/captive-portal state (with 24h max deferral).
    #[arg(long, default_value_t = true, num_args = 0..=1, default_missing_value = "true")]
    respect_metered: bool,

    /// Respect UPower OnBattery and PowerProfiles power-saver state (with 24h max deferral).
    #[arg(long, default_value_t = true, num_args = 0..=1, default_missing_value = "true")]
    respect_power_saver: bool,

    /// Override root directory for Boreal cache/state/data/config paths.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,

    /// Explicit directory containing cli-overlay.json, id-equivalences.json, and curated.d/.
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,

    /// Print structured timing and count summary as JSON to stdout.
    #[arg(long)]
    json: bool,

    /// Disable Frame-1 local icon WebP precaching into media cache.
    #[arg(long)]
    no_precache_icons: bool,

    /// Skip emitting NotifyCatalogUpdated to running boreald on Session D-Bus.
    #[arg(long)]
    no_notify: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    let default_level = if cli.json { "warn" } else { "info" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();

    let paths = match cli.root {
        Some(dir) => BorealPaths::from_root(dir),
        None => BorealPaths::resolve(),
    };

    let config = SyncConfig {
        paths,
        data_dir: cli.data_dir,
        force: cli.force,
        local_only: cli.local_only,
        skip_rpm: cli.skip_rpm,
        respect_metered: cli.respect_metered,
        respect_power_saver: cli.respect_power_saver,
        precache_icons: !cli.no_precache_icons,
        notify_daemon: !cli.no_notify,
        locale: None,
    };

    let summary = run_sync(config).await?;

    if cli.json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else if summary.skipped_unchanged {
        println!(
            "boreal-sync: catalog g{} unchanged (pre-flight {} ms, zero daemon wake)",
            summary.generation, summary.timings.preflight_ms
        );
    } else {
        println!(
            "boreal-sync: activated catalog g{} ({} apps, {} packages, {} binaries, {} advisories, {} flatpaks installed ({} apps, {} runtimes), {:.2} MiB) in {} ms",
            summary.generation,
            summary.apps_inserted,
            summary.packages_inserted,
            summary.binaries_inserted,
            summary.advisories_count,
            summary.flatpak_installed_apps_count + summary.flatpak_installed_runtimes_count,
            summary.flatpak_installed_apps_count,
            summary.flatpak_installed_runtimes_count,
            summary.db_size_bytes as f64 / (1024.0 * 1024.0),
            summary.timings.total_ms
        );
    }

    Ok(())
}
