//! Bounded, shell-free subprocess execution for VCS read primitives.
//!
//! Used by `SourceAdapter::changed_paths_since` / `diff_since`, which are
//! called from long-running pollers: a hung `git`/`svn` must never block the
//! caller, so every invocation has a hard wall-clock deadline, stdin closed,
//! and stdout/stderr drained on reader threads (a diff larger than the pipe
//! buffer would otherwise deadlock the child against the polling loop).

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::adapter::{Result, SubmitError};
use crate::remote_fetch::RemoteFetchLimits;

/// Run `program args` in `cwd` without a shell and return its stdout bytes.
///
/// * `remove_env` — environment variables removed from the child (e.g. the
///   git repo-selecting variables).
/// * `timeout` — hard deadline; on expiry the child is killed and an error
///   naming the command and the duration is returned.
///
/// Errors always say which command failed, why (spawn error, timeout, exit
/// status + trimmed stderr), and where it ran.
pub(crate) fn run_bounded(
    program: &str,
    args: &[&str],
    cwd: &Path,
    remove_env: &[&str],
    timeout: Duration,
) -> Result<Vec<u8>> {
    let display = format!("{} {}", program, args.join(" "));

    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in remove_env {
        cmd.env_remove(var);
    }

    let mut child = cmd.spawn().map_err(|e| {
        let hint = if e.kind() == std::io::ErrorKind::NotFound {
            format!(" — is `{}` installed and on PATH?", program)
        } else {
            String::new()
        };
        SubmitError::VcsError(format!(
            "could not start `{}` in {}: {}{}",
            display,
            cwd.display(),
            e,
            hint
        ))
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_pipe {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_pipe {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SubmitError::VcsError(format!(
                    "could not wait for `{}` in {}: {}",
                    display,
                    cwd.display(),
                    e
                )));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SubmitError::VcsError(format!(
                "`{}` timed out after {}s in {} and was killed; the repository may be very large \
                 or the VCS server unreachable — retry, or raise the timeout the caller passes",
                display,
                timeout.as_secs_f64(),
                cwd.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(5));
    };

    let stdout = stdout_reader
        .join()
        .map_err(|_| SubmitError::VcsError(format!("`{}`: stdout reader panicked", display)))?;
    let stderr = stderr_reader.join().unwrap_or_default();

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        return Err(SubmitError::VcsError(format!(
            "`{}` failed in {} ({}): {}",
            display,
            cwd.display(),
            status,
            stderr.trim()
        )));
    }
    Ok(stdout)
}

/// Output of [`run_watched`]. A non-zero exit is reported in `success`, not as
/// an error, so callers can map tool-specific "not found" messages.
pub(crate) struct WatchedOutput {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

const WATCHED_STDERR_CAP: usize = 64 * 1024;

/// Run `program args` without a shell, with stdin closed, killing it when it
/// goes quiet or runs too long.
///
/// * Idle: any byte on stdout/stderr (e.g. `git --progress` output) counts as
///   progress; no output for `limits.idle_timeout` kills the child.
/// * Total: `limits.total_timeout` is a hard deadline.
/// * Size: more than `limits.max_bytes` on stdout kills the child.
///
/// `env` is added to and `remove_env` removed from the child's environment.
/// Errors name the command (with `-c key=value` pairs elided), where it ran,
/// and which limit was hit.
pub(crate) fn run_watched(
    program: &str,
    args: &[&str],
    cwd: &Path,
    env: &[(&str, &str)],
    remove_env: &[&str],
    limits: &RemoteFetchLimits,
) -> Result<WatchedOutput> {
    let mut shown: Vec<&str> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if *a == "-c" {
            it.next();
        } else {
            shown.push(a);
        }
    }
    let display = format!("{} {}", program, shown.join(" "));

    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in remove_env {
        cmd.env_remove(var);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| {
        let hint = if e.kind() == std::io::ErrorKind::NotFound {
            format!(" — is `{}` installed and on PATH?", program)
        } else {
            String::new()
        };
        SubmitError::VcsError(format!("could not start `{}`: {}{}", display, e, hint))
    })?;

    let last_activity = Arc::new(Mutex::new(Instant::now()));
    let overflow = Arc::new(AtomicBool::new(false));

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = {
        let (last, over, cap) = (last_activity.clone(), overflow.clone(), limits.max_bytes);
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stdout_pipe {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = s.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut t) = last.lock() {
                        *t = Instant::now();
                    }
                    if buf.len() + n > cap {
                        over.store(true, Ordering::SeqCst);
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            buf
        })
    };
    let stderr_reader = {
        let last = last_activity.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stderr_pipe {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = s.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut t) = last.lock() {
                        *t = Instant::now();
                    }
                    let room = WATCHED_STDERR_CAP.saturating_sub(buf.len());
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
            buf
        })
    };

    let started = Instant::now();
    let kill = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                kill(&mut child);
                return Err(SubmitError::VcsError(format!(
                    "could not wait for `{}`: {}",
                    display, e
                )));
            }
        }
        if overflow.load(Ordering::SeqCst) {
            kill(&mut child);
            return Err(SubmitError::VcsError(format!(
                "`{}` produced more than {} bytes of output and was killed; the file is larger than TA reads for a linked project's manifest",
                display, limits.max_bytes
            )));
        }
        let quiet = last_activity
            .lock()
            .map(|t| t.elapsed())
            .unwrap_or_default();
        if quiet >= limits.idle_timeout {
            kill(&mut child);
            return Err(SubmitError::VcsError(format!(
                "`{}` made no progress for {}s (idle timeout) and was killed; the server may be                  unreachable or waiting for credentials (prompts are disabled) — check access                  from a terminal, then retry",
                display,
                limits.idle_timeout.as_secs_f64()
            )));
        }
        if started.elapsed() >= limits.total_timeout {
            kill(&mut child);
            return Err(SubmitError::VcsError(format!(
                "`{}` did not finish within {}s and was killed; the repository may be very                  large or the server slow — retry later",
                display,
                limits.total_timeout.as_secs_f64()
            )));
        }
        std::thread::sleep(Duration::from_millis(5));
    };

    let stdout = stdout_reader
        .join()
        .map_err(|_| SubmitError::VcsError(format!("`{}`: stdout reader panicked", display)))?;
    let stderr = stderr_reader.join().unwrap_or_default();
    if overflow.load(Ordering::SeqCst) {
        return Err(SubmitError::VcsError(format!(
            "`{}` produced more than {} bytes of output; the file is larger than TA reads for a \
             linked project's manifest",
            display, limits.max_bytes
        )));
    }
    Ok(WatchedOutput {
        success: status.success(),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// Reject a caller-supplied revision that could be parsed as a command-line
/// option (`--output=...`) or is empty. `what` names the VCS for the message.
pub(crate) fn check_rev_arg(since_rev: &str, what: &str) -> Result<()> {
    let rev = since_rev.trim();
    if rev.is_empty() || rev.starts_with('-') || rev.chars().any(|c| c.is_control()) {
        return Err(SubmitError::InvalidState(format!(
            "invalid {} revision {:?}: expected the value returned earlier by the adapter's \
             head_rev_id()",
            what, since_rev
        )));
    }
    Ok(())
}

/// Reject a project-relative path that is absolute or escapes the project
/// root, so `diff_since` can only look inside the project.
pub(crate) fn check_rel_path(rel_path: &str) -> Result<()> {
    let p = Path::new(rel_path);
    let escapes = p
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    if rel_path.is_empty() || p.is_absolute() || escapes || rel_path.contains('\0') {
        return Err(SubmitError::InvalidState(format!(
            "invalid path {:?}: expected a non-empty path relative to the project root \
             without `..` components",
            rel_path
        )));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn returns_stdout_on_success() {
        let dir = tempfile::tempdir().unwrap();
        let out = run_bounded(
            "sh",
            &["-c", "printf hello"],
            dir.path(),
            &[],
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(out, b"hello");
    }

    #[test]
    fn drains_output_larger_than_pipe_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let out = run_bounded(
            "sh",
            &["-c", "head -c 300000 /dev/zero"],
            dir.path(),
            &[],
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(out.len(), 300_000);
    }

    #[test]
    fn nonzero_exit_reports_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let err = run_bounded(
            "sh",
            &["-c", "echo boom >&2; exit 3"],
            dir.path(),
            &[],
            Duration::from_secs(10),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("boom"), "{err}");
        assert!(err.contains("sh -c"), "{err}");
    }

    #[test]
    fn timeout_kills_child_and_names_duration() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let err = run_bounded(
            "sh",
            &["-c", "sleep 30"],
            dir.path(),
            &[],
            Duration::from_millis(200),
        )
        .unwrap_err()
        .to_string();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(err.contains("timed out"), "{err}");
    }

    #[test]
    fn missing_program_says_how_to_fix() {
        let dir = tempfile::tempdir().unwrap();
        let err = run_bounded(
            "ta-definitely-not-a-real-binary",
            &[],
            dir.path(),
            &[],
            Duration::from_secs(5),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("installed and on PATH"), "{err}");
    }

    #[test]
    fn removes_requested_env_vars() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("TA_BOUNDED_CMD_TEST_VAR", "x");
        let out = run_bounded(
            "sh",
            &["-c", "printf '%s' \"${TA_BOUNDED_CMD_TEST_VAR-unset}\""],
            dir.path(),
            &["TA_BOUNDED_CMD_TEST_VAR"],
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(out, b"unset");
    }

    #[test]
    fn rev_arg_rejects_option_like_and_empty() {
        assert!(check_rev_arg("abc1234", "git").is_ok());
        assert!(check_rev_arg("", "git").is_err());
        assert!(check_rev_arg("--output=/tmp/x", "git").is_err());
    }

    #[test]
    fn rel_path_rejects_escapes() {
        assert!(check_rel_path("docs/a.md").is_ok());
        assert!(check_rel_path("../x").is_err());
        assert!(check_rel_path("/etc/passwd").is_err());
        assert!(check_rel_path("").is_err());
    }

    fn limits(idle_ms: u64, total_ms: u64, max: usize) -> RemoteFetchLimits {
        RemoteFetchLimits {
            idle_timeout: Duration::from_millis(idle_ms),
            total_timeout: Duration::from_millis(total_ms),
            max_bytes: max,
        }
    }

    #[test]
    fn watched_reports_exit_status_and_streams() {
        let dir = tempfile::tempdir().unwrap();
        let out = run_watched(
            "sh",
            &["-c", "printf out; printf err >&2; exit 4"],
            dir.path(),
            &[("TA_WATCHED_TEST", "1")],
            &[],
            &limits(5_000, 10_000, 1024),
        )
        .unwrap();
        assert!(!out.success);
        assert_eq!(out.stdout, b"out");
        assert_eq!(out.stderr, "err");
    }

    #[test]
    fn watched_idle_timeout_kills_a_silent_child_but_not_a_chatty_one() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let err = run_watched(
            "sh",
            &["-c", "sleep 30"],
            dir.path(),
            &[],
            &[],
            &limits(300, 20_000, 1024),
        )
        .map(|_| ())
        .unwrap_err()
        .to_string();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(err.contains("idle timeout"), "{err}");

        // Emits progress every 100ms for ~1s: longer than the idle limit, so
        // only the progress signal keeps it alive.
        let out = run_watched(
            "sh",
            &[
                "-c",
                "for i in 1 2 3 4 5 6 7 8 9 10; do echo p >&2; sleep 0.1; done",
            ],
            dir.path(),
            &[],
            &[],
            &limits(500, 20_000, 1024),
        )
        .unwrap();
        assert!(out.success);
    }

    #[test]
    fn watched_total_timeout_and_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let err = run_watched(
            "sh",
            &["-c", "while true; do echo p >&2; sleep 0.05; done"],
            dir.path(),
            &[],
            &[],
            &limits(5_000, 400, 1024),
        )
        .map(|_| ())
        .unwrap_err()
        .to_string();
        assert!(err.contains("did not finish within"), "{err}");

        let err = run_watched(
            "sh",
            &["-c", "head -c 100000 /dev/zero; sleep 30"],
            dir.path(),
            &[],
            &[],
            &limits(5_000, 20_000, 1000),
        )
        .map(|_| ())
        .unwrap_err()
        .to_string();
        assert!(err.contains("more than 1000 bytes"), "{err}");
    }
}
