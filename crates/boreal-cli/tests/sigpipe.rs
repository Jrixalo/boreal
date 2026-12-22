// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration test: closing the stdout pipe early must not panic the CLI.

use std::io::Read;
use std::os::fd::FromRawFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};

#[test]
fn cli_exits_cleanly_when_stdout_pipe_closes() {
    let mut fds = [0i32; 2];
    // SAFETY: libc::pipe fills both descriptors; the read end is closed immediately so the
    // child's first stdout write hits a pipe with no readers.
    unsafe {
        assert_eq!(libc::pipe(fds.as_mut_ptr()), 0);
        libc::close(fds[0]);
    }
    let stdout = unsafe { std::fs::File::from_raw_fd(fds[1]) };
    let root = std::env::temp_dir().join(format!("boreal-sigpipe-{}", std::process::id()));
    let mut child = Command::new(env!("CARGO_BIN_EXE_boreal"))
        .args(["--root", root.to_str().unwrap(), "storage", "--no-color"])
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn boreal");
    let status = child.wait().expect("wait for boreal");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();

    assert!(!stderr.contains("panicked"), "unexpected panic: {stderr}");
    assert_ne!(
        status.code(),
        Some(101),
        "panic exit status 101 (stderr: {stderr})"
    );
    assert!(
        status.code() == Some(0) || status.signal() == Some(libc::SIGPIPE),
        "expected clean exit or SIGPIPE termination, got {status:?} (stderr: {stderr})"
    );
}
