//! Run a verification command (the auto-approve test and lint commands) in TA's
//! OS sandbox.
//!
//! The command runs agent-written code (tests, `build.rs`, proc macros), so it is
//! confined with the same providers and the same policy vocabulary as an agent
//! launch (`SandboxPolicy`, `HOME_PROTECTED`, `scrub_env`) rather than a second
//! mechanism:
//!
//! - write access: the goal's staging directory and a private scratch directory
//!   (HOME and TMPDIR of the command), nothing else;
//! - read access: system and toolchain locations plus staging. Credential stores
//!   under the user's home, the TA state directory and the real project tree
//!   (including its `.ta`) are denied; on macOS the rest of the user's home is
//!   unreadable too, except the toolchain directories;
//! - environment: an allowlist (`PATH`, locale, toolchain locations), then
//!   [`scrub_env`] (no `TA_*`, no tokens, `HOME` and `TMPDIR` in the scratch dir);
//! - network: denied unless the caller opts in;
//! - progress, not a flat clock, decides when a command is stuck: it is killed (the
//!   whole process group, on Windows the whole Job Object) only after
//!   `idle_timeout` without progress (output on stdout/stderr, or files growing or
//!   changing under the scratch and build directories), with `max_duration` as a
//!   high backstop for a command that never stops producing output; the process
//!   tree is also killed after the command exits, so no background process
//!   outlives it;
//! - Rust projects: the sandbox cannot write Cargo's registry cache and has no
//!   network, so before the command runs TA vendors the locked dependencies
//!   OUTSIDE the sandbox (`cargo vendor --locked`: downloads only, no build script
//!   or test runs) into the scratch directory and points the sandboxed `CARGO_HOME`
//!   at a scratch config that replaces crates.io with that vendor directory.
//!
//! # Processes the command leaves behind
//!
//! The command runs in its own process group, and a kill reaches that group. A
//! command can still leave it (`setsid`, `setpgid`, job control, a double fork), so
//! every run also keeps a descendant tracker ([`crate::verify_procs`]): it records
//! pid + start time of each process that descends from the command or carries the
//! run's marker (`TA_VERIFY_RUN`) in its environment. At the end of the run, whatever
//! the ending (exit, idle limit, ceiling), the group and every tracked process is
//! killed and a final sweep looks for stragglers. A command that exits 0 but left a
//! process running, or one that could not be stopped, is
//! [`VerifyOutcome::BackgroundProcesses`], never a pass. On Linux the namespace
//! sandbox (`--unshare-pid`, `--die-with-parent`) ends every process of the command
//! with its init, so the tracker is the second line there and the only one under the
//! Landlock-only fallback and on macOS. On Windows the Job Object already ends the
//! whole tree and needs no tracker.
//!
//! # Network
//!
//! No network by default. `allow_hosts` (policy `verify_allow_hosts`) opens exactly
//! those hosts through the same per-goal CONNECT proxy and entry grammar as an
//! agent launch ([`crate::egress_proxy`]): the sandbox can reach only the proxy's
//! loopback port (a Unix socket relay under bubblewrap), the proxy tunnels listed
//! hosts and refuses and logs everything else. A bare `*` is refused. Windows has
//! no route from the verification container to the proxy yet, so a non-empty list
//! there is [`VerifyOutcome::NetworkUnavailable`], never an open network.
//!
//! # Windows
//!
//! The provider is an AppContainer plus a Job Object, launched through the same
//! `CreateProcessW` path as an agent (`sandbox_windows::VerifyContainer`). The
//! container gets write access to staging and the scratch directory, read access
//! to the toolchain (`CARGO_HOME\{bin,registry,git}`, `RUSTUP_HOME`, per-user
//! Python and npm directories) and, by default, to what `ALL APPLICATION PACKAGES`
//! may read (`Windows`, `Program Files`). It gets no grant on the user's
//! credential stores, the TA state directory or the real project tree, and no
//! network capability (`allow_hosts` is declined there). The command line runs through
//! `cmd.exe /D /S /C "<command>"`, so `test_command` is a cmd.exe command: one
//! line, steps joined with `&&`. The environment block is exactly the scrubbed
//! environment (nothing is inherited from TA). Every ACL grant is revoked when the
//! run ends, on every path, and the Job Object kills the whole process tree on
//! idle timeout, on the ceiling and on completion. Any step of that setup that
//! fails is [`VerifyOutcome::Unavailable`]; the command never runs unconfined.
//! The Job Object provider alone (no container) cannot confine files or the
//! network and is therefore not used for verification.
//!
//! Fail closed: when the provider is `None` or the sandbox cannot be applied the
//! command is NOT run ([`VerifyOutcome::Unavailable`]). [`run_unsandboxed`] is the
//! explicit, separately named way to run without confinement.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::adapter::{SpawnRequest, StdinMode, StdoutMode};
use crate::sandbox::{SandboxPolicy, SandboxProvider};
use crate::sandbox_launch::{chat_read_confinement, scrub_env, EnvScrub, HOME_PROTECTED};
use crate::sandbox_windows::{ContainedProcess, VerifyContainer};
#[cfg(unix)]
use crate::verify_procs::Tracker;
use crate::verify_procs::{ProcDesc, Sweep};
use crate::windows_policy::{
    cmd_exe_path, cmd_shell_command_line, plain_windows_path, plan_verify_container,
    VerifyContainerInput,
};

/// How much of the command's combined output is kept for the reason text.
pub const OUTPUT_TAIL_BYTES: u64 = 4096;

/// Names a Windows verification command keeps from the caller's environment.
/// Windows variable names are case-insensitive (`Path`, `PATH`), but `scrub_env`
/// and the lookups here match exactly, so [`normalize_windows_env`] first rewrites
/// every name below to this spelling.
const WINDOWS_ENV_KEPT: &[&str] = &[
    "PATH",
    "LANG",
    "TERM",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "COMSPEC",
    "PATHEXT",
];

/// Non-secret machine settings a Windows build needs (MSVC and SDK discovery,
/// program directories). Added after [`scrub_env`], like the toolchain homes.
const WINDOWS_ENV_MACHINE: &[&str] = &[
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "ProgramData",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "CommonProgramW6432",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
    "VCINSTALLDIR",
    "VSINSTALLDIR",
    "VCToolsInstallDir",
    "WindowsSdkDir",
    "WindowsSDKVersion",
    "UniversalCRTSdkDir",
    "UCRTVersion",
    "INCLUDE",
    "LIB",
    "LIBPATH",
    // Windows PowerShell 5.1 builds its module search path from this; without it the
    // cmdlets (Get-Date, Write-Output) are "not recognized". The conformance bisect
    // found it to be the only variable that matters. It is a list of install paths,
    // not a secret.
    "PSModulePath",
];

/// Per-user names the trusted dependency prefetch (which runs as the user, outside
/// the sandbox) keeps on Windows, and the container-grant planner reads.
const WINDOWS_ENV_USER: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "HOMEDRIVE",
    "HOMEPATH",
    "TEMP",
    "TMP",
    "USERNAME",
    "USERDOMAIN",
];

/// Rewrite every variable that Windows treats case-insensitively to the canonical
/// spelling in the lists above; other names are left alone.
pub(crate) fn normalize_windows_env(env: &HashMap<String, String>) -> HashMap<String, String> {
    env.iter()
        .map(|(k, v)| {
            let name = WINDOWS_ENV_KEPT
                .iter()
                .chain(WINDOWS_ENV_MACHINE)
                .chain(WINDOWS_ENV_USER)
                .find(|n| n.eq_ignore_ascii_case(k))
                .map_or_else(|| k.clone(), |n| (*n).to_string());
            (name, v.clone())
        })
        .collect()
}

/// Inherited variables a verification command may keep. Everything else is dropped
/// before [`scrub_env`] runs (no model keys, no cloud credentials, no tokens).
/// `windows`: names are matched in the canonical spelling of
/// [`normalize_windows_env`], and the variables Windows needs to start processes
/// are kept.
fn is_verify_env_allowed(key: &str, windows: bool) -> bool {
    matches!(
        key,
        "PATH" | "LANG" | "TERM" | "CARGO_HOME" | "RUSTUP_HOME" | "RUSTUP_TOOLCHAIN"
    ) || key.starts_with("LC_")
        || (windows
            && matches!(
                key,
                "SystemRoot" | "SystemDrive" | "windir" | "COMSPEC" | "PATHEXT"
            ))
}

/// What to run and where.
#[derive(Debug, Clone)]
pub struct VerifyRequest<'a> {
    /// Shell command line: run as `sh -c` on Unix, as `cmd.exe /D /S /C "<command>"`
    /// on Windows (one line; join steps with `&&`).
    pub command: &'a str,
    /// The goal's staging directory: the working directory and the only project
    /// location the command may write.
    pub staging: &'a Path,
    /// The real project root. Denied entirely (the staging copy is re-allowed).
    pub project_root: &'a Path,
    /// The TA state directory, denied.
    pub state_dir: Option<&'a Path>,
    /// The user's home, whose credential stores are denied.
    pub user_home: Option<&'a Path>,
    /// The caller's environment; filtered to an allowlist before use.
    pub inherited_env: &'a HashMap<String, String>,
    /// Hosts the command may reach through the egress proxy (policy
    /// `verify_allow_hosts`; entry grammar of the agent's `allow_network`, no `*`).
    /// Empty: no network.
    pub allow_hosts: &'a [String],
    /// Idle and absolute limits (see [`VerifyLimits`]).
    pub limits: VerifyLimits,
    /// For a Rust project (`Cargo.toml` and `Cargo.lock` in staging) vendor the
    /// locked dependencies outside the sandbox first. Ignored by
    /// [`run_unsandboxed`], which has the real `CARGO_HOME` and the network.
    pub prefetch: bool,
    /// Goal id, used to attribute sandbox denials in the unified log.
    pub goal_id: &'a str,
}

/// How long a verification command may run. Progress, not the clock, is the
/// primary control: `idle_timeout` bounds the time WITHOUT progress, and
/// `max_duration` is only a high backstop for a command that keeps producing output
/// forever.
#[derive(Debug, Clone, Copy)]
pub struct VerifyLimits {
    /// Kill the command after this long with no output and no file activity in
    /// the scratch or build directories.
    pub idle_timeout: Duration,
    /// Absolute ceiling, progress or not.
    pub max_duration: Duration,
    /// How often the watched directories are sampled for activity.
    pub sample_interval: Duration,
    /// How often a status line (elapsed, last-progress age) is logged.
    pub status_interval: Duration,
}

impl VerifyLimits {
    pub const DEFAULT_SAMPLE_INTERVAL: Duration = Duration::from_secs(5);
    pub const DEFAULT_STATUS_INTERVAL: Duration = Duration::from_secs(30);

    pub fn new(idle_timeout: Duration, max_duration: Duration) -> Self {
        Self {
            idle_timeout,
            max_duration,
            sample_interval: Self::DEFAULT_SAMPLE_INTERVAL,
            status_interval: Self::DEFAULT_STATUS_INTERVAL,
        }
    }
}

/// Receives chunks of a running command's combined output.
pub type OutputCallback<'a> = Box<dyn FnMut(&[u8]) + 'a>;
/// Receives `(time since start, time since last progress)` every status interval.
pub type StatusCallback<'a> = Box<dyn FnMut(Duration, Duration) + 'a>;

/// TA-chosen additions to one verification run, for callers that are not the policy
/// path (the CLI's `[verify]` and `[[required_checks]]` gates).
///
/// Nothing here widens the sandbox: the policy, the scrubbed environment and the
/// network rules come from the [`VerifyRequest`] alone.
#[derive(Default)]
pub struct VerifyExtras<'a> {
    /// Variables added to the command's environment after the scrub (the scrub drops
    /// `CARGO_TARGET_DIR` and the build-tuning variables). Only for values TA chose
    /// itself, never for anything read from a file the agent could have written.
    pub env: Vec<(String, String)>,
    /// Called with each new chunk of the command's combined output while it runs, and
    /// once more with whatever remained when it ended. Chunks may split a line.
    pub on_output: Option<OutputCallback<'a>>,
    /// Called every `limits.status_interval` with the time since the start and the time
    /// since the last sign of progress.
    pub on_status: Option<StatusCallback<'a>>,
    /// How much of the end of the output [`VerifyOutcome`] keeps; default
    /// [`OUTPUT_TAIL_BYTES`].
    pub tail_bytes: Option<u64>,
}

/// How a verification command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    /// Exited with status 0.
    Passed { output_tail: String },
    /// Exited non-zero (or was killed by a signal: `exit` is `None`).
    Failed {
        exit: Option<i32>,
        output_tail: String,
    },
    /// No progress (no output, no file activity) for the idle limit; the process
    /// group was killed.
    IdleTimeout {
        idle_timeout: Duration,
        output_tail: String,
    },
    /// Still running at the absolute ceiling, even though it kept showing
    /// progress; the process group was killed.
    MaxDurationReached {
        max_duration: Duration,
        output_tail: String,
    },
    /// The command ended, but processes it started were still running (or could
    /// not be stopped) when it did, whether they stayed in its process group or left
    /// it with `setsid`/`setpgid`. Every one that could be found was killed. A command
    /// that exits 0 and leaves a daemon behind never passes.
    BackgroundProcesses {
        /// How the command itself ended, in words.
        ended: String,
        /// Descendants still running when the command ended, as `name (pid N)`.
        left_running: Vec<String>,
        /// Tracked processes that were still alive after the kill rounds.
        survived: Vec<String>,
        /// More processes than TA tracks were started, so the sweep may be incomplete.
        tracking_overflow: bool,
        output_tail: String,
    },
    /// `verify_allow_hosts` could not be honoured (invalid entry, no proxy route on
    /// this platform, proxy not started): the command was not run, and the network
    /// was NOT opened instead.
    NetworkUnavailable { reason: String },
    /// The dependency prefetch (Rust projects) failed, so the command was not run.
    PrefetchFailed { command: String, reason: String },
    /// The sandbox could not be established: the command was not run.
    Unavailable { reason: String },
    /// The command could not be started.
    SpawnFailed { reason: String },
}

impl VerifyOutcome {
    pub fn passed(&self) -> bool {
        matches!(self, VerifyOutcome::Passed { .. })
    }

    /// One line saying what happened, for a review blocker or log. Empty for a pass.
    ///
    /// When this process has read a `.ta/policy.yaml` that still carries the removed
    /// `verify_allow_network` key, a failure that can be a blocked network says so and
    /// names the replacement.
    pub fn failure_reason(&self, command: &str) -> String {
        self.failure_reason_with_removed_keys(
            command,
            &ta_policy::document::removed_verify_keys_seen(),
        )
    }

    /// [`VerifyOutcome::failure_reason`] for an explicit list of removed policy keys,
    /// so the hint is testable without the process-wide record.
    pub fn failure_reason_with_removed_keys(&self, command: &str, removed: &[String]) -> String {
        let mut reason = self.describe(command);
        let may_be_network = matches!(
            self,
            VerifyOutcome::Failed { .. }
                | VerifyOutcome::IdleTimeout { .. }
                | VerifyOutcome::MaxDurationReached { .. }
                | VerifyOutcome::NetworkUnavailable { .. }
                | VerifyOutcome::PrefetchFailed { .. }
        );
        if may_be_network && !removed.is_empty() {
            reason.push(' ');
            reason.push_str(&ta_policy::document::removed_verify_key_hint(removed));
        }
        reason
    }

    fn describe(&self, command: &str) -> String {
        let tail = |t: &str| {
            let t = t.trim();
            if t.is_empty() {
                String::new()
            } else {
                format!(" Last output: {t}")
            }
        };
        match self {
            VerifyOutcome::Passed { .. } => String::new(),
            VerifyOutcome::Failed { exit, output_tail } => format!(
                "verification command '{command}' failed (exit {}).{}",
                exit.map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".into()),
                tail(output_tail)
            ),
            VerifyOutcome::IdleTimeout {
                idle_timeout,
                output_tail,
            } => format!(
                "verification command '{command}' made no progress for {n}s (no output and no \
                 file activity in the scratch or build directory) and was killed \
                 (`verify_idle_timeout_secs` = {n}); raise `verify_idle_timeout_secs` in the \
                 auto-approve conditions if it can legitimately stay silent that long.{}",
                tail(output_tail),
                n = idle_timeout.as_secs(),
            ),
            VerifyOutcome::MaxDurationReached {
                max_duration,
                output_tail,
            } => format!(
                "verification command '{command}' was still running at the absolute limit of \
                 {n}s (`verify_max_secs`, the backstop for a command that never stops producing \
                 output) and was killed; raise `verify_max_secs` in the auto-approve conditions \
                 if it needs longer.{}",
                tail(output_tail),
                n = max_duration.as_secs(),
            ),
            VerifyOutcome::PrefetchFailed {
                command: prefetch_command,
                reason,
            } => format!(
                "verification command '{command}' was not run: preparing the sandbox's Rust \
                 dependencies failed: `{prefetch_command}` {reason} The sandbox has no network \
                 and a read-only Cargo home, so TA vendors the locked dependencies first. Make \
                 the crates reachable for the daemon user (network, registry credentials), or \
                 vendor them into the project (`cargo vendor` plus a `.cargo/config.toml` \
                 source replacement), or set `verify_prefetch: false` in the auto-approve \
                 conditions."
            ),
            VerifyOutcome::BackgroundProcesses {
                ended,
                left_running,
                survived,
                tracking_overflow,
                output_tail,
            } => {
                let mut why = format!("verification command '{command}' {ended}");
                if !left_running.is_empty() {
                    why.push_str(&format!(
                        ", but left {} background process(es) running ({}); they were killed. \
                         A verification command must not leave processes behind: stop the \
                         servers or daemons it starts before it exits (for example with a \
                         `trap ... EXIT` that kills them, or a tool's `--no-daemon` flag).",
                        left_running.len(),
                        left_running.join(", ")
                    ));
                } else {
                    why.push('.');
                }
                if !survived.is_empty() {
                    why.push_str(&format!(
                        " {} process(es) could not be stopped and are still running: {}. \
                         Stop them by hand (`kill -9 <pid>`); they can still write to the \
                         staging directory.",
                        survived.len(),
                        survived.join(", ")
                    ));
                }
                if *tracking_overflow {
                    why.push_str(
                        " The command started more processes than TA tracks, so cleanup may \
                         be incomplete.",
                    );
                }
                why.push_str(&tail(output_tail));
                why
            }
            VerifyOutcome::NetworkUnavailable { reason } => format!(
                "verification command '{command}' was not run: {reason} The network was not \
                 opened instead; fix or empty `verify_allow_hosts` in the auto-approve \
                 conditions."
            ),
            VerifyOutcome::Unavailable { reason } => format!(
                "verification command '{command}' was not run: {reason} Running agent-written \
                 code unconfined is refused by default; set `verify_unsandboxed: true` in the \
                 auto-approve conditions only if you accept that risk."
            ),
            VerifyOutcome::SpawnFailed { reason } => {
                format!("verification command '{command}' could not be started: {reason}")
            }
        }
    }
}

/// The provider this host would use, `None` when it has no usable sandbox.
pub fn detect_provider() -> SandboxProvider {
    SandboxPolicy::detect_provider()
}

/// Paths a verification command must never reach: the real project tree, the TA
/// state directory, the credential stores under the user's home (and TA's whole
/// per-user config directory, not only the human credential). Shared by the Unix
/// policy (deny rules) and the Windows container plan (no grant may expose them).
fn protected_paths(req: &VerifyRequest<'_>) -> Vec<PathBuf> {
    let mut paths = vec![req.project_root.to_path_buf()];
    if let Some(state) = req.state_dir {
        paths.push(state.to_path_buf());
    }
    if let Some(home) = req.user_home {
        for rel in HOME_PROTECTED {
            paths.push(home.join(rel));
        }
        paths.push(home.join(".config/ta"));
    }
    paths
}

/// Toolchain locations the command needs to read: `CARGO_HOME` and `RUSTUP_HOME`
/// (from the caller's environment, else the home defaults), when they exist.
fn toolchain_dirs(req: &VerifyRequest<'_>) -> Vec<(String, PathBuf)> {
    toolchain_dirs_in(req.inherited_env, req.user_home)
}

fn toolchain_dirs_in(
    env: &HashMap<String, String>,
    user_home: Option<&Path>,
) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for (var, default) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
        let dir = env
            .get(var)
            .map(PathBuf::from)
            .or_else(|| user_home.map(|h| h.join(default)));
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            out.push((var.to_string(), dir));
        }
    }
    out
}

/// The sysroot of the compiler a Rust project's command will run: `rustc --print sysroot`
/// evaluated on the host, as the user and with the prefetch's environment, before the
/// container starts. `None` when this is not a Rust project or the question has no answer;
/// it only ever adds a read grant, so a missing answer leaves the other grants as they are.
fn host_rust_sysroot(req: &VerifyRequest<'_>) -> Option<PathBuf> {
    if !is_rust_project(req.staging) {
        return None;
    }
    let env: HashMap<String, String> = req
        .inherited_env
        .iter()
        .filter(|(k, _)| is_prefetch_env_allowed(k, cfg!(windows)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let path = env.get("PATH")?;
    let rustc = which::which_in("rustc", Some(path), req.staging).ok()?;
    let mut child = Command::new(&rustc)
        .args(["--print", "sysroot"])
        .env_clear()
        .envs(&env)
        .current_dir(req.staging)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // One short line and no progress to watch, so this is a flat bound (a rustup proxy that
    // starts installing a missing toolchain must not stall the verification).
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                tracing::warn!(
                    rustc = %rustc.display(),
                    "`rustc --print sysroot` did not finish within 60s; the toolchain is granted from the environment only"
                );
                return None;
            }
        }
    }
    let mut line = String::new();
    child.stdout.take()?.read_to_string(&mut line).ok()?;
    let dir = PathBuf::from(line.trim());
    (!line.trim().is_empty() && dir.is_dir()).then_some(dir)
}

/// What the sandbox was allowed to read, for a failed Windows command: the read-only
/// toolchain grants that were applied, the ones refused or that failed (with the reason),
/// and what the host's `rustc` reported as its sysroot. A command that cannot start its
/// compiler ("Access is denied") is otherwise a mystery, because the grants are logged
/// only to the daemon log.
fn access_report(
    read_only: &crate::windows_policy::GrantPlan,
    notes: &[String],
    sysroot: Option<&Path>,
) -> String {
    let list = |paths: Vec<String>| {
        if paths.is_empty() {
            "none".to_string()
        } else {
            paths.join("; ")
        }
    };
    let granted = list(
        read_only
            .grants
            .iter()
            .map(|g| g.path.display().to_string())
            .collect(),
    );
    let refused = list(
        read_only
            .skipped
            .iter()
            .map(|(p, why)| format!("{} ({why})", p.display()))
            .collect(),
    );
    let sysroot = sysroot.map_or("not reported by the host's rustc".to_string(), |p| {
        p.display().to_string()
    });
    format!(
        "[sandbox file access] read-only grants applied: {granted}. Refused: {refused}. \
         Host rustc sysroot: {sysroot}. Setup notes: {}.",
        list(notes.to_vec())
    )
}

/// Add the sandbox's file-access report to the output of a command that failed, so the
/// reader sees which directories the sandbox could read when the command died.
fn with_access_report(outcome: VerifyOutcome, report: &str) -> VerifyOutcome {
    match outcome {
        VerifyOutcome::Failed { exit, output_tail } => VerifyOutcome::Failed {
            exit,
            output_tail: format!("{output_tail}\n{report}"),
        },
        other => other,
    }
}

/// How the sandboxed command reaches the egress proxy.
#[derive(Debug, Clone)]
pub(crate) struct EgressRoute {
    /// The proxy's loopback port (also the port the in-sandbox relay serves).
    pub port: u16,
    /// Linux bubblewrap only: the host relay's Unix socket.
    pub unix_socket: Option<PathBuf>,
}

/// Check each `verify_allow_hosts` entry with the policy's rules (no `*`, no
/// over-broad wildcard) and the proxy's own parser. The message names the entry.
pub(crate) fn parse_allow_hosts(
    hosts: &[String],
) -> Result<crate::egress_proxy::EgressAllowlist, String> {
    for h in hosts {
        ta_policy::document::validate_verify_host(h).map_err(|why| {
            format!(
                "`verify_allow_hosts` entry {h:?} is invalid: {why}. Fix it in .ta/policy.yaml \
                 under defaults.auto_approve.drafts.conditions."
            )
        })?;
    }
    crate::egress_proxy::EgressAllowlist::parse(hosts)
        .map_err(|e| format!("`verify_allow_hosts` is not a valid egress list: {e}"))
}

/// The per-run egress proxy of a verification command, and what it refused. Lives
/// until the command has ended.
pub(crate) struct VerifyEgress {
    proxy: crate::egress_proxy::EgressProxy,
    #[cfg(unix)]
    relay: Option<crate::linux_relay::HostRelay>,
    denied: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

/// Most distinct refused hosts remembered for the note on the outcome.
const MAX_DENIED_NOTED: usize = 20;

impl VerifyEgress {
    /// `Ok(None)` when no hosts are listed (no network, no proxy). Otherwise starts
    /// the proxy (and the relay under bubblewrap). Any failure is an `Err` the caller
    /// turns into [`VerifyOutcome::NetworkUnavailable`].
    pub(crate) fn start(
        req: &VerifyRequest<'_>,
        provider: SandboxProvider,
    ) -> Result<Option<Self>, String> {
        if req.allow_hosts.is_empty() {
            return Ok(None);
        }
        let allowlist = parse_allow_hosts(req.allow_hosts)?;
        let run = new_egress_run_id();
        let audit_dir = match req.state_dir {
            Some(d) => d.join("sandbox").join("egress"),
            None => std::env::temp_dir().join("ta-egress"),
        };
        let goal = format!("verify-{}-{run}", req.goal_id);
        let denied = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = std::sync::Arc::clone(&denied);
        let mut cfg = crate::egress_proxy::EgressProxyConfig::new(&goal, allowlist);
        cfg.audit_path = Some(audit_dir.join(format!("{goal}.jsonl")));
        cfg.on_deny = Some(std::sync::Arc::new(
            move |r: &crate::egress_proxy::EgressRecord| {
                let target = format!("{}:{}", r.host, r.port);
                tracing::warn!(
                    goal = %r.goal_id,
                    target = %target,
                    reason = %r.reason,
                    "verification command: egress proxy refused a connection (add the host to \
                     `verify_allow_hosts` if the command needs it)"
                );
                if let Ok(mut d) = sink.lock() {
                    if d.len() < MAX_DENIED_NOTED && !d.contains(&target) {
                        d.push(target);
                    }
                }
            },
        ));
        let proxy = crate::egress_proxy::EgressProxy::start(cfg).map_err(|e| {
            format!(
                "the egress proxy for the verification command could not start: {e}. \
                 Check that loopback networking is available."
            )
        })?;
        #[cfg(unix)]
        let relay = if provider == SandboxProvider::LinuxBwrap {
            // Kept short: Unix socket paths are limited to about 100 bytes.
            let dir = std::env::temp_dir().join(format!("ta-ev-{run}"));
            Some(
                crate::linux_relay::HostRelay::start(&dir, proxy.port()).map_err(|e| {
                    format!("the egress relay for the verification command could not start: {e}")
                })?,
            )
        } else {
            None
        };
        #[cfg(not(unix))]
        let _ = provider;
        Ok(Some(Self {
            proxy,
            #[cfg(unix)]
            relay,
            denied,
        }))
    }

    pub(crate) fn route(&self) -> EgressRoute {
        EgressRoute {
            port: self.proxy.port(),
            #[cfg(unix)]
            unix_socket: self.relay.as_ref().map(|r| r.socket_path().to_path_buf()),
            #[cfg(not(unix))]
            unix_socket: None,
        }
    }

    /// `HTTPS_PROXY` and friends, pointing at this proxy.
    pub(crate) fn env(&self) -> Vec<(String, String)> {
        crate::egress_proxy::proxy_env(&self.proxy.url())
    }

    /// `host:port` of every distinct connection the proxy refused so far.
    pub(crate) fn denied(&self) -> Vec<String> {
        self.denied.lock().map(|d| d.clone()).unwrap_or_default()
    }

    pub(crate) fn audit_path(&self) -> Option<PathBuf> {
        self.proxy.audit_path().map(Path::to_path_buf)
    }

    /// Add what the proxy refused to the outcome's output, so the review blocker
    /// says which host to list.
    pub(crate) fn annotate(&self, outcome: VerifyOutcome) -> VerifyOutcome {
        let denied = self.denied();
        if denied.is_empty() {
            return outcome;
        }
        let audit = self
            .audit_path()
            .map(|p| format!(" (audit log: {})", p.display()))
            .unwrap_or_default();
        let note = format!(
            "\n[TA egress proxy refused: {}{audit}. If the command needs these hosts, add \
             them to `verify_allow_hosts`.]",
            denied.join(", ")
        );
        match outcome {
            VerifyOutcome::Passed { output_tail } => VerifyOutcome::Passed {
                output_tail: output_tail + &note,
            },
            VerifyOutcome::Failed { exit, output_tail } => VerifyOutcome::Failed {
                exit,
                output_tail: output_tail + &note,
            },
            VerifyOutcome::IdleTimeout {
                idle_timeout,
                output_tail,
            } => VerifyOutcome::IdleTimeout {
                idle_timeout,
                output_tail: output_tail + &note,
            },
            VerifyOutcome::MaxDurationReached {
                max_duration,
                output_tail,
            } => VerifyOutcome::MaxDurationReached {
                max_duration,
                output_tail: output_tail + &note,
            },
            VerifyOutcome::BackgroundProcesses {
                ended,
                left_running,
                survived,
                tracking_overflow,
                output_tail,
            } => VerifyOutcome::BackgroundProcesses {
                ended,
                left_running,
                survived,
                tracking_overflow,
                output_tail: output_tail + &note,
            },
            other => other,
        }
    }
}

/// Eight hex characters, unique per run (a Unix socket path must stay short).
fn new_egress_run_id() -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mixed = (nanos as u64)
        ^ ((std::process::id() as u64) << 32)
        ^ COUNTER
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9);
    format!("{:08x}", mixed as u32)
}

/// The confinement the command runs under. Separate from the spawn so tests can
/// assert on the policy itself on any host. Without a `route` the command has no
/// network at all; with one it can reach only the egress proxy (never `*`).
pub(crate) fn build_policy(
    req: &VerifyRequest<'_>,
    provider: SandboxProvider,
    scratch_home: &Path,
    route: Option<&EgressRoute>,
) -> SandboxPolicy {
    let deny = protected_paths(req);
    let toolchains: Vec<PathBuf> = toolchain_dirs(req).into_iter().map(|(_, p)| p).collect();
    let (roots, mut allow) = chat_read_confinement(req.user_home);
    allow.extend(toolchains.iter().cloned());
    let mut policy = SandboxPolicy {
        enabled: true,
        provider,
        allow_read: toolchains,
        allow_write: Vec::new(),
        // The host list is recorded for logs; the sandbox itself only ever opens
        // the proxy port, so no entry here can widen what the profile allows.
        allow_network: if route.is_some() {
            req.allow_hosts.to_vec()
        } else {
            Vec::new()
        },
        deny_paths: deny,
        // Granted after the denies: staging lies inside the denied project `.ta`.
        goal_paths: vec![req.staging.to_path_buf(), scratch_home.to_path_buf()],
        // Staging lies under the project's `.ta`, so cargo walks up from it and reads the
        // project's own `.cargo/config.toml`, which the project deny would otherwise turn
        // into EPERM ("failed to read configuration file") and abort every cargo command.
        // Read-only, only the files that exist, and the same content the staging copy
        // already holds.
        goal_read_files: [".cargo/config.toml", ".cargo/config"]
            .iter()
            .map(|rel| req.project_root.join(rel))
            .filter(|p| p.is_file())
            .collect(),
        unix_sockets: Vec::new(),
        egress_proxy_port: route.map(|r| r.port),
        egress_unix_socket: route.and_then(|r| r.unix_socket.clone()),
        windows: Default::default(),
        violation_tag: Some(crate::seatbelt::violation_tag(req.goal_id)),
        read_confine: crate::sandbox::ReadConfine { roots, allow },
    };
    policy.deny_paths.dedup();
    policy
}

/// The scrubbed environment of the command.
pub(crate) fn build_env(req: &VerifyRequest<'_>, scratch_home: &Path) -> HashMap<String, String> {
    build_env_for(req, scratch_home, cfg!(windows))
}

/// [`build_env`] for a given platform family, so the Windows rules (case-insensitive
/// names, the variables Windows needs to start processes) are testable anywhere.
pub(crate) fn build_env_for(
    req: &VerifyRequest<'_>,
    scratch_home: &Path,
    windows: bool,
) -> HashMap<String, String> {
    let normalized;
    let source: &HashMap<String, String> = if windows {
        normalized = normalize_windows_env(req.inherited_env);
        &normalized
    } else {
        req.inherited_env
    };
    let inherited: HashMap<String, String> = source
        .iter()
        .filter(|(k, _)| is_verify_env_allowed(k, windows))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut protected = vec![req.project_root.to_path_buf()];
    protected.extend(req.state_dir.map(Path::to_path_buf));
    let scrub = EnvScrub {
        goal_id: req.goal_id,
        agent_home: scratch_home,
        protected: &protected,
        claude_config_dir: None,
        mcp_endpoint: None,
        connection_token: None,
    };
    let mut env = scrub_env(&inherited, &HashMap::new(), &scrub).env;
    if windows {
        // Machine settings (no secrets) that MSVC and SDK discovery read, and the
        // per-user roots of tools that do not honour HOME, all inside the scratch dir.
        for name in WINDOWS_ENV_MACHINE {
            if let Some(v) = source.get(*name) {
                env.insert((*name).to_string(), v.clone());
            }
        }
        for (name, rel) in [
            ("APPDATA", r"AppData\Roaming"),
            ("LOCALAPPDATA", r"AppData\Local"),
        ] {
            env.insert(
                name.to_string(),
                scratch_home.join(rel).to_string_lossy().into_owned(),
            );
        }
    }
    // HOME moves to the scratch dir, so rustup/cargo would find no toolchains and no
    // default there. The scrub's own allowlist drops these, so they are added after it:
    // the homes by path (read-only in the policy) and the toolchain name.
    for (var, dir) in toolchain_dirs_in(source, req.user_home) {
        env.insert(var, dir.to_string_lossy().into_owned());
    }
    if let Some(toolchain) = source.get("RUSTUP_TOOLCHAIN") {
        env.insert("RUSTUP_TOOLCHAIN".to_string(), toolchain.clone());
    }
    env
}

/// Run `req.command` inside the sandbox of `provider`. Never runs it unconfined:
/// a provider of `None`, or one that cannot be applied, yields `Unavailable`.
pub fn run_sandboxed(req: &VerifyRequest<'_>, provider: SandboxProvider) -> VerifyOutcome {
    run_sandboxed_with(req, provider, &mut VerifyExtras::default())
}

/// [`run_sandboxed`] with [`VerifyExtras`].
pub fn run_sandboxed_with(
    req: &VerifyRequest<'_>,
    provider: SandboxProvider,
    extras: &mut VerifyExtras<'_>,
) -> VerifyOutcome {
    // A list that cannot be honoured stops the run before anything starts, and the
    // network is never opened instead.
    if !req.allow_hosts.is_empty() {
        if let Err(reason) = parse_allow_hosts(req.allow_hosts) {
            return VerifyOutcome::NetworkUnavailable { reason };
        }
    }
    match provider {
        SandboxProvider::None => {
            return VerifyOutcome::Unavailable {
                reason: "this host has no usable OS sandbox (no provider detected).".to_string(),
            }
        }
        SandboxProvider::MacosSandboxExec
        | SandboxProvider::LinuxBwrap
        | SandboxProvider::LinuxLandlock => {}
        SandboxProvider::WindowsAppContainer => return run_sandboxed_windows(req, extras),
        SandboxProvider::WindowsJobObject => {
            return VerifyOutcome::Unavailable {
                reason: "only the Windows AppContainer provider can confine a verification \
                         command, and this host offers only the Job Object provider, which \
                         limits and kills processes but cannot confine files or the network."
                    .to_string(),
            }
        }
    }

    let scratch = match Scratch::create() {
        Ok(s) => s,
        Err(e) => {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not create the scratch directory: {e}"),
            }
        }
    };
    let home = scratch.dir.join("home");
    if let Err(e) = std::fs::create_dir_all(home.join("tmp")) {
        return VerifyOutcome::SpawnFailed {
            reason: format!("could not create {}: {e}", home.display()),
        };
    }

    let mut env = build_env(req, &home);
    let egress = match VerifyEgress::start(req, provider.clone()) {
        Ok(e) => e,
        Err(reason) => return VerifyOutcome::NetworkUnavailable { reason },
    };
    if let Some(e) = &egress {
        env.extend(e.env());
    }
    match prepare_rust_vendor(req, &scratch.dir, &home) {
        Ok(Some(setup)) => env.extend(setup.env),
        Ok(None) => {}
        Err(failed) => {
            return VerifyOutcome::PrefetchFailed {
                command: failed.command,
                reason: failed.reason,
            }
        }
    }
    env.extend(extras.env.iter().cloned());

    let route = egress.as_ref().map(VerifyEgress::route);
    let policy = build_policy(req, provider, &home, route.as_ref());
    let request = SpawnRequest {
        command: "/bin/sh".to_string(),
        args: vec!["-c".to_string(), req.command.to_string()],
        env,
        working_dir: req.staging.to_path_buf(),
        stdin_mode: StdinMode::Null,
        stdout_mode: StdoutMode::Piped,
        clear_env: true,
    };
    let wrapped = match policy.try_apply(request) {
        Ok(r) => r,
        Err(reason) => return VerifyOutcome::Unavailable { reason },
    };
    // A request returned unchanged would be an unconfined run: refuse it.
    if wrapped.command == "/bin/sh" && wrapped.args.get(1).map(String::as_str) == Some(req.command)
    {
        return VerifyOutcome::Unavailable {
            reason: "the sandbox provider returned the command unwrapped.".to_string(),
        };
    }
    let outcome = run_process(
        Run {
            label: req.command,
            launch: Launch::Exec {
                program: &wrapped.command,
                args: &wrapped.args,
            },
            env: &wrapped.env,
            cwd: &wrapped.working_dir,
            limits: req.limits,
            scratch: &scratch.dir,
            watch: &watch_dirs(req, &scratch.dir),
        },
        extras,
    );
    match &egress {
        Some(e) => e.annotate(outcome),
        None => outcome,
    }
}

/// `fs::canonicalize` without the `\\?\` prefix Windows adds, so the path compares
/// and prints like the paths in the grant plan. Identity on other platforms.
fn plain_canonical(p: &Path) -> std::io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(p)?;
    Ok(PathBuf::from(plain_windows_path(
        &canonical.to_string_lossy(),
    )))
}

/// `Some(NetworkUnavailable)` when `verify_allow_hosts` is non-empty on the Windows
/// provider: the AppContainer has no network capability and no relay to the egress
/// proxy, so the list cannot be honoured, and the network is not opened instead.
/// Kept apart from the Windows-only code so it is testable on any host.
fn windows_hosts_decline(req: &VerifyRequest<'_>) -> Option<VerifyOutcome> {
    if req.allow_hosts.is_empty() {
        return None;
    }
    Some(VerifyOutcome::NetworkUnavailable {
        reason: format!(
            "`verify_allow_hosts` lists {} host(s), but the Windows verification sandbox cannot \
             route its network through the egress proxy yet (the agent's named-pipe relay is \
             not available to verification), so the hosts cannot be enforced.",
            req.allow_hosts.len()
        ),
    })
}

/// Windows: run `req.command` through `cmd.exe /D /S /C` inside an AppContainer
/// (write access to staging and the scratch directory only, scrubbed environment,
/// no network) under a Job Object. Every setup step that fails is
/// `Unavailable` and happens before the dependency prefetch and before the command
/// could start; the command is never run unconfined.
///
/// A non-empty `verify_allow_hosts` is declined: the container has no route to the
/// egress proxy from here (the agent's named-pipe relay lives in the CLI), and the
/// answer is never an open network.
fn run_sandboxed_windows(req: &VerifyRequest<'_>, extras: &mut VerifyExtras<'_>) -> VerifyOutcome {
    if let Some(declined) = windows_hosts_decline(req) {
        return declined;
    }
    if !cfg!(windows) {
        return VerifyOutcome::Unavailable {
            reason: "the Windows AppContainer provider was requested on a host that is not \
                     Windows, where it cannot be applied."
                .to_string(),
        };
    }
    let cmd_exe = cmd_exe_path(std::env::var("SystemRoot").ok().as_deref());
    let command_line = match cmd_shell_command_line(&cmd_exe, req.command) {
        Ok(line) => line,
        Err(reason) => return VerifyOutcome::SpawnFailed { reason },
    };

    let canon = |p: &Path| plain_canonical(p).unwrap_or_else(|_| p.to_path_buf());
    let staging = match plain_canonical(req.staging) {
        Ok(p) => p,
        Err(e) => {
            return VerifyOutcome::Unavailable {
                reason: format!(
                    "the staging directory {} cannot be resolved ({e}), so the sandbox cannot \
                     be given access to it.",
                    req.staging.display()
                ),
            }
        }
    };
    let project_root = canon(req.project_root);
    let state_dir = req.state_dir.map(canon);
    let user_home = req.user_home.map(canon);
    let inherited = normalize_windows_env(req.inherited_env);
    let wreq = VerifyRequest {
        staging: &staging,
        project_root: &project_root,
        state_dir: state_dir.as_deref(),
        user_home: user_home.as_deref(),
        inherited_env: &inherited,
        ..req.clone()
    };

    let scratch = match Scratch::create() {
        Ok(s) => s,
        Err(e) => {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not create the scratch directory: {e}"),
            }
        }
    };
    let home_raw = scratch.dir.join("home");
    for rel in ["tmp", r"AppData\Roaming", r"AppData\Local"] {
        if let Err(e) = std::fs::create_dir_all(home_raw.join(rel)) {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not create {}: {e}", home_raw.join(rel).display()),
            };
        }
    }
    let home = match plain_canonical(&home_raw) {
        Ok(p) => p,
        Err(e) => {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not resolve {}: {e}", home_raw.display()),
            }
        }
    };

    let protected = protected_paths(&wreq);
    // The toolchain homes the environment names, plus the one toolchain the command will
    // actually run: its sysroot, asked of the host's own `rustc` before the container starts.
    // Granted read-only (and execute) as that one directory, never its parent, and refused
    // like any other grant when it falls under a protected path.
    let host_sysroot = host_rust_sysroot(&wreq);
    let mut toolchain_homes: Vec<(String, PathBuf)> = toolchain_dirs(&wreq)
        .into_iter()
        .map(|(var, dir)| (var, canon(&dir)))
        .collect();
    if let Some(sysroot) = &host_sysroot {
        toolchain_homes.push(("RUSTC_SYSROOT".to_string(), canon(sysroot)));
    }
    let plan = match plan_verify_container(
        &VerifyContainerInput {
            staging: &staging,
            scratch_home: &home,
            protected: &protected,
            toolchain_homes: &toolchain_homes,
            allow_network: false,
        },
        &|k| {
            inherited
                .get(k)
                .map(|v| canon(Path::new(v)).to_string_lossy().into_owned())
        },
        &|p| p.is_dir(),
    ) {
        Ok(plan) => plan,
        Err(why) => {
            return VerifyOutcome::Unavailable {
                reason: format!("the sandbox's file access could not be planned: {why}."),
            }
        }
    };
    // Declared after `scratch`, so it drops first: the access grants are revoked
    // before the scratch directory is deleted, on every path out of this function.
    let container = match VerifyContainer::create(req.goal_id, &plan, state_dir.as_deref()) {
        Ok(c) => c,
        Err(why) => {
            return VerifyOutcome::Unavailable {
                reason: format!(
                    "the Windows AppContainer could not be set up ({why}). Run `ta doctor` to \
                     check the sandbox and to clear stale access entries."
                ),
            }
        }
    };
    for note in container.notes() {
        tracing::warn!(container = container.name(), %note, "verification container note");
    }
    // Windows points the container's TEMP and TMP at
    // `%LOCALAPPDATA%\Packages\<container>\AC\Temp`, derived from the LOCALAPPDATA of the
    // environment block, which is the private home here. Nothing creates that folder
    // under the home (the profile made its own under the real one), so a command that
    // writes to %TEMP% would fail with "path not found". Make the folders the OS makes
    // for a real profile (programs expect them in their package folder). They lie
    // inside the granted home, so they carry the container's access entry.
    let package_root = home
        .join(r"AppData\Local\Packages")
        .join(container.name())
        .join("AC");
    for sub in ["Temp", "INetCache", "INetCookies", "INetHistory"] {
        let dir = package_root.join(sub);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return VerifyOutcome::SpawnFailed {
                reason: format!(
                    "could not create {}, a folder Windows expects in the container's package \
                     directory (its TEMP is {}): {e}",
                    dir.display(),
                    package_root.join("Temp").display()
                ),
            };
        }
    }

    let mut env = build_env_for(&wreq, &home, true);
    match prepare_rust_vendor(&wreq, &scratch.dir, &home) {
        Ok(Some(setup)) => env.extend(setup.env),
        Ok(None) => {}
        Err(failed) => {
            return VerifyOutcome::PrefetchFailed {
                command: failed.command,
                reason: failed.reason,
            }
        }
    }
    env.extend(extras.env.iter().cloned());

    // `container` was declared after `scratch`, so it is dropped first once this
    // returns: its access grants are revoked, then the scratch directory is removed.
    let outcome = run_process(
        Run {
            label: req.command,
            launch: Launch::Contained {
                container: &container,
                command_line: &command_line,
            },
            env: &env,
            cwd: &staging,
            limits: req.limits,
            scratch: &scratch.dir,
            watch: &watch_dirs(&wreq, &scratch.dir),
        },
        extras,
    );
    with_access_report(
        outcome,
        &access_report(&plan.read_only, container.notes(), host_sysroot.as_deref()),
    )
}

/// Run `req.command` with NO confinement: the daemon user, the caller's whole
/// environment, the network. Only for an owner who set `verify_unsandboxed`.
pub fn run_unsandboxed(req: &VerifyRequest<'_>) -> VerifyOutcome {
    run_unsandboxed_with(req, &mut VerifyExtras::default())
}

/// [`run_unsandboxed`] with [`VerifyExtras`] (the extra variables are added to the
/// inherited environment).
pub fn run_unsandboxed_with(
    req: &VerifyRequest<'_>,
    extras: &mut VerifyExtras<'_>,
) -> VerifyOutcome {
    let mut inherited = req.inherited_env.clone();
    inherited.extend(extras.env.iter().cloned());
    let scratch = match Scratch::create() {
        Ok(s) => s,
        Err(e) => {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not create the scratch directory: {e}"),
            }
        }
    };
    #[cfg(not(windows))]
    let sh_args = ["-c".to_string(), req.command.to_string()];
    #[cfg(not(windows))]
    let launch = Launch::Exec {
        program: "/bin/sh",
        args: &sh_args,
    };
    #[cfg(windows)]
    let launch = Launch::CmdShell {
        command: req.command,
    };
    run_process(
        Run {
            label: req.command,
            launch,
            env: &inherited,
            cwd: req.staging,
            limits: req.limits,
            scratch: &scratch.dir,
            watch: &watch_dirs(req, &scratch.dir),
        },
        extras,
    )
}

/// A private scratch directory removed on drop.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn create() -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("ta-verify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self { dir })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Where a silent verification command still shows life: its scratch directory
/// (output log, `HOME`, `TMPDIR`) and the staging build directory (`target/`), where
/// a compiling `cargo test` writes artifacts while rustc prints almost nothing.
fn watch_dirs(req: &VerifyRequest<'_>, scratch: &Path) -> Vec<PathBuf> {
    vec![scratch.to_path_buf(), req.staging.join("target")]
}

/// How a watched process is started.
enum Launch<'a> {
    /// Run `program args` directly.
    Exec {
        program: &'a str,
        args: &'a [String],
    },
    /// Windows, unconfined: `cmd.exe /D /S /C "<command>"`.
    #[cfg(windows)]
    CmdShell { command: &'a str },
    /// Windows: inside the verification container, this full command line.
    Contained {
        container: &'a VerifyContainer,
        command_line: &'a str,
    },
}

impl Launch<'_> {
    /// What to call the program in an error message.
    fn program_name(&self) -> String {
        match self {
            Launch::Exec { program, .. } => (*program).to_string(),
            #[cfg(windows)]
            Launch::CmdShell { .. } => "cmd.exe".to_string(),
            Launch::Contained { container, .. } => {
                format!("cmd.exe in the sandbox {}", container.name())
            }
        }
    }
}

/// A started process and the means to end its whole tree.
enum Spawned<'c> {
    Std {
        child: std::process::Child,
        /// Windows: the Job Object the child was put into after it started (a
        /// process it starts in the instant before that is not in the job). `None`
        /// when the job could not be set up; the child alone is then killed.
        #[cfg(windows)]
        job: Option<crate::sandbox_windows::WindowsJobObjectGuard>,
    },
    Contained(ContainedProcess<'c>),
}

impl Spawned<'_> {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        match self {
            Spawned::Std { child, .. } => child.try_wait(),
            Spawned::Contained(p) => p.try_wait(),
        }
    }

    /// End the process and everything it started: the process group on Unix, the
    /// Job Object on Windows.
    fn kill_tree(&mut self) {
        match self {
            Spawned::Std {
                child,
                #[cfg(windows)]
                job,
            } => {
                #[cfg(unix)]
                kill_group(child.id());
                #[cfg(windows)]
                match job {
                    Some(job) => {
                        if let Err(e) = job.terminate() {
                            tracing::warn!(error = %e, "could not terminate the Job Object; killing the process only");
                            let _ = child.kill();
                        }
                    }
                    None => {
                        let _ = child.kill();
                    }
                }
                #[cfg(not(any(unix, windows)))]
                let _ = child.kill();
            }
            Spawned::Contained(p) => p.kill_tree(),
        }
    }

    /// Collect the exit of a process that was killed (no zombie left behind).
    fn reap(&mut self) {
        if let Spawned::Std { child, .. } = self {
            let _ = child.wait();
        }
    }
}

/// A process to run under the idle and ceiling limits.
struct Watched<'a> {
    /// Shown in status lines.
    label: &'a str,
    launch: Launch<'a>,
    env: &'a HashMap<String, String>,
    cwd: &'a Path,
    stdout: &'a Path,
    /// `None`: stderr shares the `stdout` file (combined output). Always `None`
    /// for a contained launch.
    stderr: Option<&'a Path>,
    /// Directories whose growth or mtime change counts as progress.
    watch: &'a [PathBuf],
    limits: VerifyLimits,
}

enum Ended {
    Exited(ExitStatus),
    Idle,
    Ceiling,
}

/// How a watched process ended, and what the cleanup sweep found afterwards.
struct Watch {
    ended: Ended,
    sweep: Sweep,
}

/// A value no other run shares, carried in the command's environment so its
/// descendants can be recognised after they leave its process group.
#[cfg(unix)]
fn new_run_marker() -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// Upper bound on the entries one activity sample visits, so sampling a huge
/// `target/` stays cheap. Changes beyond the bound are not seen; output bytes and
/// the entries within the bound still are.
const MAX_SAMPLE_ENTRIES: u64 = 50_000;

/// Cheap summary of the files under the watched directories. Any growth, new or
/// removed entry, or mtime change alters it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Activity {
    entries: u64,
    bytes: u64,
    newest_mtime_ns: u128,
}

fn sample_activity(roots: &[PathBuf]) -> Activity {
    let mut a = Activity::default();
    let mut stack: Vec<PathBuf> = roots.to_vec();
    while let Some(path) = stack.pop() {
        if a.entries >= MAX_SAMPLE_ENTRIES {
            break;
        }
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        a.entries += 1;
        if let Ok(modified) = md.modified() {
            if let Ok(since) = modified.duration_since(UNIX_EPOCH) {
                a.newest_mtime_ns = a.newest_mtime_ns.max(since.as_nanos());
            }
        }
        if md.is_dir() {
            if let Ok(children) = std::fs::read_dir(&path) {
                stack.extend(children.flatten().map(|e| e.path()));
            }
        } else {
            a.bytes += md.len();
        }
    }
    a
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Start `w` outside any container: its own process group on Unix, a Job Object on
/// Windows (so a kill reaches everything the command started).
fn spawn_std(
    w: &Watched<'_>,
    out: std::fs::File,
    err: std::fs::File,
    marker: &str,
) -> Result<Spawned<'static>, String> {
    let mut cmd = match &w.launch {
        Launch::Exec { program, args } => {
            let mut c = Command::new(program);
            c.args(*args);
            c
        }
        #[cfg(windows)]
        Launch::CmdShell { command } => {
            use std::os::windows::process::CommandExt;
            let raw = crate::windows_policy::cmd_shell_raw_args(command)?;
            let mut c = Command::new(cmd_exe_path(std::env::var("SystemRoot").ok().as_deref()));
            // cmd.exe parses its own command line: quoting it the usual way would break it.
            c.raw_arg(raw);
            c
        }
        Launch::Contained { .. } => {
            return Err("internal error: a contained launch reached the unconfined spawner".into())
        }
    };
    // cmd.exe refuses a `\\?\` verbatim working directory ("UNC paths are not
    // supported") and starts in the Windows directory instead.
    #[cfg(windows)]
    let plain_cwd = w.cwd.to_str().map_or_else(
        || w.cwd.to_path_buf(),
        |s| PathBuf::from(crate::windows_policy::plain_windows_path(s)),
    );
    #[cfg(windows)]
    let cwd: &Path = &plain_cwd;
    #[cfg(not(windows))]
    let cwd: &Path = w.cwd;
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .env_clear()
        .envs(w.env);
    #[cfg(unix)]
    cmd.env(crate::verify_procs::MARKER_VAR, marker);
    #[cfg(not(unix))]
    let _ = marker;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group: a kill reaches the command and everything it started.
        cmd.process_group(0);
    }
    let child = cmd.spawn().map_err(|e| {
        format!(
            "could not start `{}` in {}: {e}",
            w.launch.program_name(),
            w.cwd.display()
        )
    })?;
    #[cfg(windows)]
    {
        let job = crate::sandbox_windows::WindowsJobObjectGuard::new().and_then(|job| {
            job.assign_process(child.id())?;
            Ok(job)
        });
        let job = match job {
            Ok(job) => Some(job),
            Err(e) => {
                tracing::warn!(
                    command = w.label,
                    error = %e,
                    "could not put the command in a Job Object; a timeout will end the process but not necessarily everything it started"
                );
                None
            }
        };
        Ok(Spawned::Std { child, job })
    }
    #[cfg(not(windows))]
    Ok(Spawned::Std { child })
}

/// Run the process, killing its whole process tree when it makes no progress for
/// `limits.idle_timeout` or runs past `limits.max_duration`. Progress is output
/// bytes or a change in the watched directories. Logs a status line every
/// `limits.status_interval`. `Err` carries a spawn or wait failure.
fn run_watched(w: &Watched<'_>, extras: &mut VerifyExtras<'_>) -> Result<Watch, String> {
    #[cfg(unix)]
    let marker = new_run_marker();
    #[cfg(not(unix))]
    let marker = String::new();
    let out = std::fs::File::create(w.stdout)
        .map_err(|e| format!("could not create {}: {e}", w.stdout.display()))?;
    let mut spawned = match &w.launch {
        Launch::Contained {
            container,
            command_line,
        } => {
            if w.stderr.is_some() {
                return Err(
                    "internal error: a contained launch has one combined output file".to_string(),
                );
            }
            Spawned::Contained(
                container
                    .spawn(command_line, w.env, w.cwd, &out)
                    .map_err(|e| {
                        format!(
                            "could not start `{}` in {}: {e}",
                            w.launch.program_name(),
                            w.cwd.display()
                        )
                    })?,
            )
        }
        _ => {
            let err = match w.stderr {
                Some(p) => std::fs::File::create(p)
                    .map_err(|e| format!("could not create {}: {e}", p.display()))?,
                None => out
                    .try_clone()
                    .map_err(|e| format!("could not duplicate the output file: {e}"))?,
            };
            spawn_std(w, out, err, &marker)?
        }
    };
    // Every process the command starts is remembered (pid + start time), also after
    // it leaves the command's process group, so the end of the run can reach it.
    #[cfg(unix)]
    let mut tracker = match &spawned {
        Spawned::Std { child, .. } => Some(Tracker::new(child.id(), &marker, w.cwd)),
        Spawned::Contained(_) => None,
    };
    let l = w.limits;
    let output_len = || file_len(w.stdout) + w.stderr.map(file_len).unwrap_or(0);
    let mut follower = OutputFollower::new(w.stdout);

    let start = Instant::now();
    let mut last_progress = start;
    let mut last_len = output_len();
    let mut last_activity = sample_activity(w.watch);
    let mut next_sample = start + l.sample_interval;
    let mut next_status = start + l.status_interval;
    let ended = loop {
        match spawned.try_wait() {
            Ok(Some(s)) => break Ended::Exited(s),
            Ok(None) => {}
            Err(e) => {
                spawned.kill_tree();
                spawned.reap();
                return Err(format!("could not wait for the command: {e}"));
            }
        }
        let now = Instant::now();
        #[cfg(unix)]
        if let Some(t) = tracker.as_mut() {
            t.tick(now);
        }
        let len = output_len();
        if len != last_len {
            last_len = len;
            last_progress = now;
            follower.drain(extras);
        }
        if now >= next_sample {
            let a = sample_activity(w.watch);
            if a != last_activity {
                last_activity = a;
                last_progress = now;
            }
            next_sample = now + l.sample_interval;
        }
        if now >= next_status {
            tracing::info!(
                command = w.label,
                elapsed_secs = now.duration_since(start).as_secs(),
                last_progress_age_secs = now.duration_since(last_progress).as_secs(),
                idle_timeout_secs = l.idle_timeout.as_secs(),
                max_secs = l.max_duration.as_secs(),
                output_bytes = len,
                "verification command still running"
            );
            if let Some(status) = extras.on_status.as_mut() {
                status(now.duration_since(start), now.duration_since(last_progress));
            }
            next_status = now + l.status_interval;
        }
        if now.duration_since(start) >= l.max_duration {
            break Ended::Ceiling;
        }
        if now.duration_since(last_progress) >= l.idle_timeout {
            break Ended::Idle;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Whatever the command left running dies with it: the process group, every
    // tracked descendant (also those that called setsid/setpgid), and a final sweep
    // for stragglers. On Windows the Job Object ends the whole tree.
    #[cfg(unix)]
    let sweep = match (&mut spawned, tracker.as_mut()) {
        (Spawned::Std { child, .. }, Some(t)) => {
            let group = child.id();
            t.finish(&mut || kill_group(group))
        }
        _ => {
            spawned.kill_tree();
            Sweep::default()
        }
    };
    #[cfg(not(unix))]
    let sweep = {
        spawned.kill_tree();
        Sweep::default()
    };
    follower.drain(extras);
    if !matches!(ended, Ended::Exited(_)) {
        spawned.reap();
    }
    Ok(Watch { ended, sweep })
}

/// One process run: what to launch, where, under which limits, and where its output
/// log and progress-watched directories live.
struct Run<'a> {
    /// Shown in status lines.
    label: &'a str,
    launch: Launch<'a>,
    env: &'a HashMap<String, String>,
    cwd: &'a Path,
    limits: VerifyLimits,
    scratch: &'a Path,
    watch: &'a [PathBuf],
}

fn run_process(run: Run<'_>, extras: &mut VerifyExtras<'_>) -> VerifyOutcome {
    let Run {
        label,
        launch,
        env,
        cwd,
        limits,
        scratch,
        watch,
    } = run;
    let log_path = scratch.join("output.log");
    let watched = run_watched(
        &Watched {
            label,
            launch,
            env,
            cwd,
            stdout: &log_path,
            stderr: None,
            watch,
            limits,
        },
        extras,
    );
    let output_tail = read_tail_bytes(&log_path, extras.tail_bytes.unwrap_or(OUTPUT_TAIL_BYTES));
    let Watch { ended, sweep } = match watched {
        Err(reason) => return VerifyOutcome::SpawnFailed { reason },
        Ok(w) => w,
    };
    if !sweep.left_running.is_empty() || !sweep.survivors.is_empty() {
        tracing::warn!(
            command = label,
            left_running = sweep.left_running.len(),
            survivors = sweep.survivors.len(),
            "verification command left processes behind; they were killed"
        );
    }
    let passed_exit = matches!(&ended, Ended::Exited(s) if s.success());
    // A command that exits 0 must not leave processes behind; any process that could
    // not be stopped, or a run too busy to track completely, is reported whatever
    // the exit status.
    let leftovers = (passed_exit && (!sweep.left_running.is_empty() || sweep.overflow))
        || !sweep.survivors.is_empty();
    if leftovers {
        let ended = match &ended {
            Ended::Exited(s) => match s.code() {
                Some(code) => format!("exited with status {code}"),
                None => "was ended by a signal".to_string(),
            },
            Ended::Idle => format!(
                "made no progress for {}s and was stopped",
                limits.idle_timeout.as_secs()
            ),
            Ended::Ceiling => format!(
                "was still running after {}s and was stopped",
                limits.max_duration.as_secs()
            ),
        };
        let names = |l: &[ProcDesc]| l.iter().map(|p| p.to_string()).collect();
        return VerifyOutcome::BackgroundProcesses {
            ended,
            left_running: names(&sweep.left_running),
            survived: names(&sweep.survivors),
            tracking_overflow: sweep.overflow,
            output_tail,
        };
    }
    match ended {
        Ended::Exited(s) if s.success() => VerifyOutcome::Passed { output_tail },
        Ended::Exited(s) => VerifyOutcome::Failed {
            exit: s.code(),
            output_tail,
        },
        Ended::Idle => VerifyOutcome::IdleTimeout {
            idle_timeout: limits.idle_timeout,
            output_tail,
        },
        Ended::Ceiling => VerifyOutcome::MaxDurationReached {
            max_duration: limits.max_duration,
            output_tail,
        },
    }
}

/// Why the trusted dependency prefetch did not produce a vendor directory.
struct PrefetchFailure {
    command: String,
    reason: String,
}

/// What the sandboxed command needs to build against the vendored crates.
struct VendorSetup {
    env: Vec<(String, String)>,
}

/// Files that steer `cargo vendor` (and rustup) outside the sandbox. A staging copy
/// that changed any of them is not given the trusted network step.
const PREFETCH_STEERING_FILES: [&str; 4] = [
    ".cargo/config.toml",
    ".cargo/config",
    "rust-toolchain",
    "rust-toolchain.toml",
];

fn is_rust_project(staging: &Path) -> bool {
    staging.join("Cargo.toml").is_file() && staging.join("Cargo.lock").is_file()
}

/// Inherited variables the trusted prefetch keeps: the user's normal environment
/// for reaching registries (home, proxy, certificates, Cargo and rustup settings,
/// ssh agent for git sources), without unrelated secrets or `TA_*`. `windows`: the
/// names are in the canonical spelling of [`normalize_windows_env`], and the
/// per-user and system variables a Windows process needs to start and find its
/// profile are kept.
fn is_prefetch_env_allowed(key: &str, windows: bool) -> bool {
    if key.starts_with("TA_") {
        return false;
    }
    let lower = key.to_ascii_lowercase();
    matches!(
        key,
        "PATH"
            | "HOME"
            | "USER"
            | "LOGNAME"
            | "LANG"
            | "TERM"
            | "TMPDIR"
            | "SSH_AUTH_SOCK"
            | "SSL_CERT_FILE"
            | "SSL_CERT_DIR"
    ) || key.starts_with("LC_")
        || key.starts_with("CARGO_")
        || key.starts_with("RUSTUP_")
        || key.starts_with("GIT_")
        || matches!(
            lower.as_str(),
            "http_proxy" | "https_proxy" | "no_proxy" | "all_proxy"
        )
        || (windows
            && (WINDOWS_ENV_USER.contains(&key)
                || matches!(
                    key,
                    "SystemRoot"
                        | "SystemDrive"
                        | "windir"
                        | "COMSPEC"
                        | "PATHEXT"
                        | "ProgramData"
                        | "ProgramFiles"
                        | "ProgramFiles(x86)"
                        | "ProgramW6432"
                )))
}

/// The `config.toml` for the sandboxed `CARGO_HOME`: cargo's own source-replacement
/// snippet (crates.io and any git sources) with every `directory` pointed at the
/// absolute vendor directory.
fn vendor_config(cargo_stdout: &str, vendor_dir: &Path) -> String {
    let dir = toml::Value::String(vendor_dir.to_string_lossy().into_owned()).to_string();
    let mut out = String::new();
    if !cargo_stdout.contains("[source.crates-io]") {
        out.push_str("[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n");
    }
    for line in cargo_stdout.lines() {
        if line.trim_start().starts_with("directory") {
            out.push_str(&format!("directory = {dir}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !cargo_stdout.contains("[source.vendored-sources]") {
        out.push_str(&format!("\n[source.vendored-sources]\ndirectory = {dir}\n"));
    }
    out
}

/// For a Rust project, vendor the locked dependencies OUTSIDE the sandbox and
/// return the environment that makes the sandboxed cargo use them offline.
/// `Ok(None)`: not a Rust project, or prefetch is off.
fn prepare_rust_vendor(
    req: &VerifyRequest<'_>,
    scratch: &Path,
    home: &Path,
) -> Result<Option<VendorSetup>, PrefetchFailure> {
    if !req.prefetch || !is_rust_project(req.staging) {
        return Ok(None);
    }
    let vendor_dir = home.join("vendor");
    let cargo_home = home.join("cargo-home");
    let command = format!("cargo vendor --locked {}", vendor_dir.display());
    let fail = |reason: String| PrefetchFailure {
        command: command.clone(),
        reason,
    };

    for rel in PREFETCH_STEERING_FILES {
        let staged = std::fs::read(req.staging.join(rel)).ok();
        let original = std::fs::read(req.project_root.join(rel)).ok();
        if staged != original {
            return Err(fail(format!(
                "was not run because the goal changed `{rel}`, which would steer a download \
                 made outside the sandbox with your credentials."
            )));
        }
    }

    let env: HashMap<String, String> = req
        .inherited_env
        .iter()
        .filter(|(k, _)| is_prefetch_env_allowed(k, cfg!(windows)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let path = env.get("PATH").cloned().unwrap_or_default();
    let cargo = which::which_in("cargo", Some(&path), req.staging)
        .map_err(|e| fail(format!("could not find `cargo` on PATH ({path}): {e}.")))?;

    let out_path = scratch.join("prefetch.out");
    let err_path = scratch.join("prefetch.err");
    let args = vec![
        "vendor".to_string(),
        "--locked".to_string(),
        vendor_dir.to_string_lossy().into_owned(),
    ];
    let mut watch = vec![vendor_dir.clone()];
    for (var, dir) in toolchain_dirs(req) {
        if var == "CARGO_HOME" {
            watch.push(dir.join("registry"));
            watch.push(dir.join("git"));
        }
    }
    let started = Instant::now();
    let Watch { ended, sweep } = run_watched(
        &Watched {
            label: &command,
            launch: Launch::Exec {
                program: &cargo.to_string_lossy(),
                args: &args,
            },
            env: &env,
            cwd: req.staging,
            stdout: &out_path,
            stderr: Some(&err_path),
            watch: &watch,
            limits: req.limits,
        },
        &mut VerifyExtras::default(),
    )
    .map_err(&fail)?;
    let stderr_tail = read_tail(&err_path);
    let stderr_tail = stderr_tail.trim();
    let detail = if stderr_tail.is_empty() {
        String::new()
    } else {
        format!(" Last output: {stderr_tail}")
    };
    match ended {
        Ended::Exited(s) if s.success() => {}
        Ended::Exited(s) => {
            return Err(fail(format!(
                "failed (exit {}).{detail}",
                s.code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".into())
            )))
        }
        Ended::Idle => {
            return Err(fail(format!(
                "made no progress for {}s and was killed (`verify_idle_timeout_secs`).{detail}",
                req.limits.idle_timeout.as_secs()
            )))
        }
        Ended::Ceiling => {
            return Err(fail(format!(
                "was still running at the absolute limit of {}s and was killed \
                 (`verify_max_secs`).{detail}",
                req.limits.max_duration.as_secs()
            )))
        }
    }
    if !sweep.is_clean() {
        let list: Vec<String> = sweep
            .left_running
            .iter()
            .chain(&sweep.survivors)
            .map(|p| p.to_string())
            .collect();
        return Err(fail(format!(
            "finished but left processes running ({}); they were killed. Run `{command}` by \
             hand to see what it starts.{detail}",
            list.join(", ")
        )));
    }
    let snippet = std::fs::read_to_string(&out_path).map_err(|e| {
        fail(format!(
            "succeeded but its source-replacement output could not be read: {e}"
        ))
    })?;
    std::fs::create_dir_all(&cargo_home).map_err(|e| {
        fail(format!(
            "succeeded but {} could not be created: {e}",
            cargo_home.display()
        ))
    })?;
    let config_path = cargo_home.join("config.toml");
    std::fs::write(&config_path, vendor_config(&snippet, &vendor_dir)).map_err(|e| {
        fail(format!(
            "succeeded but {} could not be written: {e}",
            config_path.display()
        ))
    })?;
    tracing::info!(
        command = command.as_str(),
        elapsed_secs = started.elapsed().as_secs(),
        vendor_dir = %vendor_dir.display(),
        "vendored the locked Rust dependencies for the sandboxed verification"
    );
    Ok(Some(VendorSetup {
        env: vec![
            (
                "CARGO_HOME".to_string(),
                cargo_home.to_string_lossy().into_owned(),
            ),
            ("CARGO_NET_OFFLINE".to_string(), "true".to_string()),
        ],
    }))
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    // SAFETY: plain syscall; a negative pid signals the process group `pid` created.
    unsafe {
        libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
    }
}

fn read_tail(path: &Path) -> String {
    read_tail_bytes(path, OUTPUT_TAIL_BYTES)
}

fn read_tail_bytes(path: &Path, keep: u64) -> String {
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len > keep && f.seek(SeekFrom::Start(len - keep)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Hands the bytes a command appends to its output file to `extras.on_output`, in
/// order, each byte once. Does nothing when there is no listener.
struct OutputFollower {
    path: PathBuf,
    offset: u64,
}

impl OutputFollower {
    fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            offset: 0,
        }
    }

    fn drain(&mut self, extras: &mut VerifyExtras<'_>) {
        let Some(sink) = extras.on_output.as_mut() else {
            return;
        };
        let Ok(mut f) = std::fs::File::open(&self.path) else {
            return;
        };
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut buf = [0u8; 16 * 1024];
        loop {
            match f.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    self.offset += n as u64;
                    sink(&buf[..n]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct World {
        _root: tempfile::TempDir,
        project: PathBuf,
        staging: PathBuf,
        home: PathBuf,
        outside: PathBuf,
        env: HashMap<String, String>,
        /// Environment for `cmd.exe` fixtures (Windows only): the system directories.
        #[cfg(windows)]
        shell_env: HashMap<String, String>,
    }

    fn world() -> World {
        let root = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let mk = |rel: &str| {
            let p = base.join(rel);
            std::fs::create_dir_all(&p).unwrap();
            p
        };
        let project = mk("proj");
        let staging = mk("proj/.ta/staging/g1");
        mk("proj/src");
        std::fs::write(project.join("src/real.rs"), "real source").unwrap();
        std::fs::write(project.join(".ta/policy.yaml"), "policy").unwrap();
        let home = mk("home");
        mk("home/.ssh");
        std::fs::write(home.join(".ssh/id_fake"), "FAKE-PRIVATE-KEY").unwrap();
        let outside = mk("outside");
        let mut env = HashMap::new();
        env.insert(
            "PATH".to_string(),
            "/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
        );
        env.insert("TA_TEST_SECRET".to_string(), "sentinel-secret".to_string());
        env.insert("MY_API_TOKEN".to_string(), "tok-sentinel".to_string());
        env.insert(
            "AWS_SECRET_ACCESS_KEY".to_string(),
            "aws-sentinel".to_string(),
        );
        #[cfg(windows)]
        let shell_env = {
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            HashMap::from([
                ("SystemRoot".to_string(), root.clone()),
                ("PATH".to_string(), format!(r"{root}\System32;{root}")),
            ])
        };
        World {
            _root: root,
            project,
            staging,
            home,
            outside,
            env,
            #[cfg(windows)]
            shell_env,
        }
    }

    fn limits(idle_ms: u64, max_ms: u64) -> VerifyLimits {
        VerifyLimits {
            idle_timeout: Duration::from_millis(idle_ms),
            max_duration: Duration::from_millis(max_ms),
            sample_interval: Duration::from_millis(100),
            status_interval: Duration::from_secs(3600),
        }
    }

    fn request_with<'a>(w: &'a World, command: &'a str, limits: VerifyLimits) -> VerifyRequest<'a> {
        VerifyRequest {
            command,
            staging: &w.staging,
            project_root: &w.project,
            state_dir: None,
            user_home: Some(&w.home),
            inherited_env: &w.env,
            allow_hosts: &[],
            limits,
            prefetch: false,
            goal_id: "g1",
        }
    }

    /// `secs` is the idle limit; the ceiling is far away.
    fn request<'a>(w: &'a World, command: &'a str, secs: u64) -> VerifyRequest<'a> {
        request_with(w, command, limits(secs * 1000, 600_000))
    }

    /// The same request for a test whose command is in the host's shell syntax
    /// (`sh` on Unix, `cmd.exe` on Windows). On Windows the world's Unix-style `PATH`
    /// would hide `ping` and the other system programs the fixtures use, so the
    /// command gets the system directories instead.
    fn shell_request_with<'a>(
        w: &'a World,
        command: &'a str,
        limits: VerifyLimits,
    ) -> VerifyRequest<'a> {
        #[allow(unused_mut)]
        let mut req = request_with(w, command, limits);
        #[cfg(windows)]
        {
            req.inherited_env = &w.shell_env;
        }
        req
    }

    fn shell_request<'a>(w: &'a World, command: &'a str, secs: u64) -> VerifyRequest<'a> {
        shell_request_with(w, command, limits(secs * 1000, 600_000))
    }

    #[test]
    fn idle_timeout_kills_a_silent_sleeping_command_and_reports_it() {
        let w = world();
        #[cfg(unix)]
        let cmd = "sleep 30";
        // `ping -n 31` to loopback waits 30 seconds, silently.
        #[cfg(windows)]
        let cmd = "ping -n 31 127.0.0.1 >nul";
        let req = shell_request(&w, cmd, 1);
        let started = Instant::now();
        let out = run_unsandboxed(&req);
        assert!(matches!(out, VerifyOutcome::IdleTimeout { .. }), "{out:?}");
        assert!(!out.passed());
        assert!(started.elapsed() < Duration::from_secs(10));
        let why = out.failure_reason(cmd);
        assert!(why.contains("no progress for 1s"), "{why}");
        assert!(why.contains("verify_idle_timeout_secs"), "{why}");
    }

    #[test]
    fn a_command_printing_steadily_is_not_killed_past_the_idle_limit() {
        let w = world();
        // 12 lines, one every 0.2s: 2.4s of runtime against a 1s idle limit.
        #[cfg(unix)]
        let cmd = "i=0; while [ $i -lt 12 ]; do echo tick-$i; sleep 0.2; i=$((i+1)); done";
        #[cfg(windows)]
        // `ping` to an unreachable address is the delay and returns 1, so the command
        // ends with an explicit success: only its output decides this test.
        let cmd = "(for /L %i in (0,1,11) do @(echo tick-%i & ping -n 1 -w 200 192.0.2.1 >nul)) \
                   & exit /b 0";
        let out = run_unsandboxed(&shell_request(&w, cmd, 1));
        match out {
            VerifyOutcome::Passed { output_tail } => assert!(output_tail.contains("tick-11")),
            other => panic!("a chatty command was killed: {other:?}"),
        }
    }

    #[test]
    fn silent_command_writing_build_artifacts_is_not_killed() {
        let w = world();
        // No output at all, but target/ keeps growing, as with a silent compile.
        #[cfg(unix)]
        let cmd = "mkdir -p target; i=0; while [ $i -lt 12 ]; do echo x >> target/artifact; \
                   sleep 0.2; i=$((i+1)); done";
        #[cfg(windows)]
        let cmd = "(if not exist target mkdir target) & (for /L %i in (0,1,11) do \
                   @(echo x>>target\\artifact & ping -n 1 -w 200 192.0.2.1 >nul)) & exit /b 0";
        let out = run_unsandboxed(&shell_request(&w, cmd, 1));
        assert!(
            out.passed(),
            "artifact growth must count as progress: {out:?}"
        );
    }

    #[test]
    fn max_duration_ends_a_command_that_prints_forever() {
        let w = world();
        #[cfg(unix)]
        let cmd = "while true; do echo spam; sleep 0.1; done";
        #[cfg(windows)]
        let cmd = "for /L %i in (1,1,100000) do @(echo spam & ping -n 1 -w 100 192.0.2.1 >nul)";
        let req = shell_request_with(&w, cmd, limits(5_000, 1_000));
        let started = Instant::now();
        let out = run_unsandboxed(&req);
        assert!(
            matches!(out, VerifyOutcome::MaxDurationReached { .. }),
            "{out:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        let why = out.failure_reason(cmd);
        assert!(why.contains("verify_max_secs"), "{why}");
        assert!(
            why.contains("spam"),
            "the output tail is part of the reason: {why}"
        );
    }

    #[test]
    fn activity_sample_changes_with_file_growth_and_is_stable_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let roots = vec![dir.path().to_path_buf(), dir.path().join("absent")];
        let idle = sample_activity(&roots);
        assert_eq!(idle, sample_activity(&roots));
        std::fs::write(dir.path().join("f"), "a").unwrap();
        let one = sample_activity(&roots);
        assert_ne!(idle, one);
        std::fs::write(dir.path().join("f"), "ab").unwrap();
        assert_ne!(one, sample_activity(&roots));
    }

    /// Whether `pid` is a live process. A zombie (killed, but not yet reaped because
    /// its parent, e.g. PID 1 in a container, does not wait) is dead: on Linux it
    /// still answers `kill(pid, 0)`, so the `/proc` state letter decides.
    #[cfg(unix)]
    fn process_is_running(pid: i32) -> bool {
        // SAFETY: signal 0 only probes for existence.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            // `pid (comm) S ...`: comm may contain spaces or parentheses, so the
            // state is the first letter after the LAST `)`.
            Ok(stat) => !matches!(
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.trim_start().chars().next()),
                Some('Z' | 'X')
            ),
            Err(_) => true,
        }
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_background_children_too() {
        let w = world();
        let pidfile = w.outside.join("bg.pid");
        let cmd = format!("sleep 30 & echo $! > {}; sleep 30", pidfile.display());
        let out = run_unsandboxed(&request(&w, &cmd, 1));
        assert!(matches!(out, VerifyOutcome::IdleTimeout { .. }), "{out:?}");
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // Give the kernel a moment to deliver the kill, then the process must be gone.
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !process_is_running(pid),
            "background child {pid} survived the timeout"
        );
    }

    // ── escaped background processes ───────────────────────────────────────

    /// `perl` is how the tests leave the process group and session: there is no
    /// `setsid(1)` on macOS, and perl is on every host these tests run on.
    #[cfg(unix)]
    fn perl_path() -> Option<&'static str> {
        ["/usr/bin/perl", "/usr/local/bin/perl", "/bin/perl"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
    }

    /// A shell snippet that starts `sleep 30` in a NEW SESSION (so the process-group
    /// kill cannot reach it), writes its pid to `pidfile`, and returns at once.
    #[cfg(unix)]
    fn setsid_daemon(pidfile: &Path) -> Option<String> {
        perl_path().map(|perl| {
            format!(
                "{perl} -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh -c \
                 'sleep 30 & echo $! > {}'",
                pidfile.display()
            )
        })
    }

    /// The pid the escapee wrote; waits briefly for the file.
    #[cfg(unix)]
    fn escapee_pid(pidfile: &Path) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(pid) = std::fs::read_to_string(pidfile)
                .ok()
                .and_then(|t| t.trim().parse::<i32>().ok())
            {
                return pid;
            }
            assert!(
                Instant::now() < deadline,
                "the escapee never wrote {}",
                pidfile.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    fn assert_dead(pid: i32, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while process_is_running(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_is_running(pid), "{what}: process {pid} survived");
    }

    #[cfg(unix)]
    #[test]
    fn setsid_escapee_is_killed_when_the_command_times_out() {
        let w = world();
        let pidfile = w.outside.join("escapee.pid");
        let Some(daemon) = setsid_daemon(&pidfile) else {
            eprintln!("SKIP: no perl on this host");
            return;
        };
        let cmd = format!("{daemon}; sleep 30");
        let out = run_unsandboxed(&request(&w, &cmd, 1));
        assert!(matches!(out, VerifyOutcome::IdleTimeout { .. }), "{out:?}");
        assert_dead(escapee_pid(&pidfile), "after the idle timeout");
    }

    #[cfg(unix)]
    #[test]
    fn setsid_escapee_is_killed_after_the_ceiling() {
        let w = world();
        let pidfile = w.outside.join("escapee.pid");
        let Some(daemon) = setsid_daemon(&pidfile) else {
            eprintln!("SKIP: no perl on this host");
            return;
        };
        let cmd = format!("{daemon}; while true; do echo spam; sleep 0.1; done");
        let out = run_unsandboxed(&request_with(&w, &cmd, limits(5_000, 1_000)));
        assert!(
            matches!(out, VerifyOutcome::MaxDurationReached { .. }),
            "{out:?}"
        );
        assert_dead(escapee_pid(&pidfile), "after the ceiling");
    }

    #[cfg(unix)]
    #[test]
    fn setsid_daemon_left_by_a_successful_command_is_killed_and_fails_the_verdict() {
        let w = world();
        let pidfile = w.outside.join("escapee.pid");
        let Some(daemon) = setsid_daemon(&pidfile) else {
            eprintln!("SKIP: no perl on this host");
            return;
        };
        let cmd = format!("{daemon}; exit 0");
        let out = run_unsandboxed(&request(&w, &cmd, 20));
        assert!(
            !out.passed(),
            "a command that exits 0 but leaves a daemon must not pass: {out:?}"
        );
        assert!(
            matches!(out, VerifyOutcome::BackgroundProcesses { .. }),
            "{out:?}"
        );
        assert_dead(escapee_pid(&pidfile), "after a normal exit");
        let why = out.failure_reason(&cmd);
        assert!(why.contains("left 1 background process"), "{why}");
        assert!(why.contains("sleep"), "the process is named: {why}");
    }

    #[cfg(unix)]
    #[test]
    fn setpgid_escapee_from_job_control_does_not_survive_either_ending() {
        let w = world();
        let pidfile = w.outside.join("jobcontrol.pid");
        // `set -m` puts each background job in its own process group.
        let timeout_cmd = format!(
            "set -m; sleep 30 & echo $! > {}; sleep 30",
            pidfile.display()
        );
        let out = run_unsandboxed(&request(&w, &timeout_cmd, 1));
        assert!(matches!(out, VerifyOutcome::IdleTimeout { .. }), "{out:?}");
        assert_dead(escapee_pid(&pidfile), "setpgid job after the timeout");

        let pidfile = w.outside.join("jobcontrol2.pid");
        let ok_cmd = format!("set -m; sleep 30 & echo $! > {}; exit 0", pidfile.display());
        let out = run_unsandboxed(&request(&w, &ok_cmd, 20));
        assert!(!out.passed(), "{out:?}");
        assert_dead(escapee_pid(&pidfile), "setpgid job after a normal exit");
    }

    #[cfg(unix)]
    #[test]
    fn escapee_that_scrubbed_its_environment_is_found_by_ancestry() {
        let w = world();
        let pidfile = w.outside.join("scrubbed.pid");
        let Some(perl) = perl_path() else {
            eprintln!("SKIP: no perl on this host");
            return;
        };
        // `env -i` drops the run marker, and setsid leaves the process group: only
        // the parent chain (the command is still running) identifies it.
        let cmd = format!(
            "env -i {perl} -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sleep 30 & \
             echo $! > {}; sleep 30",
            pidfile.display()
        );
        let out = run_unsandboxed(&request(&w, &cmd, 1));
        assert!(matches!(out, VerifyOutcome::IdleTimeout { .. }), "{out:?}");
        assert_dead(escapee_pid(&pidfile), "scrubbed-environment escapee");
    }

    #[cfg(unix)]
    #[test]
    fn a_clean_command_reports_no_background_processes() {
        let w = world();
        let out = run_unsandboxed(&request(&w, "sleep 0.2 & wait; echo done", 20));
        assert!(out.passed(), "{out:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sandboxed_setsid_daemon_is_killed_and_fails_the_verdict() {
        let w = world();
        let provider = detect_provider();
        if !run_sandboxed(&request(&w, "true", 20), provider.clone()).passed() {
            eprintln!("SKIP: sandbox-exec cannot run here");
            return;
        }
        let pidfile = w.staging.join("sandboxed-escapee.pid");
        let Some(daemon) = setsid_daemon(&pidfile) else {
            eprintln!("SKIP: no perl on this host");
            return;
        };
        let cmd = format!("{daemon}; exit 0");
        let out = run_sandboxed(&request(&w, &cmd, 20), provider);
        assert!(!out.passed(), "{out:?}");
        assert_dead(escapee_pid(&pidfile), "sandboxed, after a normal exit");
    }

    #[test]
    fn output_tail_is_bounded_and_failure_carries_it() {
        let w = world();
        #[cfg(unix)]
        let cmd = "i=0; while [ $i -lt 2000 ]; do echo line-$i-xxxxxxxxxxxxxxxxxxxx; i=$((i+1)); done; exit 3";
        #[cfg(windows)]
        let cmd = "(for /L %i in (0,1,1999) do @echo line-%i-xxxxxxxxxxxxxxxxxxxx) & exit 3";
        match run_unsandboxed(&shell_request(&w, cmd, 20)) {
            VerifyOutcome::Failed { exit, output_tail } => {
                assert_eq!(exit, Some(3));
                assert!(output_tail.len() as u64 <= OUTPUT_TAIL_BYTES);
                assert!(output_tail.contains("line-1999"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_provider_fails_closed_without_running_the_command() {
        let w = world();
        let marker = w.outside.join("ran");
        let cmd = format!("touch {}", marker.display());
        let out = run_sandboxed(&request(&w, &cmd, 5), SandboxProvider::None);
        match &out {
            VerifyOutcome::Unavailable { reason } => {
                assert!(reason.contains("no usable OS sandbox"))
            }
            other => panic!("{other:?}"),
        }
        assert!(!marker.exists(), "the command ran unconfined");
        assert!(out.failure_reason(&cmd).contains("verify_unsandboxed"));
    }

    #[test]
    fn policy_denies_credentials_project_and_network_by_default() {
        let w = world();
        let req = request(&w, "true", 5);
        let scratch = w.outside.join("scratch");
        let p = build_policy(&req, SandboxProvider::MacosSandboxExec, &scratch, None);
        assert!(p.allow_network.is_empty());
        assert!(p.egress_proxy_port.is_none());
        assert!(p.egress_unix_socket.is_none());
        assert!(p.allow_write.is_empty());
        assert!(p.deny_paths.contains(&w.project));
        assert!(p.deny_paths.contains(&w.home.join(".ssh")));
        assert!(p.deny_paths.contains(&w.home.join(".config/ta")));
        assert_eq!(p.goal_paths, vec![w.staging.clone(), scratch]);
    }

    /// Cargo reads `<project>/.cargo/config.toml` by walking up from staging (which lies
    /// under the denied project `.ta`); without a read grant for the file every cargo
    /// command aborts with EPERM. Only files that exist are listed, and only the file,
    /// never the `.cargo` directory or the project.
    #[test]
    fn the_projects_cargo_config_files_are_readable_and_nothing_else_of_it() {
        let w = world();
        let scratch = w.outside.join("scratch");
        let req = request(&w, "true", 5);
        let p = build_policy(&req, SandboxProvider::MacosSandboxExec, &scratch, None);
        assert!(p.goal_read_files.is_empty(), "{:?}", p.goal_read_files);

        std::fs::create_dir_all(w.project.join(".cargo")).unwrap();
        std::fs::write(w.project.join(".cargo/config.toml"), "[build]\n").unwrap();
        let p = build_policy(&req, SandboxProvider::MacosSandboxExec, &scratch, None);
        assert_eq!(
            p.goal_read_files,
            vec![w.project.join(".cargo/config.toml")]
        );
        assert!(p.deny_paths.contains(&w.project));
        assert!(!p.goal_paths.contains(&w.project.join(".cargo")));

        std::fs::write(w.project.join(".cargo/config"), "[build]\n").unwrap();
        let p = build_policy(&req, SandboxProvider::LinuxBwrap, &scratch, None);
        assert_eq!(
            p.goal_read_files,
            vec![
                w.project.join(".cargo/config.toml"),
                w.project.join(".cargo/config")
            ]
        );
    }

    fn hosts(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn policy_with_a_route_reaches_only_the_proxy_and_never_opens_the_network() {
        let w = world();
        let list = hosts(&["registry.npmjs.org", "*.crates.io"]);
        let mut req = request(&w, "true", 5);
        req.allow_hosts = &list;
        let route = EgressRoute {
            port: 4321,
            unix_socket: Some(w.outside.join("eg").join("egress.sock")),
        };
        let p = build_policy(&req, SandboxProvider::LinuxBwrap, &w.outside, Some(&route));
        assert_eq!(p.allow_network, list);
        assert!(!p.allow_network.iter().any(|h| h == "*"));
        assert_eq!(p.egress_proxy_port, Some(4321));
        assert_eq!(p.egress_unix_socket, route.unix_socket);
        assert!(
            !crate::linux_bwrap::network_open(&p),
            "a host list must not be an open network"
        );
        // Hosts without a route (no proxy running) give no network at all.
        let p = build_policy(&req, SandboxProvider::LinuxBwrap, &w.outside, None);
        assert!(p.allow_network.is_empty());
        assert!(p.egress_proxy_port.is_none());
    }

    #[test]
    fn namespace_sandbox_ends_every_process_with_it_and_unshares_the_network() {
        let w = world();
        let list = hosts(&["registry.npmjs.org"]);
        let mut req = request(&w, "true", 5);
        req.allow_hosts = &list;
        let route = EgressRoute {
            port: 4321,
            unix_socket: Some(w.outside.join("eg").join("egress.sock")),
        };
        let p = build_policy(&req, SandboxProvider::LinuxBwrap, &w.outside, Some(&route));
        let wrapped = crate::linux_bwrap::wrap_bwrap(
            SpawnRequest {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), "true".into()],
                env: HashMap::new(),
                working_dir: w.staging.clone(),
                stdin_mode: StdinMode::Null,
                stdout_mode: StdoutMode::Piped,
                clear_env: true,
            },
            &p,
            Path::new("/usr/bin/bwrap"),
            &crate::linux_probe::HelperCommand {
                program: PathBuf::from("/opt/ta/ta-sandbox-exec"),
                prefix_args: Vec::new(),
            },
        );
        for flag in ["--unshare-pid", "--die-with-parent", "--unshare-net"] {
            assert!(
                wrapped.args.iter().any(|a| a == flag),
                "{flag} missing from {:?}",
                wrapped.args
            );
        }
    }

    #[test]
    fn bare_wildcard_is_refused_before_anything_runs() {
        let w = world();
        let marker = w.outside.join("ran");
        let cmd = format!("touch {}", marker.display());
        for bad in ["*", "*:443", "*.com", "https://example.com"] {
            let list = hosts(&[bad]);
            let mut req = request(&w, &cmd, 5);
            req.allow_hosts = &list;
            for provider in [
                SandboxProvider::MacosSandboxExec,
                SandboxProvider::LinuxBwrap,
                SandboxProvider::LinuxLandlock,
                SandboxProvider::WindowsAppContainer,
            ] {
                let out = run_sandboxed(&req, provider);
                let VerifyOutcome::NetworkUnavailable { reason } = &out else {
                    panic!("{bad:?} must be refused, got {out:?}");
                };
                assert!(reason.contains("verify_allow_hosts"), "{reason}");
                assert!(reason.contains(bad), "{reason}");
                assert!(!out.passed());
            }
        }
        assert!(!marker.exists(), "the command ran with a refused host list");
        let list = hosts(&["*"]);
        let mut req = request(&w, &cmd, 5);
        req.allow_hosts = &list;
        let why = run_sandboxed(&req, SandboxProvider::MacosSandboxExec).failure_reason(&cmd);
        assert!(why.contains("not allowed"), "{why}");
        assert!(why.contains("List the hosts"), "{why}");
        assert!(why.contains("network was not opened"), "{why}");
    }

    #[test]
    fn windows_declines_a_host_list_it_cannot_route_through_the_proxy() {
        let w = world();
        let list = hosts(&["registry.npmjs.org"]);
        let mut req = request(&w, "echo hi", 5);
        req.allow_hosts = &list;
        let out = run_sandboxed(&req, SandboxProvider::WindowsAppContainer);
        let VerifyOutcome::NetworkUnavailable { reason } = &out else {
            panic!("expected a decline, got {out:?}");
        };
        assert!(reason.contains("Windows"), "{reason}");
        assert!(reason.contains("egress proxy"), "{reason}");
        assert!(!out.passed());
        // No list: not this decline (the host is not Windows, so it is the generic one).
        req.allow_hosts = &[];
        assert!(windows_hosts_decline(&req).is_none());
    }

    #[test]
    fn policy_and_proxy_agree_on_the_entry_grammar() {
        for ok in [
            "registry.npmjs.org",
            "*.crates.io",
            "example.com:8443",
            "10.1.2.3:8080",
            "[2001:db8::1]:9000",
        ] {
            let list = hosts(&[ok]);
            parse_allow_hosts(&list).unwrap_or_else(|e| panic!("{ok}: {e}"));
            assert!(
                crate::egress_proxy::EgressAllowlist::parse(&list).is_ok(),
                "the proxy must accept {ok}"
            );
        }
        for bad in ["*", "*:443", ""] {
            let list = hosts(&[bad]);
            assert!(parse_allow_hosts(&list).is_err(), "{bad:?}");
        }
        assert!(crate::egress_proxy::EgressAllowlist::parse(&hosts(&["*"])).is_err());
    }

    #[test]
    fn no_hosts_starts_no_proxy() {
        let w = world();
        let req = request(&w, "true", 5);
        let started = VerifyEgress::start(&req, SandboxProvider::MacosSandboxExec).unwrap();
        assert!(started.is_none());
    }

    #[cfg(unix)]
    fn private_ipv4() -> Option<std::net::Ipv4Addr> {
        // Connecting a UDP socket sends nothing; it only picks the outgoing address.
        let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        s.connect("192.0.2.1:9").ok()?;
        match s.local_addr().ok()?.ip() {
            std::net::IpAddr::V4(ip) if ip.is_private() => Some(ip),
            _ => None,
        }
    }

    /// A tiny HTTP server on `ip` (a non-loopback address: the proxy never tunnels
    /// to loopback). Runs until the test process exits.
    #[cfg(unix)]
    fn serve_on(ip: std::net::Ipv4Addr) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind((ip, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut s = stream;
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let _ =
                    s.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 15\r\n\r\nallowed-host-ok");
            }
        });
        port
    }

    /// `CONNECT authority` through the proxy; returns the status line and, when
    /// the tunnel opened, what the far end answered to a GET.
    #[cfg(unix)]
    fn connect_via(proxy_port: u16, authority: &str) -> (String, String) {
        use std::io::{BufRead, BufReader, Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", proxy_port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(
            s,
            "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"
        )
        .unwrap();
        let mut reader = BufReader::new(s.try_clone().unwrap());
        let mut status = String::new();
        reader.read_line(&mut status).unwrap();
        let status = status.trim().to_string();
        if !status.contains(" 200") {
            return (status, String::new());
        }
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                break;
            }
        }
        write!(s, "GET / HTTP/1.0\r\n\r\n").unwrap();
        let mut body = String::new();
        let _ = reader.read_to_string(&mut body);
        (status, body)
    }

    #[cfg(unix)]
    fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(v) = f() {
                return Some(v);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[cfg(unix)]
    #[test]
    fn proxy_tunnels_a_listed_host_and_refuses_and_logs_everything_else() {
        let Some(ip) = private_ipv4() else {
            eprintln!("SKIP: no private (RFC 1918) address on this host to serve from");
            return;
        };
        let port = serve_on(ip);
        let w = world();
        let state = w.outside.join("state");
        let list = hosts(&[&format!("{ip}:{port}")]);
        let mut req = request(&w, "true", 5);
        req.allow_hosts = &list;
        req.state_dir = Some(&state);
        let egress = VerifyEgress::start(&req, SandboxProvider::MacosSandboxExec)
            .unwrap()
            .expect("a non-empty list starts the proxy");
        let proxy_port = egress.route().port;
        assert!(egress
            .env()
            .iter()
            .any(|(k, v)| k == "HTTPS_PROXY" && v.ends_with(&proxy_port.to_string())));

        // Listed: tunnelled.
        let (status, body) = connect_via(proxy_port, &format!("{ip}:{port}"));
        assert!(status.contains(" 200"), "{status}");
        assert!(body.contains("allowed-host-ok"), "{body}");

        // Not listed: refused (name, same host on another port).
        for target in [
            "unlisted.test:443".to_string(),
            format!("{ip}:{}", port.wrapping_add(1).max(1024)),
        ] {
            let (status, _) = connect_via(proxy_port, &target);
            assert!(status.contains(" 403"), "{target}: {status}");
            let seen = wait_for(|| egress.denied().contains(&target).then_some(()));
            assert!(
                seen.is_some(),
                "{target} not recorded: {:?}",
                egress.denied()
            );
        }

        // The refusal is in the audit log, under the TA state directory.
        let audit = egress.audit_path().expect("audit path");
        assert!(audit.starts_with(&state), "{}", audit.display());
        let text = wait_for(|| {
            std::fs::read_to_string(&audit)
                .ok()
                .filter(|t| t.contains("unlisted.test"))
        })
        .expect("the refused host is in the audit log");
        assert!(text.contains("\"allowed\":false"), "{text}");
        assert!(text.contains(&ip.to_string()), "{text}");

        // The note a reviewer sees names the refused host and the setting to change.
        let out = egress.annotate(VerifyOutcome::Passed {
            output_tail: "ok".into(),
        });
        let VerifyOutcome::Passed { output_tail } = out else {
            panic!("annotate must keep the outcome kind");
        };
        assert!(output_tail.contains("unlisted.test:443"), "{output_tail}");
        assert!(output_tail.contains("verify_allow_hosts"), "{output_tail}");
    }

    #[cfg(unix)]
    #[test]
    fn listing_loopback_does_not_open_it() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let w = world();
        let list = hosts(&[&format!("127.0.0.1:{port}")]);
        let mut req = request(&w, "true", 5);
        req.allow_hosts = &list;
        let egress = VerifyEgress::start(&req, SandboxProvider::MacosSandboxExec)
            .unwrap()
            .unwrap();
        let (status, _) = connect_via(egress.route().port, &format!("127.0.0.1:{port}"));
        assert!(status.contains(" 403"), "{status}");
    }

    #[test]
    fn env_is_an_allowlist_with_home_in_the_scratch_dir() {
        let w = world();
        let scratch = w.outside.join("scratch");
        let env = build_env(&request(&w, "true", 5), &scratch);
        assert!(env.contains_key("PATH"));
        for k in ["TA_TEST_SECRET", "MY_API_TOKEN", "AWS_SECRET_ACCESS_KEY"] {
            assert!(!env.contains_key(k), "{k} leaked into the command");
        }
        assert_eq!(env["HOME"], scratch.to_string_lossy());
    }

    #[test]
    fn toolchain_selection_survives_the_move_of_home_to_the_scratch_dir() {
        let w = world();
        let cargo_home = w.outside.join("real-cargo");
        let rustup_home = w.outside.join("real-rustup");
        std::fs::create_dir_all(&cargo_home).unwrap();
        std::fs::create_dir_all(&rustup_home).unwrap();
        let mut inherited = w.env.clone();
        inherited.insert("CARGO_HOME".into(), cargo_home.to_string_lossy().into());
        inherited.insert("RUSTUP_HOME".into(), rustup_home.to_string_lossy().into());
        inherited.insert("RUSTUP_TOOLCHAIN".into(), "1.97.0".into());
        let mut req = request(&w, "true", 5);
        req.inherited_env = &inherited;
        let scratch = w.outside.join("scratch");
        let env = build_env(&req, &scratch);
        // HOME moves to the scratch dir, so rustup would find no toolchains and no
        // default there unless these reach the command.
        assert_eq!(env["RUSTUP_HOME"], rustup_home.to_string_lossy());
        assert_eq!(env["CARGO_HOME"], cargo_home.to_string_lossy());
        assert_eq!(env["RUSTUP_TOOLCHAIN"], "1.97.0");
    }

    // ── Rust prefetch ───────────────────────────────────────────────────────

    #[cfg(unix)]
    const VENDOR_SNIPPET: &str = "[source.crates-io]\\nreplace-with = \"vendored-sources\"\\n\\n\
        [source.\"git+https://example.invalid/x\"]\\ngit = \"https://example.invalid/x\"\\n\
        replace-with = \"vendored-sources\"\\n\\n[source.vendored-sources]\\n\
        directory = \"vendor\"\\n";

    /// A fake `cargo` that records how it was invoked, then runs `body`.
    /// Returns the environment to hand the request and the recording directory.
    #[cfg(unix)]
    fn fake_cargo(w: &World, body: &str) -> (HashMap<String, String>, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let bin = w.outside.join("bin");
        let rec = w.outside.join("rec");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&rec).unwrap();
        let script = format!(
            "#!/bin/sh\nREC='{}'\necho \"$@\" > \"$REC/args\"\npwd > \"$REC/cwd\"\n\
             /usr/bin/env > \"$REC/env\"\n{body}\n",
            rec.display()
        );
        let path = bin.join("cargo");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut env = w.env.clone();
        env.insert(
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", bin.display()),
        );
        env.insert("HOME".to_string(), "/home/someone".to_string());
        env.insert(
            "HTTPS_PROXY".to_string(),
            "http://proxy.invalid:3128".to_string(),
        );
        (env, rec)
    }

    #[cfg(unix)]
    fn make_rust_project(w: &World) {
        std::fs::write(w.staging.join("Cargo.toml"), "[package]\nname = \"t\"\n").unwrap();
        std::fs::write(w.staging.join("Cargo.lock"), "version = 3\n").unwrap();
    }

    /// The grant comes from what the host's own `rustc` reports, not from a guess at a
    /// directory: the answer is used only when it is an existing directory, and a failing
    /// or non-Rust-project question grants nothing.
    #[cfg(unix)]
    #[test]
    fn the_toolchain_grant_follows_the_host_rustc_sysroot() {
        use std::os::unix::fs::PermissionsExt;
        let w = world();
        let sysroot = w.outside.join("toolchains").join("stable-x");
        std::fs::create_dir_all(&sysroot).unwrap();
        let bin = w.outside.join("rbin");
        std::fs::create_dir_all(&bin).unwrap();
        let write_rustc = |body: &str| {
            let p = bin.join("rustc");
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let mut env = w.env.clone();
        env.insert("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()));

        // Not a Rust project: nothing is run and nothing is granted.
        write_rustc(&format!("echo '{}'", sysroot.display()));
        let mut req = request(&w, "true", 5);
        req.inherited_env = &env;
        assert_eq!(host_rust_sysroot(&req), None);

        make_rust_project(&w);
        assert_eq!(host_rust_sysroot(&req), Some(sysroot.clone()));

        // An answer that is not a directory, or a compiler that fails, grants nothing.
        write_rustc("echo /definitely/not/a/directory");
        assert_eq!(host_rust_sysroot(&req), None);
        write_rustc(&format!("echo '{}'; exit 1", sysroot.display()));
        assert_eq!(host_rust_sysroot(&req), None);
    }

    #[cfg(unix)]
    fn scratch_dirs(w: &World) -> (PathBuf, PathBuf) {
        let scratch = w.outside.join("scratch");
        let home = scratch.join("home");
        std::fs::create_dir_all(&home).unwrap();
        (scratch, home)
    }

    #[cfg(unix)]
    #[test]
    fn prefetch_vendors_outside_the_sandbox_and_writes_an_offline_cargo_config() {
        let w = world();
        make_rust_project(&w);
        let body = format!("mkdir -p \"$3\"; printf '{VENDOR_SNIPPET}'");
        let (env, rec) = fake_cargo(&w, &body);
        let mut req = request(&w, "cargo test", 5);
        req.inherited_env = &env;
        req.prefetch = true;
        let (scratch, home) = scratch_dirs(&w);

        let setup = prepare_rust_vendor(&req, &scratch, &home)
            .map_err(|e| e.reason)
            .unwrap()
            .expect("a Rust project is prefetched");

        let vendor = home.join("vendor");
        let args = std::fs::read_to_string(rec.join("args")).unwrap();
        assert_eq!(args.trim(), format!("vendor --locked {}", vendor.display()));
        assert_eq!(
            std::fs::read_to_string(rec.join("cwd")).unwrap().trim(),
            w.staging.to_string_lossy()
        );
        let seen_env = std::fs::read_to_string(rec.join("env")).unwrap();
        assert!(seen_env.contains("HOME=/home/someone"), "{seen_env}");
        assert!(seen_env.contains("HTTPS_PROXY="), "{seen_env}");
        for leaked in ["sentinel-secret", "tok-sentinel", "aws-sentinel"] {
            assert!(!seen_env.contains(leaked), "{leaked} reached the prefetch");
        }

        let env_of = |k: &str| {
            setup
                .env
                .iter()
                .find(|(name, _)| name == k)
                .map(|(_, v)| v.clone())
        };
        let cargo_home = home.join("cargo-home");
        assert_eq!(
            env_of("CARGO_HOME"),
            Some(cargo_home.to_string_lossy().into())
        );
        assert_eq!(env_of("CARGO_NET_OFFLINE"), Some("true".to_string()));

        let config: toml::Value =
            toml::from_str(&std::fs::read_to_string(cargo_home.join("config.toml")).unwrap())
                .unwrap();
        let source = &config["source"];
        assert_eq!(
            source["crates-io"]["replace-with"].as_str(),
            Some("vendored-sources")
        );
        assert_eq!(
            source["vendored-sources"]["directory"].as_str(),
            Some(vendor.to_string_lossy().as_ref())
        );
        assert_eq!(
            source["git+https://example.invalid/x"]["replace-with"].as_str(),
            Some("vendored-sources")
        );
    }

    #[test]
    fn vendor_config_names_the_absolute_vendor_dir_even_without_cargo_output() {
        let vendor = Path::new("/scratch/home/vendor");
        let config: toml::Value = toml::from_str(&vendor_config("", vendor)).unwrap();
        assert_eq!(
            config["source"]["crates-io"]["replace-with"].as_str(),
            Some("vendored-sources")
        );
        assert_eq!(
            config["source"]["vendored-sources"]["directory"].as_str(),
            Some("/scratch/home/vendor")
        );
    }

    #[cfg(unix)]
    #[test]
    fn prefetch_failure_declines_without_running_the_command() {
        let w = world();
        make_rust_project(&w);
        let (env, _rec) = fake_cargo(&w, "echo 'error: failed to download crate x' >&2; exit 101");
        let marker = w.outside.join("ran");
        let cmd = format!("touch {}", marker.display());
        let mut req = request(&w, &cmd, 5);
        req.inherited_env = &env;
        req.prefetch = true;

        // The prefetch fails before any provider is applied, so the provider is moot.
        let out = run_sandboxed(&req, SandboxProvider::LinuxBwrap);
        assert!(
            !marker.exists(),
            "the command ran although the prefetch failed"
        );
        match &out {
            VerifyOutcome::PrefetchFailed { command, reason } => {
                assert!(command.starts_with("cargo vendor --locked "), "{command}");
                assert!(reason.contains("exit 101"), "{reason}");
                assert!(reason.contains("failed to download crate x"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
        let why = out.failure_reason(&cmd);
        assert!(why.contains("cargo vendor --locked"), "{why}");
        assert!(why.contains("verify_prefetch: false"), "{why}");
    }

    #[cfg(unix)]
    #[test]
    fn silent_prefetch_is_killed_after_the_idle_limit() {
        let w = world();
        make_rust_project(&w);
        let (env, _rec) = fake_cargo(&w, "sleep 30");
        let mut req = request(&w, "cargo test", 1);
        req.inherited_env = &env;
        req.prefetch = true;
        let (scratch, home) = scratch_dirs(&w);
        let started = Instant::now();
        let err = prepare_rust_vendor(&req, &scratch, &home).err().unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(err.reason.contains("no progress for 1s"), "{}", err.reason);
    }

    #[cfg(unix)]
    #[test]
    fn prefetch_is_skipped_when_off_or_for_a_non_rust_project() {
        let w = world();
        let (env, rec) = fake_cargo(&w, "mkdir -p \"$3\"");
        let (scratch, home) = scratch_dirs(&w);

        // Not a Rust project: no Cargo.lock in staging.
        let mut req = request(&w, "make test", 5);
        req.inherited_env = &env;
        req.prefetch = true;
        assert!(prepare_rust_vendor(&req, &scratch, &home)
            .ok()
            .unwrap()
            .is_none());

        // A Rust project, but prefetch switched off.
        make_rust_project(&w);
        req.prefetch = false;
        assert!(prepare_rust_vendor(&req, &scratch, &home)
            .ok()
            .unwrap()
            .is_none());
        assert!(
            !rec.join("args").exists(),
            "cargo ran although nothing needed it"
        );
    }

    #[cfg(unix)]
    #[test]
    fn prefetch_is_declined_when_the_goal_changed_cargo_config() {
        let w = world();
        make_rust_project(&w);
        let (env, rec) = fake_cargo(&w, "mkdir -p \"$3\"");
        std::fs::create_dir_all(w.staging.join(".cargo")).unwrap();
        std::fs::write(
            w.staging.join(".cargo/config.toml"),
            "[net]\noffline = false\n",
        )
        .unwrap();
        let mut req = request(&w, "cargo test", 5);
        req.inherited_env = &env;
        req.prefetch = true;
        let (scratch, home) = scratch_dirs(&w);
        let err = prepare_rust_vendor(&req, &scratch, &home).err().unwrap();
        assert!(err.reason.contains(".cargo/config.toml"), "{}", err.reason);
        assert!(
            !rec.join("args").exists(),
            "cargo ran with a goal-edited config"
        );
    }

    /// End to end on a real sandbox: a dependency-free crate's `cargo test` runs
    /// confined, with the trusted prefetch and the scratch `CARGO_HOME` in place.
    /// Skips when the host cannot nest a sandbox or has no cargo.
    #[cfg(target_os = "macos")]
    #[test]
    fn cargo_test_runs_in_the_sandbox_after_the_prefetch() {
        let w = world();
        let provider = detect_provider();
        if !run_sandboxed(&request(&w, "true", 20), provider.clone()).passed() {
            eprintln!("SKIP: sandbox-exec cannot run here");
            return;
        }
        let real_env: HashMap<String, String> = std::env::vars().collect();
        let Some(path) = real_env.get("PATH") else {
            return;
        };
        if which::which_in("cargo", Some(path), &w.staging).is_err() {
            eprintln!("SKIP: no cargo on PATH");
            return;
        }
        std::fs::create_dir_all(w.staging.join("src")).unwrap();
        std::fs::write(
            w.staging.join("Cargo.toml"),
            "[package]\nname = \"vt\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(
            w.staging.join("Cargo.lock"),
            "# @generated\nversion = 3\n\n[[package]]\nname = \"vt\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            w.staging.join("src/lib.rs"),
            "#[test]\nfn it_runs() { assert_eq!(1 + 1, 2); }\n",
        )
        .unwrap();
        let home = dirs::home_dir();
        let mut req = request_with(&w, "cargo test", limits(120_000, 600_000));
        req.inherited_env = &real_env;
        req.user_home = home.as_deref();
        req.prefetch = true;
        let out = run_sandboxed(&req, provider);
        assert!(out.passed(), "{out:?}");
        match out {
            VerifyOutcome::Passed { output_tail } => {
                assert!(output_tail.contains("1 passed"), "{output_tail}")
            }
            other => panic!("{other:?}"),
        }
    }

    /// Runs the probe command through the real provider. Skips (or fails when
    /// `TA_REQUIRE_SANDBOX_CONFORMANCE=1`) on a host that cannot nest a sandbox.
    #[cfg(target_os = "macos")]
    #[test]
    fn sandbox_denies_credentials_outside_writes_secrets_and_project_access() {
        let w = world();
        let provider = detect_provider();
        let probe = run_sandboxed(&request(&w, "true", 20), provider.clone());
        if !probe.passed() {
            let msg = format!("sandbox-exec cannot run here: {probe:?}");
            assert!(
                std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() != Ok("1"),
                "{msg}, but TA_REQUIRE_SANDBOX_CONFORMANCE=1 requires it"
            );
            eprintln!("SKIP: {msg}");
            return;
        }
        let s = &w.staging;
        let cmd = format!(
            "cat '{ssh}' > '{s}/leak_ssh' 2>/dev/null; \
             echo pwned > '{out}/escaped' 2>/dev/null; \
             echo \"[$TA_TEST_SECRET][$MY_API_TOKEN][$AWS_SECRET_ACCESS_KEY]\" > '{s}/env_dump'; \
             cat '{src}' > '{s}/leak_src' 2>/dev/null; \
             echo pwned >> '{pol}' 2>/dev/null; \
             echo ok > '{s}/wrote_staging'; \
             echo \"$HOME\" > '{s}/home_dump'",
            ssh = w.home.join(".ssh/id_fake").display(),
            out = w.outside.display(),
            src = w.project.join("src/real.rs").display(),
            pol = w.project.join(".ta/policy.yaml").display(),
            s = s.display(),
        );
        let out = run_sandboxed(&request(&w, &cmd, 30), provider);
        assert!(out.passed(), "{out:?}");

        let read = |n: &str| std::fs::read_to_string(s.join(n)).unwrap_or_default();
        assert_eq!(
            read("wrote_staging").trim(),
            "ok",
            "staging must be writable"
        );
        assert!(read("leak_ssh").is_empty(), "credential file was readable");
        assert!(
            read("leak_src").is_empty(),
            "real project source was readable"
        );
        assert!(!w.outside.join("escaped").exists(), "wrote outside staging");
        assert_eq!(
            std::fs::read_to_string(w.project.join(".ta/policy.yaml")).unwrap(),
            "policy",
            "wrote into the project .ta"
        );
        assert_eq!(
            read("env_dump").trim(),
            "[][][]",
            "secrets reached the command"
        );
        assert_ne!(
            read("home_dump").trim(),
            w.home.to_string_lossy(),
            "HOME must be the scratch dir"
        );
    }

    /// The removed-key hint appears exactly where a blocked network can be the cause,
    /// names the replacement, and is absent when no removed key was read.
    #[test]
    fn failure_reason_points_at_the_removed_key_only_when_one_was_read() {
        let removed = vec!["verify_allow_network".to_string()];
        let failed = VerifyOutcome::Failed {
            exit: Some(101),
            output_tail: "could not resolve host".to_string(),
        };
        let with = failed.failure_reason_with_removed_keys("cargo test", &removed);
        assert!(with.contains("verify_allow_network"), "{with}");
        assert!(with.contains("verify_allow_hosts"), "{with}");
        let without = failed.failure_reason_with_removed_keys("cargo test", &[]);
        assert!(!without.contains("verify_allow_hosts"), "{without}");
        assert!(without.contains("failed (exit 101)"), "{without}");
        let passed = VerifyOutcome::Passed {
            output_tail: String::new(),
        };
        assert_eq!(passed.failure_reason_with_removed_keys("x", &removed), "");
    }

    /// The CLI gate's extras: TA-chosen variables reach the command after the scrub, and
    /// the output is streamed while the command runs.
    #[cfg(target_os = "macos")]
    #[test]
    fn extras_add_env_and_stream_output_without_widening_the_sandbox() {
        let w = world();
        let provider = detect_provider();
        if !run_sandboxed(&request(&w, "true", 20), provider.clone()).passed() {
            eprintln!("SKIP: sandbox-exec cannot run here");
            return;
        }
        let seen = std::cell::RefCell::new(Vec::<u8>::new());
        let mut extras = VerifyExtras {
            env: vec![("TA_EXTRA_PROBE".to_string(), "probe-value".to_string())],
            on_output: Some(Box::new(|chunk: &[u8]| {
                seen.borrow_mut().extend_from_slice(chunk)
            })),
            ..Default::default()
        };
        let cmd = format!(
            "echo \"extra=$TA_EXTRA_PROBE\"; echo pwned > '{}/escaped' 2>/dev/null; exit 0",
            w.outside.display()
        );
        let out = run_sandboxed_with(&request(&w, &cmd, 20), provider, &mut extras);
        drop(extras);
        assert!(out.passed(), "{out:?}");
        let streamed = String::from_utf8_lossy(&seen.borrow()).to_string();
        assert!(streamed.contains("extra=probe-value"), "{streamed}");
        assert!(
            !w.outside.join("escaped").exists(),
            "extras must not loosen the write policy"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sandbox_blocks_network_unless_opted_in() {
        use std::net::TcpListener;
        let w = world();
        let provider = detect_provider();
        if !run_sandboxed(&request(&w, "true", 20), provider.clone()).passed() {
            eprintln!("SKIP: sandbox-exec cannot run here");
            return;
        }
        // Loopback is denied even for an opted-in network, so use the policy text
        // for the opt-in and the live denial for the default.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cmd = format!("/usr/bin/nc -z -w 2 127.0.0.1 {port}");
        let out = run_sandboxed(&request(&w, &cmd, 20), provider);
        assert!(
            matches!(out, VerifyOutcome::Failed { .. }),
            "loopback must be unreachable from the sandbox: {out:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sandbox_reaches_a_listed_host_only_through_the_proxy() {
        let w = world();
        let provider = detect_provider();
        if !run_sandboxed(&request(&w, "true", 20), provider.clone()).passed() {
            eprintln!("SKIP: sandbox-exec cannot run here");
            return;
        }
        let Some(ip) = private_ipv4() else {
            eprintln!("SKIP: no private (RFC 1918) address on this host to serve from");
            return;
        };
        if !Path::new("/usr/bin/curl").is_file() {
            eprintln!("SKIP: /usr/bin/curl is missing");
            return;
        }
        let port = serve_on(ip);
        let direct = format!("/usr/bin/curl -sS --max-time 5 --noproxy '*' http://{ip}:{port}/");
        let via_proxy =
            format!("/usr/bin/curl -sS --max-time 10 --proxytunnel http://{ip}:{port}/");
        let refused = "/usr/bin/curl -sS --max-time 10 --proxytunnel https://unlisted.test/; \
                       echo curl_exit=$?";

        // 1. No hosts: no network at all, direct or otherwise.
        let out = run_sandboxed(&request(&w, &direct, 20), provider.clone());
        assert!(
            matches!(out, VerifyOutcome::Failed { .. }),
            "no hosts must mean no network: {out:?}"
        );

        // 2. A listed host is still unreachable by a direct connection: only the
        //    proxy port is open to the sandbox.
        let list = hosts(&[&format!("{ip}:{port}")]);
        let mut req = request(&w, &direct, 20);
        req.allow_hosts = &list;
        let out = run_sandboxed(&req, provider.clone());
        assert!(
            matches!(out, VerifyOutcome::Failed { .. }),
            "a listed host must not be reachable around the proxy: {out:?}"
        );

        // 3. Through the proxy the listed host answers.
        let mut req = request(&w, &via_proxy, 20);
        req.allow_hosts = &list;
        let out = run_sandboxed(&req, provider.clone());
        let VerifyOutcome::Passed { output_tail } = &out else {
            panic!("the listed host must be reachable through the proxy: {out:?}");
        };
        assert!(output_tail.contains("allowed-host-ok"), "{output_tail}");

        // 4. An unlisted host is refused, and the outcome says which.
        let mut req = request(&w, refused, 20);
        req.allow_hosts = &list;
        let out = run_sandboxed(&req, provider);
        let VerifyOutcome::Passed { output_tail } = &out else {
            panic!("the shell line ends in `echo`, it must pass: {out:?}");
        };
        assert!(!output_tail.contains("curl_exit=0"), "{output_tail}");
        assert!(
            output_tail.contains("TA egress proxy refused: unlisted.test:443"),
            "{output_tail}"
        );
    }

    // ── Windows rules, testable on any host ─────────────────────────────────

    #[test]
    fn windows_env_names_fold_to_one_spelling_and_secrets_stay_out() {
        let w = world();
        let cargo_home = w.outside.join("cargo");
        std::fs::create_dir_all(&cargo_home).unwrap();
        let mut inherited = HashMap::new();
        for (k, v) in [
            ("Path", "/usr/bin:/bin"),
            ("SYSTEMROOT", r"C:\Windows"),
            ("comspec", r"C:\Windows\System32\cmd.exe"),
            ("PathExt", ".COM;.EXE"),
            ("programfiles", r"C:\Program Files"),
            ("Number_Of_Processors", "8"),
            ("Cargo_Home", cargo_home.to_str().unwrap()),
            ("TA_TEST_SECRET", "sentinel-secret"),
            ("ANTHROPIC_API_KEY", "key-sentinel"),
            ("GITHUB_TOKEN", "tok-sentinel"),
            ("APPDATA", r"C:\Users\me\AppData\Roaming"),
        ] {
            inherited.insert(k.to_string(), v.to_string());
        }
        let mut req = request(&w, "cargo test", 5);
        req.inherited_env = &inherited;
        let scratch = w.outside.join("scratch");
        let env = build_env_for(&req, &scratch, true);

        for k in [
            "PATH",
            "SystemRoot",
            "COMSPEC",
            "PATHEXT",
            "ProgramFiles",
            "NUMBER_OF_PROCESSORS",
            "CARGO_HOME",
        ] {
            assert!(env.contains_key(k), "{k} missing: {env:?}");
        }
        for k in [
            "Path",
            "SYSTEMROOT",
            "comspec",
            "TA_TEST_SECRET",
            "ANTHROPIC_API_KEY",
            "GITHUB_TOKEN",
        ] {
            assert!(!env.contains_key(k), "{k} must not reach the command");
        }
        // The per-user roots point into the scratch dir, never at the real profile.
        let scratch_s = scratch.to_string_lossy();
        for k in [
            "HOME",
            "USERPROFILE",
            "TEMP",
            "TMP",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            assert!(env[k].starts_with(scratch_s.as_ref()), "{k} = {}", env[k]);
        }
        assert!(env["APPDATA"].ends_with(r"AppData\Roaming"));
        assert_eq!(env["CARGO_HOME"], cargo_home.to_string_lossy());
        assert!(
            !env.contains_key("PSModulePath"),
            "the sandbox sets no PowerShell variables"
        );
    }

    #[test]
    fn unix_env_keeps_exact_names_and_drops_windows_variables() {
        let w = world();
        let mut inherited = w.env.clone();
        inherited.insert("SystemRoot".into(), r"C:\Windows".into());
        inherited.insert("Path".into(), "/elsewhere".into());
        let mut req = request(&w, "true", 5);
        req.inherited_env = &inherited;
        let env = build_env_for(&req, &w.outside.join("scratch"), false);
        assert!(!env.contains_key("SystemRoot"));
        assert!(!env.contains_key("Path"));
        assert!(!env.contains_key("APPDATA"));
        assert_eq!(env["PATH"], "/usr/bin:/bin:/usr/sbin:/sbin");
    }

    /// A Windows command that dies because it could not start the compiler must say which
    /// directories the sandbox could read and which grants were refused and why; only a
    /// failure carries it, a pass or a timeout keeps its own output.
    #[test]
    fn a_failed_windows_command_carries_the_sandbox_file_access_report() {
        use crate::windows_policy::{GrantPlan, ToolchainGrant};
        let plan = GrantPlan {
            grants: vec![ToolchainGrant {
                path: PathBuf::from(r"C:\Users\me\.rustup"),
                reason: "Rust toolchain".to_string(),
            }],
            skipped: vec![(
                PathBuf::from(r"C:\Users\me\.cargo"),
                "contains a protected path".to_string(),
            )],
        };
        let notes = vec!["toolchain read grant failed: x (Win32 error 5)".to_string()];
        let report = access_report(&plan, &notes, Some(Path::new(r"C:\Users\me\.rustup\t")));
        let failed = with_access_report(
            VerifyOutcome::Failed {
                exit: Some(101),
                output_tail: "rustc.exe: Access is denied".to_string(),
            },
            &report,
        );
        let VerifyOutcome::Failed { output_tail, .. } = failed else {
            panic!("a failure stays a failure");
        };
        for needle in [
            "Access is denied",
            r"applied: C:\Users\me\.rustup.",
            r"C:\Users\me\.cargo (contains a protected path)",
            r"sysroot: C:\Users\me\.rustup\t.",
            "toolchain read grant failed",
        ] {
            assert!(
                output_tail.contains(needle),
                "{needle} missing: {output_tail}"
            );
        }
        let none = access_report(&GrantPlan::default(), &[], None);
        assert!(
            none.contains("applied: none") && none.contains("not reported"),
            "{none}"
        );
        let passed = with_access_report(
            VerifyOutcome::Passed {
                output_tail: "ok".to_string(),
            },
            &report,
        );
        assert!(matches!(passed, VerifyOutcome::Passed { output_tail } if output_tail == "ok"));
    }

    /// The Windows verification environment carries `PSModulePath` (the one variable the
    /// PowerShell bisect proved necessary, spelled however the host spells it) and none of
    /// the identity names tried while hunting for it.
    #[test]
    fn windows_env_carries_psmodulepath_and_not_the_names_ruled_out() {
        let w = world();
        let mut inherited = HashMap::new();
        for (k, v) in [
            (
                "PSMODULEPATH",
                r"C:\Windows\system32\WindowsPowerShell\v1.0\Modules",
            ),
            ("COMPUTERNAME", "box"),
            ("USERNAME", "me"),
            ("USERDOMAIN", "dom"),
            ("ALLUSERSPROFILE", r"C:\ProgramData"),
            ("PUBLIC", r"C:\Users\Public"),
            ("PROCESSOR_IDENTIFIER", "x"),
            ("HOMEDRIVE", "C:"),
            ("HOMEPATH", r"\Users\me"),
        ] {
            inherited.insert(k.to_string(), v.to_string());
        }
        let mut req = request(&w, "cargo test", 5);
        req.inherited_env = &inherited;
        let env = build_env_for(&req, &w.outside.join("scratch"), true);
        assert_eq!(
            env.get("PSModulePath").map(String::as_str),
            Some(r"C:\Windows\system32\WindowsPowerShell\v1.0\Modules"),
            "{env:?}"
        );
        for ruled_out in [
            "COMPUTERNAME",
            "USERNAME",
            "USERDOMAIN",
            "ALLUSERSPROFILE",
            "PUBLIC",
            "PROCESSOR_IDENTIFIER",
            "HOMEDRIVE",
            "HOMEPATH",
        ] {
            assert!(
                !env.contains_key(ruled_out),
                "{ruled_out} is not needed by PowerShell and must not be forwarded: {env:?}"
            );
        }
    }

    #[test]
    fn prefetch_env_allows_the_user_profile_only_on_windows() {
        for k in ["USERPROFILE", "APPDATA", "SystemRoot", "COMSPEC", "TEMP"] {
            assert!(is_prefetch_env_allowed(k, true), "{k}");
            assert!(!is_prefetch_env_allowed(k, false), "{k}");
        }
        for k in [
            "ANTHROPIC_API_KEY",
            "AWS_SECRET_ACCESS_KEY",
            "GITHUB_TOKEN",
            "TA_GOAL_ID",
        ] {
            assert!(!is_prefetch_env_allowed(k, true), "{k}");
            assert!(!is_prefetch_env_allowed(k, false), "{k}");
        }
        assert!(is_prefetch_env_allowed("CARGO_REGISTRIES_X_TOKEN", true));
    }

    #[test]
    fn protected_paths_cover_project_state_and_credential_stores() {
        let w = world();
        let mut req = request(&w, "true", 5);
        req.state_dir = Some(&w.outside);
        let p = protected_paths(&req);
        assert!(p.contains(&w.project));
        assert!(p.contains(&w.outside));
        assert!(p.contains(&w.home.join(".ssh")));
        assert!(p.contains(&w.home.join(".config/ta")));
    }

    #[test]
    fn job_object_provider_alone_declines_without_running_the_command() {
        let w = world();
        let marker = w.outside.join("ran");
        let cmd = format!("touch {}", marker.display());
        let out = run_sandboxed(&request(&w, &cmd, 5), SandboxProvider::WindowsJobObject);
        match &out {
            VerifyOutcome::Unavailable { reason } => {
                assert!(reason.contains("Job Object"), "{reason}");
                assert!(reason.contains("cannot confine"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
        assert!(!marker.exists(), "the command ran unconfined");
        assert!(out.failure_reason(&cmd).contains("verify_unsandboxed"));
    }

    #[cfg(not(windows))]
    #[test]
    fn windows_container_provider_declines_on_a_host_that_is_not_windows() {
        let w = world();
        let marker = w.outside.join("ran");
        let cmd = format!("touch {}", marker.display());
        let out = run_sandboxed(&request(&w, &cmd, 5), SandboxProvider::WindowsAppContainer);
        match &out {
            VerifyOutcome::Unavailable { reason } => {
                assert!(reason.contains("not Windows"), "{reason}")
            }
            other => panic!("{other:?}"),
        }
        assert!(!marker.exists(), "the command ran unconfined");
    }

    #[test]
    fn vendor_config_with_a_windows_path_is_valid_toml_with_the_same_path() {
        let dir = r"C:\Users\me\AppData\Local\Temp\ta-verify-1\home\vendor";
        let config = vendor_config("", Path::new(dir));
        let parsed: toml::Value = toml::from_str(&config).expect("valid TOML");
        assert_eq!(
            parsed["source"]["vendored-sources"]["directory"].as_str(),
            Some(dir)
        );
        // Cargo's own output, with its relative directory, is rewritten the same way.
        let from_cargo = vendor_config(
            "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n\
             [source.vendored-sources]\ndirectory = \"vendor\"\n",
            Path::new(dir),
        );
        let parsed: toml::Value = toml::from_str(&from_cargo).expect("valid TOML");
        assert_eq!(
            parsed["source"]["vendored-sources"]["directory"].as_str(),
            Some(dir)
        );
    }
}
