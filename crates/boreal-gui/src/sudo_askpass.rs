// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Native GTK4 / Libadwaita `SUDO_ASKPASS` IPC bridge and privileged command runner.
//!
//! Ensures `sudo` works seamlessly across all desktop environments (including COSMIC Wayland,
//! Sway, Hyprland, GNOME, and KDE — even when no graphical Polkit authentication agent is
//! running in the user session):
//! - When `sudo` already has a valid cached timestamp or `NOPASSWD` rule, `sudo -A` executes
//!   immediately with zero prompt.
//! - When `sudo` requires a password (including retries after a mistyped password), `sudo -A`
//!   invokes `boreal-gui` with `BOREAL_INTERNAL_ASKPASS_SOCK` and a 128-bit random per-command
//!   `BOREAL_INTERNAL_ASKPASS_TOKEN`.
//! - The helper connects over an ephemeral `0600` Unix domain socket inside a `0700` runtime
//!   directory to the parent `boreal-gui` window, which presents a Jrixalo-styled Libadwaita
//!   password dialog (`gtk4::PasswordEntry`) on top of the active window/dialog.
//! - Passwords never touch disk or command-line arguments and are zeroed in memory after use.

use crate::state::AppContext;
use crate::views::widgets::{jx_alert, jx_section_overline};
use boreal_core::InstallScope;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader as StdBufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{mpsc, oneshot, watch};

pub const ENV_ASKPASS_SOCK: &str = "BOREAL_INTERNAL_ASKPASS_SOCK";
pub const ENV_ASKPASS_TOKEN: &str = "BOREAL_INTERNAL_ASKPASS_TOKEN";

static ASKPASS_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Serialize, Deserialize)]
struct AskpassWireReq {
    token: String,
    prompt: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct AskpassWireResp {
    approved: bool,
    password: Option<String>,
}

/// Check at the very top of `fn main()` whether `boreal-gui` was invoked by `sudo -A` as its
/// `SUDO_ASKPASS` helper. Returns `Some(exit_code)` when handled so `main()` can exit immediately
/// without initializing GTK or opening databases.
pub fn maybe_run_askpass_helper() -> Option<i32> {
    let sock_path = std::env::var_os(ENV_ASKPASS_SOCK)?;
    let token = std::env::var(ENV_ASKPASS_TOKEN).ok()?;
    let prompt = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Password:".to_string());

    let code = match run_askpass_client(Path::new(&sock_path), &token, &prompt) {
        Ok(Some(mut pw)) => {
            let mut stdout = std::io::stdout().lock();
            let write_ok = stdout
                .write_all(pw.as_bytes())
                .and_then(|()| stdout.write_all(b"\n"))
                .and_then(|()| stdout.flush())
                .is_ok();
            zeroize_string(&mut pw);
            if write_ok { 0 } else { 1 }
        }
        Ok(None) | Err(_) => 1,
    };
    Some(code)
}

fn run_askpass_client(
    sock_path: &Path,
    token: &str,
    prompt: &str,
) -> std::io::Result<Option<String>> {
    let mut stream = StdUnixStream::connect(sock_path)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(180)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let req = AskpassWireReq {
        token: token.to_string(),
        prompt: prompt.to_string(),
    };
    let mut payload = serde_json::to_vec(&req)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    stream.flush()?;

    let mut reader = StdBufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Ok(None);
    }
    let mut resp: AskpassWireResp = serde_json::from_str(line.trim_end())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    zeroize_string(&mut line);

    if resp.approved {
        Ok(resp.password.take())
    } else {
        if let Some(mut pw) = resp.password.take() {
            zeroize_string(&mut pw);
        }
        Ok(None)
    }
}

fn zeroize_string(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    bytes.fill(0);
}

/// Outcome of a streaming privileged or fallback command.
#[derive(Debug)]
pub enum SudoCmdOutcome {
    Ok,
    Canceled,
    Err(String),
}

/// Error from a non-streaming captured privileged command.
#[derive(Debug, Clone)]
pub enum SudoCaptureError {
    Canceled,
    Failed(String),
}

impl std::fmt::Display for SudoCaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Canceled => write!(f, "Authentication canceled by user"),
            Self::Failed(msg) => write!(f, "{msg}"),
        }
    }
}

pub(crate) struct SudoUiRequest {
    command_preview: String,
    sudo_prompt: String,
    attempt: u32,
    reply_tx: oneshot::Sender<Option<String>>,
}

/// Thread-safe (`Clone + Send + Sync`) handle stored on `AppContext` allowing background Tokio
/// tasks to execute privileged commands via `sudo -A` with native in-window GTK password prompts.
#[derive(Clone)]
pub struct SudoPromptHandle {
    ui_tx: mpsc::UnboundedSender<SudoUiRequest>,
}

impl SudoPromptHandle {
    /// Create a connected `(SudoPromptHandle, receiver)` pair; pass the receiver to
    /// [`attach_ui_prompt_loop`] on the GTK main thread.
    pub fn new_channel() -> (Self, mpsc::UnboundedReceiver<SudoUiRequest>) {
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();
        (Self { ui_tx }, ui_rx)
    }

    /// Execute `<program> <args...>` as root via `sudo -A` (or directly if already UID 0),
    /// streaming stdout and stderr lines live into `log_tx` and honoring `cancel_rx`.
    pub async fn run_streaming(
        &self,
        program: &str,
        args: &[&str],
        log_tx: &mpsc::UnboundedSender<String>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> SudoCmdOutcome {
        if *cancel_rx.borrow() {
            return SudoCmdOutcome::Canceled;
        }

        if is_effective_root() {
            return run_plain_streaming(program, args, log_tx, cancel_rx).await;
        }

        let preview = format_command_preview("sudo", program, args);
        let _ = log_tx.send(format!("-> {preview}"));

        let session = match AskpassListenerSession::bind(self.ui_tx.clone(), preview).await {
            Ok(s) => s,
            Err(err) => return SudoCmdOutcome::Err(err),
        };

        let mut sudo_args: Vec<&str> = Vec::with_capacity(args.len() + 3);
        sudo_args.push("-A");
        sudo_args.push("--");
        sudo_args.push(program);
        sudo_args.extend_from_slice(args);

        let mut cmd = tokio::process::Command::new("sudo");
        cmd.args(&sudo_args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("SUDO_ASKPASS", &session.askpass_exe)
            .env(ENV_ASKPASS_SOCK, &session.sock_path)
            .env(ENV_ASKPASS_TOKEN, &session.token)
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return SudoCmdOutcome::Err(format!("failed to launch `sudo`: {e}")),
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let tx_out = log_tx.clone();
        let out_task = tokio::spawn(async move {
            if let Some(out) = stdout {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        let _ = tx_out.send(line);
                    }
                }
            }
        });

        let tx_err = log_tx.clone();
        let err_task = tokio::spawn(async move {
            let mut collected = Vec::new();
            if let Some(err) = stderr {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        collected.push(line.clone());
                        let _ = tx_err.send(line);
                    }
                }
            }
            collected
        });

        let wait_res = tokio::select! {
            status = child.wait() => Some(status),
            _ = wait_for_cancel(cancel_rx) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                out_task.abort();
                err_task.abort();
                session.shutdown();
                return SudoCmdOutcome::Canceled;
            }
        };

        session.shutdown();
        let status = match wait_res {
            Some(Ok(s)) => s,
            Some(Err(e)) => return SudoCmdOutcome::Err(format!("failed waiting on `sudo`: {e}")),
            None => return SudoCmdOutcome::Canceled,
        };

        let _ = out_task.await;
        let err_lines = err_task.await.unwrap_or_default();

        if status.success() {
            SudoCmdOutcome::Ok
        } else if session.was_canceled() {
            SudoCmdOutcome::Canceled
        } else {
            let last_err = err_lines
                .iter()
                .rev()
                .find(|l| !l.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| format!("`sudo {program}` exited with {:?}", status.code()));
            SudoCmdOutcome::Err(last_err)
        }
    }

    /// Execute `<program> <args...>` as root via `sudo -A` (or directly if already UID 0)
    /// and return combined output.
    pub async fn run_capture(
        &self,
        program: &str,
        args: &[&str],
    ) -> Result<String, SudoCaptureError> {
        if is_effective_root() {
            let out = tokio::process::Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .await
                .map_err(|e| SudoCaptureError::Failed(format!("failed to run `{program}`: {e}")))?;
            if out.status.success() {
                return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
            }
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(SudoCaptureError::Failed(if err.is_empty() {
                format!("`{program}` exited with {:?}", out.status.code())
            } else {
                err
            }));
        }

        let preview = format_command_preview("sudo", program, args);
        let session = AskpassListenerSession::bind(self.ui_tx.clone(), preview)
            .await
            .map_err(SudoCaptureError::Failed)?;

        let mut sudo_args: Vec<&str> = Vec::with_capacity(args.len() + 3);
        sudo_args.push("-A");
        sudo_args.push("--");
        sudo_args.push(program);
        sudo_args.extend_from_slice(args);

        let out_res = tokio::process::Command::new("sudo")
            .args(&sudo_args)
            .stdin(Stdio::null())
            .env("SUDO_ASKPASS", &session.askpass_exe)
            .env(ENV_ASKPASS_SOCK, &session.sock_path)
            .env(ENV_ASKPASS_TOKEN, &session.token)
            .output()
            .await;

        let canceled = session.was_canceled();
        session.shutdown();

        let out = out_res
            .map_err(|e| SudoCaptureError::Failed(format!("failed to launch `sudo`: {e}")))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else if canceled || session.was_canceled() {
            Err(SudoCaptureError::Canceled)
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            Err(SudoCaptureError::Failed(if detail.is_empty() {
                format!("`sudo {program}` exited with {:?}", out.status.code())
            } else {
                detail
            }))
        }
    }

    /// Run a `flatpak` streaming command directly first, automatically escalating to
    /// `sudo -A flatpak ...` if a system-scope operation hits a Polkit authorization/agent failure.
    pub async fn run_flatpak_streaming(
        &self,
        scope: InstallScope,
        args: &[&str],
        log_tx: &mpsc::UnboundedSender<String>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> SudoCmdOutcome {
        match run_plain_streaming("flatpak", args, log_tx, cancel_rx).await {
            SudoCmdOutcome::Ok => SudoCmdOutcome::Ok,
            SudoCmdOutcome::Canceled => SudoCmdOutcome::Canceled,
            SudoCmdOutcome::Err(err)
                if scope == InstallScope::System && is_polkit_auth_error(&err) =>
            {
                let _ = log_tx.send(
                    "Polkit desktop agent unavailable — escalating system Flatpak action via sudo…"
                        .to_string(),
                );
                self.run_streaming("flatpak", args, log_tx, cancel_rx).await
            }
            SudoCmdOutcome::Err(err) => SudoCmdOutcome::Err(err),
        }
    }

    /// Run a `flatpak` captured command directly first, automatically escalating to
    /// `sudo -A flatpak ...` if a system-scope operation hits a Polkit authorization/agent failure.
    pub async fn run_flatpak_capture(
        &self,
        scope: InstallScope,
        args: &[&str],
    ) -> Result<String, SudoCaptureError> {
        let out = tokio::process::Command::new("flatpak")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| SudoCaptureError::Failed(format!("failed to run `flatpak`: {e}")))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if scope == InstallScope::System && is_polkit_auth_error(&err) {
            return self.run_capture("flatpak", args).await;
        }
        Err(SudoCaptureError::Failed(if err.is_empty() {
            format!("`flatpak` exited with {:?}", out.status.code())
        } else {
            err
        }))
    }
}

/// Detect Polkit / D-Bus interactive authorization failures where no Polkit desktop agent is
/// registered (common on COSMIC, Sway, Hyprland, or headless Wayland sessions).
pub fn is_polkit_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("no authentication agent")
        || lower.contains("interactive authentication required")
        || lower.contains("not authorized")
        || lower.contains("authorization error")
        || lower.contains("org.freedesktop.policykit")
        || lower.contains("accessdenied")
        || lower.contains("permission denied")
}

/// Spawn a non-privileged streaming command (shared by direct Flatpak/Homebrew and root bypass).
pub async fn run_plain_streaming(
    program: &str,
    args: &[&str],
    log_tx: &mpsc::UnboundedSender<String>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> SudoCmdOutcome {
    if *cancel_rx.borrow() {
        return SudoCmdOutcome::Canceled;
    }

    let preview = format_plain_preview(program, args);
    let _ = log_tx.send(format!("-> {preview}"));

    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if program.ends_with("brew") {
        cmd.env("HOMEBREW_NO_AUTO_UPDATE", "1");
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return SudoCmdOutcome::Err(format!("failed to spawn `{program}`: {e}")),
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let tx_out = log_tx.clone();
    let out_task = tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    let _ = tx_out.send(line);
                }
            }
        }
    });

    let tx_err = log_tx.clone();
    let err_task = tokio::spawn(async move {
        let mut collected = Vec::new();
        if let Some(err) = stderr {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    collected.push(line.clone());
                    let _ = tx_err.send(line);
                }
            }
        }
        collected
    });

    let wait_res = tokio::select! {
        status = child.wait() => Some(status),
        _ = wait_for_cancel(cancel_rx) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            out_task.abort();
            err_task.abort();
            return SudoCmdOutcome::Canceled;
        }
    };

    let status = match wait_res {
        Some(Ok(s)) => s,
        Some(Err(e)) => return SudoCmdOutcome::Err(format!("failed waiting on `{program}`: {e}")),
        None => return SudoCmdOutcome::Canceled,
    };

    let _ = out_task.await;
    let err_lines = err_task.await.unwrap_or_default();

    if status.success() {
        SudoCmdOutcome::Ok
    } else if let Some(full) = non_empty_joined(&err_lines) {
        SudoCmdOutcome::Err(full)
    } else {
        SudoCmdOutcome::Err(format!("`{program}` exited with {:?}", status.code()))
    }
}

fn non_empty_joined(lines: &[String]) -> Option<String> {
    let last = lines.iter().rev().find(|l| !l.trim().is_empty())?;
    if lines.len() >= 2 {
        let joined: Vec<&str> = lines
            .iter()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(String::as_str)
            .collect();
        Some(joined.join(" | "))
    } else {
        Some(last.clone())
    }
}

struct AskpassListenerSession {
    askpass_exe: PathBuf,
    sock_path: PathBuf,
    token: String,
    canceled: Arc<AtomicBool>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl AskpassListenerSession {
    async fn bind(
        ui_tx: mpsc::UnboundedSender<SudoUiRequest>,
        command_preview: String,
    ) -> Result<Self, String> {
        let askpass_exe = resolve_self_exe()?;
        let dir = ensure_private_askpass_dir()?;
        let seq = ASKPASS_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let sock_path = dir.join(format!("askpass-{pid}-{seq}.sock"));
        let _ = std::fs::remove_file(&sock_path);

        let listener = UnixListener::bind(&sock_path)
            .map_err(|e| format!("failed to bind askpass socket {}: {e}", sock_path.display()))?;
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("failed to secure askpass socket permissions: {e}"))?;

        let token = generate_random_token_hex()?;
        let token_bg = token.clone();
        let canceled = Arc::new(AtomicBool::new(false));
        let canceled_bg = Arc::clone(&canceled);
        let expected_uid = current_euid();

        let accept_task = tokio::spawn(async move {
            let mut attempt: u32 = 0;
            while let Ok((mut stream, _addr)) = listener.accept().await {
                if let Ok(cred) = stream.peer_cred()
                    && let Some(uid) = expected_uid
                    && cred.uid() != uid
                {
                    continue;
                }

                let (rd, mut wr) = stream.split();
                let mut reader = BufReader::new(rd);
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    continue;
                }
                let Ok(req) = serde_json::from_str::<AskpassWireReq>(line.trim_end()) else {
                    continue;
                };
                if req.token != token_bg {
                    let _ = wr
                        .write_all(b"{\"approved\":false,\"password\":null}\n")
                        .await;
                    continue;
                }

                attempt = attempt.saturating_add(1);
                let (reply_tx, reply_rx) = oneshot::channel();
                if ui_tx
                    .send(SudoUiRequest {
                        command_preview: command_preview.clone(),
                        sudo_prompt: req.prompt,
                        attempt,
                        reply_tx,
                    })
                    .is_err()
                {
                    let _ = wr
                        .write_all(b"{\"approved\":false,\"password\":null}\n")
                        .await;
                    break;
                }

                match reply_rx.await {
                    Ok(Some(mut pw)) => {
                        let resp = AskpassWireResp {
                            approved: true,
                            password: Some(pw.clone()),
                        };
                        zeroize_string(&mut pw);
                        if let Ok(mut bytes) = serde_json::to_vec(&resp) {
                            bytes.push(b'\n');
                            let _ = wr.write_all(&bytes).await;
                            let _ = wr.flush().await;
                            bytes.fill(0);
                        }
                    }
                    Ok(None) | Err(_) => {
                        canceled_bg.set_true();
                        let _ = wr
                            .write_all(b"{\"approved\":false,\"password\":null}\n")
                            .await;
                        let _ = wr.flush().await;
                    }
                }
            }
        });

        Ok(Self {
            askpass_exe,
            sock_path,
            token,
            canceled,
            accept_task,
        })
    }

    fn was_canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst)
    }

    fn shutdown(&self) {
        self.accept_task.abort();
        let _ = std::fs::remove_file(&self.sock_path);
    }
}

impl Drop for AskpassListenerSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

trait AtomicBoolExt {
    fn set_true(&self);
}

impl AtomicBoolExt for AtomicBool {
    fn set_true(&self) {
        self.store(true, Ordering::SeqCst);
    }
}

fn resolve_self_exe() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("unable to locate boreal-gui executable for SUDO_ASKPASS: {e}"))?;
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(format!(
            "boreal-gui executable path {} is missing (was the binary rebuilt while running? Relaunch boreal-gui.)",
            exe.display()
        ))
    }
}

fn ensure_private_askpass_dir() -> Result<PathBuf, String> {
    let uid = current_euid().unwrap_or(1000);
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("boreal-askpass-{uid}"));
    if !dir.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("failed to create askpass directory {}: {e}", dir.display()))?;
    }
    let meta = std::fs::symlink_metadata(&dir)
        .map_err(|e| format!("failed to stat askpass directory {}: {e}", dir.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "askpass runtime path {} is not a real directory",
            dir.display()
        ));
    }
    if let Some(expected_uid) = current_euid()
        && meta.uid() != expected_uid
    {
        return Err(format!(
            "askpass directory {} is not owned by current user",
            dir.display()
        ));
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("failed to chmod 0700 {}: {e}", dir.display()))?;
    Ok(dir)
}

pub fn generate_random_token_hex() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    let mut f = std::fs::File::open("/dev/urandom")
        .map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
    f.read_exact(&mut bytes)
        .map_err(|e| format!("failed reading /dev/urandom: {e}"))?;
    let mut hex = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn current_euid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            // Format: Real Effective Saved FS
            let mut parts = rest.split_whitespace();
            let _real = parts.next()?;
            let eff = parts.next()?;
            return eff.parse::<u32>().ok();
        }
    }
    None
}

fn is_effective_root() -> bool {
    current_euid() == Some(0)
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    loop {
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if *cancel_rx.borrow() {
            return;
        }
    }
}

fn shell_quote_preview(arg: &str) -> String {
    if !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | ':' | '@' | '+' | ',' | '=')
        })
    {
        return arg.to_string();
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

fn format_command_preview(prefix: &str, program: &str, args: &[&str]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 2);
    parts.push(shell_quote_preview(prefix));
    parts.push(shell_quote_preview(program));
    for a in args {
        parts.push(shell_quote_preview(a));
    }
    parts.join(" ")
}

fn format_plain_preview(program: &str, args: &[&str]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(shell_quote_preview(program));
    for a in args {
        parts.push(shell_quote_preview(a));
    }
    parts.join(" ")
}

/// Attach the GTK main-thread listener that presents the native Jrixalo-styled Libadwaita
/// `sudo` password prompt whenever a background `SudoPromptHandle` requests authentication.
pub fn attach_ui_prompt_loop(
    ctx_weak: Weak<AppContext>,
    mut ui_rx: mpsc::UnboundedReceiver<SudoUiRequest>,
) {
    glib::MainContext::default().spawn_local(async move {
        while let Some(req) = ui_rx.recv().await {
            let Some(ctx) = ctx_weak.upgrade() else {
                let _ = req.reply_tx.send(None);
                break;
            };
            present_sudo_password_dialog(&ctx, req);
        }
    });
}

fn present_sudo_password_dialog(ctx: &Rc<AppContext>, req: SudoUiRequest) {
    let reply_slot: Rc<RefCell<Option<oneshot::Sender<Option<String>>>>> =
        Rc::new(RefCell::new(Some(req.reply_tx)));

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(16)
        .margin_start(20)
        .margin_end(20)
        .build();

    body.append(&jx_section_overline("PRIVILEGED ACTION · SUDO"));
    body.append(&crate::views::widgets::contextual_notice_alert(
        boreal_core::notices::ContextualNoticeKind::PrivilegedOperation,
    ));

    let title_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    title_row.append(
        &gtk4::Image::builder()
            .icon_name("boreal-key-symbolic")
            .pixel_size(22)
            .css_classes(["jx-accent-fg"])
            .build(),
    );
    title_row.append(
        &gtk4::Label::builder()
            .label("Administrator Password Required")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["title-3"])
            .build(),
    );
    body.append(&title_row);

    body.append(
        &gtk4::Label::builder()
            .label("Enter your sudo password to authorize this package action:")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .css_classes(["dim-label"])
            .build(),
    );

    let cmd_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .css_classes(["jx-panel"])
        .build();
    cmd_box.append(
        &gtk4::Label::builder()
            .label(&req.command_preview)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .selectable(true)
            .css_classes(["boreal-code", "jx-mono", "caption"])
            .build(),
    );
    body.append(&cmd_box);

    if req.attempt > 1 {
        body.append(&jx_alert(
            "danger",
            "boreal-warning-symbolic",
            "Incorrect Password",
            Some(&format!(
                "Authentication failed — please verify your sudo password and try again (attempt {}).",
                req.attempt
            )),
        ));
    }

    let prompt_caption = req.sudo_prompt.trim();
    if !prompt_caption.is_empty() {
        body.append(
            &gtk4::Label::builder()
                .label(prompt_caption)
                .xalign(0.0)
                .css_classes(["caption", "dim-label", "jx-mono"])
                .build(),
        );
    }

    let pw_entry = gtk4::PasswordEntry::builder()
        .show_peek_icon(true)
        .placeholder_text("Enter sudo password…")
        .hexpand(true)
        .build();
    pw_entry.update_property(&[gtk4::accessible::Property::Label("Sudo password")]);
    body.append(&pw_entry);

    let footer = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk4::Align::End)
        .margin_top(8)
        .margin_bottom(12)
        .margin_start(20)
        .margin_end(20)
        .build();

    let cancel_btn = gtk4::Button::builder()
        .label("Cancel")
        .css_classes(["jx-btn-secondary"])
        .build();
    let auth_btn = gtk4::Button::builder()
        .label("Authenticate")
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    footer.append(&cancel_btn);
    footer.append(&auth_btn);

    let header = adw::HeaderBar::new();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&body));
    toolbar.add_bottom_bar(&footer);

    let dialog = adw::Dialog::builder()
        .title("Authentication Required")
        .content_width(480)
        .follows_content_size(true)
        .child(&toolbar)
        .build();
    dialog.add_css_class("jx");

    {
        let auth_c = auth_btn.clone();
        pw_entry.connect_changed(move |entry| {
            auth_c.set_sensitive(!entry.text().is_empty());
        });
    }

    let submitted = Rc::new(Cell::new(false));
    let submit_auth: Rc<dyn Fn()> = {
        let entry_c = pw_entry.clone();
        let slot_c = Rc::clone(&reply_slot);
        let dlg_c = dialog.clone();
        let sub_flag = Rc::clone(&submitted);
        Rc::new(move || {
            let pw = entry_c.text().to_string();
            if pw.is_empty() || sub_flag.replace(true) {
                return;
            }
            entry_c.set_text("");
            if let Some(tx) = slot_c.borrow_mut().take() {
                let _ = tx.send(Some(pw));
            }
            dlg_c.close();
        })
    };

    {
        let go = Rc::clone(&submit_auth);
        auth_btn.connect_clicked(move |_| go());
    }
    {
        let go = Rc::clone(&submit_auth);
        pw_entry.connect_activate(move |_| go());
    }
    {
        let slot_c = Rc::clone(&reply_slot);
        let entry_c = pw_entry.clone();
        let dlg_c = dialog.clone();
        cancel_btn.connect_clicked(move |_| {
            entry_c.set_text("");
            if let Some(tx) = slot_c.borrow_mut().take() {
                let _ = tx.send(None);
            }
            dlg_c.close();
        });
    }
    {
        let slot_c = Rc::clone(&reply_slot);
        let entry_c = pw_entry.clone();
        dialog.connect_closed(move |_| {
            entry_c.set_text("");
            if let Some(tx) = slot_c.borrow_mut().take() {
                let _ = tx.send(None);
            }
        });
    }

    {
        let entry_focus = pw_entry.clone();
        dialog.connect_map(move |_| {
            let ef = entry_focus.clone();
            glib::idle_add_local_once(move || {
                ef.grab_focus();
            });
        });
    }

    // Present cleanly over any currently open modal dialog or the main application window.
    let parent_widget: Option<gtk4::Widget> = ctx.window().and_then(|w| {
        w.visible_dialog()
            .map(|d| d.upcast::<gtk4::Widget>())
            .or_else(|| Some(w.upcast::<gtk4::Widget>()))
    });
    dialog.present(parent_widget.as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_distinct_32_char_hex_tokens() {
        let t1 = generate_random_token_hex().expect("token 1");
        let t2 = generate_random_token_hex().expect("token 2");
        assert_eq!(t1.len(), 32);
        assert_eq!(t2.len(), 32);
        assert_ne!(t1, t2);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn classifies_polkit_auth_failures_accurately() {
        assert!(is_polkit_auth_error(
            "Error executing command as another user: No authentication agent found."
        ));
        assert!(is_polkit_auth_error(
            "GDBus.Error:org.freedesktop.DBus.Error.AccessDenied: Interactive authentication required"
        ));
        assert!(is_polkit_auth_error(
            "error: Flatpak system operation Not authorized"
        ));
        assert!(!is_polkit_auth_error("error: Nothing to do."));
    }

    #[test]
    fn askpass_unix_socket_roundtrip_approves_cancels_and_rejects_bad_token() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");

        rt.block_on(async {
            let (ui_tx, mut ui_rx) = mpsc::unbounded_channel::<SudoUiRequest>();
            let session =
                AskpassListenerSession::bind(ui_tx, "sudo dnf5 install -y gh".to_string())
                    .await
                    .expect("bind session");
            let sock = session.sock_path.clone();
            let valid_tok = session.token.clone();

            // 1. Wrong token -> rejected immediately without prompting UI
            let bad = tokio::task::spawn_blocking({
                let sock = sock.clone();
                move || run_askpass_client(&sock, "wrong-token", "[sudo] password:")
            })
            .await
            .expect("join")
            .expect("io");
            assert_eq!(bad, None);

            // 2. Valid token -> approved password returned intact
            let responder = tokio::spawn(async move {
                if let Some(req) = ui_rx.recv().await {
                    assert_eq!(req.attempt, 1);
                    let _ = req.reply_tx.send(Some("correct-horse-battery".to_string()));
                }
                if let Some(req2) = ui_rx.recv().await {
                    assert_eq!(req2.attempt, 2);
                    let _ = req2.reply_tx.send(None);
                }
            });

            let ok = tokio::task::spawn_blocking({
                let sock = sock.clone();
                let tok = valid_tok.clone();
                move || run_askpass_client(&sock, &tok, "[sudo] password:")
            })
            .await
            .expect("join")
            .expect("io");
            assert_eq!(ok.as_deref(), Some("correct-horse-battery"));

            // 3. User cancel -> returns None and marks session canceled
            let canceled = tokio::task::spawn_blocking({
                let sock = sock.clone();
                let tok = valid_tok;
                move || run_askpass_client(&sock, &tok, "[sudo] password:")
            })
            .await
            .expect("join")
            .expect("io");
            assert_eq!(canceled, None);
            let _ = responder.await;
            assert!(session.was_canceled());
        });
    }
}
