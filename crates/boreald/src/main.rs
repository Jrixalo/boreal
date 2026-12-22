// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `boreald` — On-demand Session D-Bus daemon (`dev.boreal.Store1`) with multi-domain
//! persistent transaction executor, `dev.boreal.Helper1` bridge, and 45s exit-on-idle.

use anyhow::Result;
use boreal_core::BorealPaths;
use boreald::service::{DaemonConfig, run_daemon};
use clap::Parser;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "boreald",
    version,
    about = "Boreal Software Store Session D-Bus Daemon (dev.boreal.Store1)"
)]
struct Cli {
    /// Exit cleanly after this many seconds of inactivity with zero active jobs (0 disables exit-on-idle).
    #[arg(long, default_value_t = 45)]
    idle_timeout_sec: u64,

    /// Fail-closed timeout in seconds when awaiting interactive user prompts (GPG key, fwupd, offline collision).
    #[arg(long, default_value_t = 120)]
    prompt_timeout_sec: u64,

    /// Override root directory for Boreal cache/state/data/config paths.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,

    /// Explicit directory containing curated data assets used when TriggerSync is invoked.
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let paths = match cli.root {
        Some(dir) => BorealPaths::from_root(dir),
        None => BorealPaths::resolve(),
    };

    let config = DaemonConfig {
        paths,
        data_dir: cli.data_dir,
        idle_timeout_sec: cli.idle_timeout_sec,
        prompt_timeout_sec: cli.prompt_timeout_sec,
    };

    run_daemon(config).await
}
