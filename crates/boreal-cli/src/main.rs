//! Zero-GTK `/usr/bin/boreal` CLI + interactive Ratatui TUI binary entrypoint.

mod blueprint_apply;
mod cli;
mod commands;
mod format;
mod sync;
mod tui;

#[cfg(test)]
mod tests;

use clap::Parser;
use cli::{BorealExitCode, Cli};
use std::process::ExitCode;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    let parsed = match Cli::try_parse() {
        Ok(c) => c,
        Err(err) => {
            let is_help_or_version = matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            );
            let _ = err.print();
            return if is_help_or_version {
                BorealExitCode::Success.into()
            } else {
                BorealExitCode::Usage.into()
            };
        }
    };

    init_tracing(parsed.quiet);

    match commands::dispatch(&parsed).await {
        Ok(code) => code.into(),
        Err(err) => {
            if parsed.json {
                let payload = serde_json::json!({ "error": format!("{err:#}") });
                if let Ok(s) = serde_json::to_string_pretty(&payload) {
                    eprintln!("{s}");
                }
            } else if parsed.yaml {
                let payload = serde_json::json!({ "error": format!("{err:#}") });
                if let Ok(s) = serde_saphyr::to_string(&payload) {
                    eprintln!("{s}");
                }
            } else {
                eprintln!("error: {err:#}");
            }
            BorealExitCode::Error.into()
        }
    }
}

fn init_tracing(quiet: bool) {
    let default_level = if quiet { "error" } else { "warn" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .try_init();
}
