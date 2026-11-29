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
//!   whole process group) only after `idle_timeout` without progress (output on
//!   stdout/stderr, or files growing or changing under the scratch and build
//!   directories), with `max_duration` as a high backstop for a command that never
//!   stops producing output; the process group is also killed after the command
//!   exits, so no background process outlives it;
//! - Rust projects: the sandbox cannot write Cargo's registry cache and has no
//!   network, so before the command runs TA vendors the locked dependencies
//!   OUTSIDE the sandbox (`cargo vendor --locked`: downloads only, no build script
//!   or test runs) into the scratch directory and points the sandboxed `CARGO_HOME`
//!   at a scratch config that replaces crates.io with that vendor directory.
//!
//! Fail closed: when the provider is `None` or the sandbox cannot be applied the
//! command is NOT run ([`VerifyOutcome::Unavailable`]). [`run_unsandboxed`] is the
//! explicit, separately named way to run without confinement.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::adapter::{SpawnRequest, StdinMode, StdoutMode};
use crate::sandbox::{SandboxPolicy, SandboxProvider};
use crate::sandbox_launch::{chat_read_confinement, scrub_env, EnvScrub, HOME_PROTECTED};

/// How much of the command's combined output is kept for the reason text.
pub const OUTPUT_TAIL_BYTES: u64 = 4096;

/// Inherited variables a verification command may keep. Everything else is dropped
/// before [`scrub_env`] runs (no model keys, no cloud credentials, no tokens).
fn is_verify_env_allowed(key: &str) -> bool {
    matches!(
        key,
        "PATH" | "LANG" | "TERM" | "CARGO_HOME" | "RUSTUP_HOME" | "RUSTUP_TOOLCHAIN"
    ) || key.starts_with("LC_")
}

/// What to run and where.
#[derive(Debug, Clone)]
pub struct VerifyRequest<'a> {
    /// Shell command line, run as `sh -c`.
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
    /// Allow outbound network (default callers pass `false`).
    pub allow_network: bool,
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
    pub fn failure_reason(&self, command: &str) -> String {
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

/// Toolchain locations the command needs to read: `CARGO_HOME` and `RUSTUP_HOME`
/// (from the caller's environment, else the home defaults), when they exist.
fn toolchain_dirs(req: &VerifyRequest<'_>) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for (var, default) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
        let dir = req
            .inherited_env
            .get(var)
            .map(PathBuf::from)
            .or_else(|| req.user_home.map(|h| h.join(default)));
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            out.push((var.to_string(), dir));
        }
    }
    out
}

/// The confinement the command runs under. Separate from the spawn so tests can
/// assert on the policy itself on any host.
pub(crate) fn build_policy(
    req: &VerifyRequest<'_>,
    provider: SandboxProvider,
    scratch_home: &Path,
) -> SandboxPolicy {
    let mut deny = vec![req.project_root.to_path_buf()];
    if let Some(state) = req.state_dir {
        deny.push(state.to_path_buf());
    }
    if let Some(home) = req.user_home {
        for rel in HOME_PROTECTED {
            deny.push(home.join(rel));
        }
        // TA's whole per-user config directory, not only the human credential.
        deny.push(home.join(".config/ta"));
    }
    let toolchains: Vec<PathBuf> = toolchain_dirs(req).into_iter().map(|(_, p)| p).collect();
    let (roots, mut allow) = chat_read_confinement(req.user_home);
    allow.extend(toolchains.iter().cloned());
    let mut policy = SandboxPolicy {
        enabled: true,
        provider,
        allow_read: toolchains,
        allow_write: Vec::new(),
        allow_network: if req.allow_network {
            vec!["*".to_string()]
        } else {
            Vec::new()
        },
        deny_paths: deny,
        // Granted after the denies: staging lies inside the denied project `.ta`.
        goal_paths: vec![req.staging.to_path_buf(), scratch_home.to_path_buf()],
        goal_read_files: Vec::new(),
        unix_sockets: Vec::new(),
        egress_proxy_port: None,
        egress_unix_socket: None,
        windows: Default::default(),
        violation_tag: Some(crate::seatbelt::violation_tag(req.goal_id)),
        read_confine: crate::sandbox::ReadConfine { roots, allow },
    };
    policy.deny_paths.dedup();
    policy
}

/// The scrubbed environment of the command.
pub(crate) fn build_env(req: &VerifyRequest<'_>, scratch_home: &Path) -> HashMap<String, String> {
    let inherited: HashMap<String, String> = req
        .inherited_env
        .iter()
        .filter(|(k, _)| is_verify_env_allowed(k))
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
    // HOME moves to the scratch dir, so rustup/cargo would find no toolchains and no
    // default there. The scrub's own allowlist drops these, so they are added after it:
    // the homes by path (read-only in the policy) and the toolchain name.
    for (var, dir) in toolchain_dirs(req) {
        env.insert(var, dir.to_string_lossy().into_owned());
    }
    if let Some(toolchain) = req.inherited_env.get("RUSTUP_TOOLCHAIN") {
        env.insert("RUSTUP_TOOLCHAIN".to_string(), toolchain.clone());
    }
    env
}

/// Run `req.command` inside the sandbox of `provider`. Never runs it unconfined:
/// a provider of `None`, or one that cannot be applied, yields `Unavailable`.
pub fn run_sandboxed(req: &VerifyRequest<'_>, provider: SandboxProvider) -> VerifyOutcome {
    match provider {
        SandboxProvider::None => {
            return VerifyOutcome::Unavailable {
                reason: "this host has no usable OS sandbox (no provider detected).".to_string(),
            }
        }
        SandboxProvider::MacosSandboxExec
        | SandboxProvider::LinuxBwrap
        | SandboxProvider::LinuxLandlock => {}
        SandboxProvider::WindowsJobObject | SandboxProvider::WindowsAppContainer => {
            return VerifyOutcome::Unavailable {
                reason: "verification commands are not yet confined by the Windows sandbox \
                         providers."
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

    let policy = build_policy(req, provider, &home);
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
    run_process(
        req.command,
        &wrapped.command,
        &wrapped.args,
        &wrapped.env,
        &wrapped.working_dir,
        req.limits,
        &scratch.dir,
        &watch_dirs(req, &scratch.dir),
    )
}

/// Run `req.command` with NO confinement: the daemon user, the caller's whole
/// environment, the network. Only for an owner who set `verify_unsandboxed`.
pub fn run_unsandboxed(req: &VerifyRequest<'_>) -> VerifyOutcome {
    let scratch = match Scratch::create() {
        Ok(s) => s,
        Err(e) => {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not create the scratch directory: {e}"),
            }
        }
    };
    run_process(
        req.command,
        "/bin/sh",
        &["-c".to_string(), req.command.to_string()],
        req.inherited_env,
        req.staging,
        req.limits,
        &scratch.dir,
        &watch_dirs(req, &scratch.dir),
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

/// A process to run under the idle and ceiling limits.
struct Watched<'a> {
    /// Shown in status lines.
    label: &'a str,
    program: &'a str,
    args: &'a [String],
    env: &'a HashMap<String, String>,
    cwd: &'a Path,
    stdout: &'a Path,
    /// `None`: stderr shares the `stdout` file (combined output).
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

/// Run the process, killing its whole process group when it makes no progress for
/// `limits.idle_timeout` or runs past `limits.max_duration`. Progress is output
/// bytes or a change in the watched directories. Logs a status line every
/// `limits.status_interval`. `Err` carries a spawn or wait failure.
fn run_watched(w: &Watched<'_>) -> Result<Ended, String> {
    let out = std::fs::File::create(w.stdout)
        .map_err(|e| format!("could not create {}: {e}", w.stdout.display()))?;
    let err = match w.stderr {
        Some(p) => std::fs::File::create(p)
            .map_err(|e| format!("could not create {}: {e}", p.display()))?,
        None => out
            .try_clone()
            .map_err(|e| format!("could not duplicate the output file: {e}"))?,
    };
    let mut cmd = Command::new(w.program);
    cmd.args(w.args)
        .current_dir(w.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .env_clear()
        .envs(w.env);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group: a kill reaches the command and everything it started.
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| {
        format!(
            "could not start `{}` in {}: {e}",
            w.program,
            w.cwd.display()
        )
    })?;
    let pid = child.id();
    let l = w.limits;
    let output_len = || file_len(w.stdout) + w.stderr.map(file_len).unwrap_or(0);

    let start = Instant::now();
    let mut last_progress = start;
    let mut last_len = output_len();
    let mut last_activity = sample_activity(w.watch);
    let mut next_sample = start + l.sample_interval;
    let mut next_status = start + l.status_interval;
    let ended = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ended::Exited(s),
            Ok(None) => {}
            Err(e) => {
                kill_group(pid);
                let _ = child.wait();
                return Err(format!("could not wait for the command: {e}"));
            }
        }
        let now = Instant::now();
        let len = output_len();
        if len != last_len {
            last_len = len;
            last_progress = now;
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
    // Whatever the command left running dies with it.
    kill_group(pid);
    if !matches!(ended, Ended::Exited(_)) {
        let _ = child.wait();
    }
    Ok(ended)
}

#[allow(clippy::too_many_arguments)]
fn run_process(
    label: &str,
    program: &str,
    args: &[String],
    env: &HashMap<String, String>,
    cwd: &Path,
    limits: VerifyLimits,
    scratch: &Path,
    watch: &[PathBuf],
) -> VerifyOutcome {
    let log_path = scratch.join("output.log");
    let ended = run_watched(&Watched {
        label,
        program,
        args,
        env,
        cwd,
        stdout: &log_path,
        stderr: None,
        watch,
        limits,
    });
    let output_tail = read_tail(&log_path);
    match ended {
        Err(reason) => VerifyOutcome::SpawnFailed { reason },
        Ok(Ended::Exited(s)) if s.success() => VerifyOutcome::Passed { output_tail },
        Ok(Ended::Exited(s)) => VerifyOutcome::Failed {
            exit: s.code(),
            output_tail,
        },
        Ok(Ended::Idle) => VerifyOutcome::IdleTimeout {
            idle_timeout: limits.idle_timeout,
            output_tail,
        },
        Ok(Ended::Ceiling) => VerifyOutcome::MaxDurationReached {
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
/// ssh agent for git sources), without unrelated secrets or `TA_*`.
fn is_prefetch_env_allowed(key: &str) -> bool {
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
        .filter(|(k, _)| is_prefetch_env_allowed(k))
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
    let ended = run_watched(&Watched {
        label: &command,
        program: &cargo.to_string_lossy(),
        args: &args,
        env: &env,
        cwd: req.staging,
        stdout: &out_path,
        stderr: Some(&err_path),
        watch: &watch,
        limits: req.limits,
    })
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

#[cfg(not(unix))]
fn kill_group(_pid: u32) {}

fn read_tail(path: &Path) -> String {
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len > OUTPUT_TAIL_BYTES && f.seek(SeekFrom::Start(len - OUTPUT_TAIL_BYTES)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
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
        World {
            _root: root,
            project,
            staging,
            home,
            outside,
            env,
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
            allow_network: false,
            limits,
            prefetch: false,
            goal_id: "g1",
        }
    }

    /// `secs` is the idle limit; the ceiling is far away.
    fn request<'a>(w: &'a World, command: &'a str, secs: u64) -> VerifyRequest<'a> {
        request_with(w, command, limits(secs * 1000, 600_000))
    }

    #[test]
    fn idle_timeout_kills_a_silent_sleeping_command_and_reports_it() {
        let w = world();
        let req = request(&w, "sleep 30", 1);
        let started = Instant::now();
        let out = run_unsandboxed(&req);
        assert!(matches!(out, VerifyOutcome::IdleTimeout { .. }), "{out:?}");
        assert!(!out.passed());
        assert!(started.elapsed() < Duration::from_secs(10));
        let why = out.failure_reason("sleep 30");
        assert!(why.contains("no progress for 1s"), "{why}");
        assert!(why.contains("verify_idle_timeout_secs"), "{why}");
    }

    #[test]
    fn a_command_printing_steadily_is_not_killed_past_the_idle_limit() {
        let w = world();
        // 12 lines, one every 0.2s: 2.4s of runtime against a 1s idle limit.
        let cmd = "i=0; while [ $i -lt 12 ]; do echo tick-$i; sleep 0.2; i=$((i+1)); done";
        let out = run_unsandboxed(&request(&w, cmd, 1));
        match out {
            VerifyOutcome::Passed { output_tail } => assert!(output_tail.contains("tick-11")),
            other => panic!("a chatty command was killed: {other:?}"),
        }
    }

    #[test]
    fn silent_command_writing_build_artifacts_is_not_killed() {
        let w = world();
        // No output at all, but target/ keeps growing, as with a silent compile.
        let cmd = "mkdir -p target; i=0; while [ $i -lt 12 ]; do echo x >> target/artifact; \
                   sleep 0.2; i=$((i+1)); done";
        let out = run_unsandboxed(&request(&w, cmd, 1));
        assert!(
            out.passed(),
            "artifact growth must count as progress: {out:?}"
        );
    }

    #[test]
    fn max_duration_ends_a_command_that_prints_forever() {
        let w = world();
        let cmd = "while true; do echo spam; sleep 0.1; done";
        let req = request_with(&w, cmd, limits(5_000, 1_000));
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

    #[test]
    fn output_tail_is_bounded_and_failure_carries_it() {
        let w = world();
        let cmd = "i=0; while [ $i -lt 2000 ]; do echo line-$i-xxxxxxxxxxxxxxxxxxxx; i=$((i+1)); done; exit 3";
        match run_unsandboxed(&request(&w, cmd, 20)) {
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
        let p = build_policy(&req, SandboxProvider::MacosSandboxExec, &scratch);
        assert!(p.allow_network.is_empty());
        assert!(p.allow_write.is_empty());
        assert!(p.deny_paths.contains(&w.project));
        assert!(p.deny_paths.contains(&w.home.join(".ssh")));
        assert!(p.deny_paths.contains(&w.home.join(".config/ta")));
        assert_eq!(p.goal_paths, vec![w.staging.clone(), scratch]);

        let mut open = req.clone();
        open.allow_network = true;
        let p = build_policy(&open, SandboxProvider::MacosSandboxExec, &w.outside);
        assert_eq!(p.allow_network, vec!["*".to_string()]);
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
}
