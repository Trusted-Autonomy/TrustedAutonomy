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
//! - the whole process group is killed at the timeout, and after the command exits
//!   so no background process outlives it.
//!
//! Fail closed: when the provider is `None` or the sandbox cannot be applied the
//! command is NOT run ([`VerifyOutcome::Unavailable`]). [`run_unsandboxed`] is the
//! explicit, separately named way to run without confinement.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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
    /// Wall-clock limit; the process group is killed when it passes.
    pub timeout: Duration,
    /// Goal id, used to attribute sandbox denials in the unified log.
    pub goal_id: &'a str,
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
    /// Still running at the limit; the process group was killed.
    TimedOut {
        timeout: Duration,
        output_tail: String,
    },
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
            VerifyOutcome::TimedOut {
                timeout,
                output_tail,
            } => format!(
                "verification command '{command}' timed out after {}s and was killed; \
                 raise `verification_timeout_secs` in the auto-approve conditions if it \
                 needs longer.{}",
                timeout.as_secs(),
                tail(output_tail)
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
    let mut inherited: HashMap<String, String> = req
        .inherited_env
        .iter()
        .filter(|(k, _)| is_verify_env_allowed(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    // HOME moves to the scratch dir, so the toolchain homes must be named.
    for (var, dir) in toolchain_dirs(req) {
        inherited
            .entry(var)
            .or_insert_with(|| dir.to_string_lossy().into_owned());
    }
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
    scrub_env(&inherited, &HashMap::new(), &scrub).env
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

    let policy = build_policy(req, provider, &home);
    let request = SpawnRequest {
        command: "/bin/sh".to_string(),
        args: vec!["-c".to_string(), req.command.to_string()],
        env: build_env(req, &home),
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
        &wrapped.command,
        &wrapped.args,
        &wrapped.env,
        true,
        &wrapped.working_dir,
        req.timeout,
        &scratch.dir,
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
        "/bin/sh",
        &["-c".to_string(), req.command.to_string()],
        req.inherited_env,
        true,
        req.staging,
        req.timeout,
        &scratch.dir,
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

fn run_process(
    program: &str,
    args: &[String],
    env: &HashMap<String, String>,
    clear_env: bool,
    cwd: &Path,
    timeout: Duration,
    scratch: &Path,
) -> VerifyOutcome {
    let log_path = scratch.join("output.log");
    let log = match std::fs::File::create(&log_path) {
        Ok(f) => f,
        Err(e) => {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not create {}: {e}", log_path.display()),
            }
        }
    };
    let log_err = match log.try_clone() {
        Ok(f) => f,
        Err(e) => {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not duplicate the output file: {e}"),
            }
        }
    };

    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    if clear_env {
        cmd.env_clear();
    }
    cmd.envs(env);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group: the timeout kills the command and everything it started.
        cmd.process_group(0);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return VerifyOutcome::SpawnFailed {
                reason: format!("could not start `{program}` in {}: {e}", cwd.display()),
            }
        }
    };
    let pid = child.id();

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {}
            Err(e) => {
                kill_group(pid);
                let _ = child.wait();
                return VerifyOutcome::SpawnFailed {
                    reason: format!("could not wait for the command: {e}"),
                };
            }
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Whatever the command left running dies with it.
    kill_group(pid);
    if status.is_none() {
        let _ = child.wait();
    }
    let output_tail = read_tail(&log_path);
    match status {
        Some(s) if s.success() => VerifyOutcome::Passed { output_tail },
        Some(s) => VerifyOutcome::Failed {
            exit: s.code(),
            output_tail,
        },
        None => VerifyOutcome::TimedOut {
            timeout,
            output_tail,
        },
    }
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

    fn request<'a>(w: &'a World, command: &'a str, secs: u64) -> VerifyRequest<'a> {
        VerifyRequest {
            command,
            staging: &w.staging,
            project_root: &w.project,
            state_dir: None,
            user_home: Some(&w.home),
            inherited_env: &w.env,
            allow_network: false,
            timeout: Duration::from_secs(secs),
            goal_id: "g1",
        }
    }

    #[test]
    fn timeout_kills_a_sleeping_command_and_reports_it() {
        let w = world();
        let req = request(&w, "sleep 30", 1);
        let started = Instant::now();
        let out = run_unsandboxed(&req);
        assert!(matches!(out, VerifyOutcome::TimedOut { .. }), "{out:?}");
        assert!(!out.passed());
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(out
            .failure_reason("sleep 30")
            .contains("timed out after 1s"));
    }

    #[test]
    fn timeout_kills_background_children_too() {
        let w = world();
        let pidfile = w.outside.join("bg.pid");
        let cmd = format!("sleep 30 & echo $! > {}; sleep 30", pidfile.display());
        let out = run_unsandboxed(&request(&w, &cmd, 1));
        assert!(matches!(out, VerifyOutcome::TimedOut { .. }), "{out:?}");
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // Give the kernel a moment to reap, then the pid must be gone.
        std::thread::sleep(Duration::from_millis(200));
        // SAFETY: signal 0 only probes for existence.
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        assert!(!alive, "background child {pid} survived the timeout");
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
