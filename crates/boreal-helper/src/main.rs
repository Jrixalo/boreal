// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! `boreal-helper` — Minimal root System D-Bus daemon (`dev.boreal.Helper1`).
//!
//! Strictly limited to verified upstream Fedora daemon gaps (DNF5 history undo/rollback,
//! sanitized `.repo` & COPR management, FD-verified local RPM staging, `bootc`, and
//! `systemd-sysext`), with fail-closed Polkit authorization and 30-second exit-on-idle.

mod exec;
mod polkit;
mod service;
mod validate;

use crate::exec::CommandRunner;
use crate::service::{
    HelperPaths, HelperService, IdleTracker, STAGED_RPM_TTL, sweep_stale_staged_rpms,
};
use anyhow::{Context, Result, bail};
use boreal_core::paths::{HELPER_BUS_NAME, HELPER_BUS_PATH};
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};
use tracing::info;

const DEFAULT_IDLE_TIMEOUT_SEC: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CliConfig {
    idle_timeout_sec: u64,
    show_help: bool,
    show_version: bool,
}

fn parse_args<I, S>(args: I) -> Result<CliConfig>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut cfg = CliConfig {
        idle_timeout_sec: DEFAULT_IDLE_TIMEOUT_SEC,
        show_help: false,
        show_version: false,
    };

    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        let a = arg.as_ref();
        if a == "--help" || a == "-h" {
            cfg.show_help = true;
        } else if a == "--version" || a == "-V" {
            cfg.show_version = true;
        } else if let Some(val) = a.strip_prefix("--idle-timeout-sec=") {
            cfg.idle_timeout_sec = val
                .parse::<u64>()
                .with_context(|| format!("invalid --idle-timeout-sec value `{val}`"))?;
        } else if a == "--idle-timeout-sec" {
            let Some(next) = iter.next() else {
                bail!("--idle-timeout-sec requires an integer argument");
            };
            let val = next.as_ref();
            cfg.idle_timeout_sec = val
                .parse::<u64>()
                .with_context(|| format!("invalid --idle-timeout-sec value `{val}`"))?;
        } else {
            bail!("unrecognized argument `{a}` (try --help)");
        }
    }

    Ok(cfg)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let cfg = parse_args(std::env::args())?;

    if cfg.show_help {
        println!(
            "boreal-helper {}\n\nUsage: boreal-helper [--idle-timeout-sec=30]\n",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    if cfg.show_version {
        println!("boreal-helper {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let paths = HelperPaths::default();
    sweep_stale_staged_rpms(&paths.rpm_stage_dir, STAGED_RPM_TTL);

    let runner = CommandRunner::detect();
    let idle = IdleTracker::new(Duration::from_secs(cfg.idle_timeout_sec));
    let helper_service = HelperService::new(runner.clone(), paths.clone(), idle.clone());

    let _connection = zbus::connection::Builder::system()
        .context("failed to initialize system D-Bus builder")?
        .name(HELPER_BUS_NAME)
        .with_context(|| format!("failed to request D-Bus name `{HELPER_BUS_NAME}`"))?
        .serve_at(HELPER_BUS_PATH, helper_service)
        .with_context(|| format!("failed to serve `{HELPER_BUS_PATH}`"))?
        .build()
        .await
        .context("failed to connect boreal-helper to system D-Bus")?;

    info!(
        bus_name = HELPER_BUS_NAME,
        bus_path = HELPER_BUS_PATH,
        is_ostree = runner.is_ostree(),
        idle_timeout_sec = cfg.idle_timeout_sec,
        "boreal-helper ready"
    );

    let mut sigterm =
        signal(SignalKind::terminate()).context("failed to install SIGTERM handler")?;

    tokio::select! {
        _ = idle.wait_for_idle_exit() => {
            info!(idle_timeout_sec = cfg.idle_timeout_sec, "idle timeout reached with zero active jobs; exiting");
        }
        _ = sigterm.recv() => {
            info!(active_ops = idle.active_count(), "received SIGTERM; shutting down cleanly");
        }
        res = tokio::signal::ctrl_c() => {
            if let Err(e) = res {
                tracing::warn!(error = %e, "SIGINT listener failed");
            } else {
                info!(active_ops = idle.active_count(), "received SIGINT; shutting down cleanly");
            }
        }
    }

    sweep_stale_staged_rpms(&paths.rpm_stage_dir, STAGED_RPM_TTL);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_idle_timeout_forms() {
        assert_eq!(
            parse_args(["boreal-helper"]).unwrap().idle_timeout_sec,
            DEFAULT_IDLE_TIMEOUT_SEC
        );
        assert_eq!(
            parse_args(["boreal-helper", "--idle-timeout-sec=30"])
                .unwrap()
                .idle_timeout_sec,
            30
        );
        assert_eq!(
            parse_args(["boreal-helper", "--idle-timeout-sec", "45"])
                .unwrap()
                .idle_timeout_sec,
            45
        );
        assert!(parse_args(["boreal-helper", "--idle-timeout-sec=notanumber"]).is_err());
        assert!(parse_args(["boreal-helper", "--unknown-flag"]).is_err());
    }
}
