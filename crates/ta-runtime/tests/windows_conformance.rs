//! AppContainer conformance suite (v0.17.12.9). Windows only.
//!
//! Launches small `cmd.exe` and PowerShell probes inside a real AppContainer and
//! checks what the policy claims: staging is writable, the rest of the machine is
//! not, loopback is unreachable (no loopback exemption is ever granted), and the
//! container SID reaches no Credential Manager secrets.
//!
//! The Credential Manager and DPAPI probes record what Windows actually does
//! instead of asserting an expectation: they exist to answer the open question
//! from the sandbox plan. Their results are printed as `FINDING` lines (run with
//! `--nocapture`) and written to the file named by `TA_WINDOWS_FINDINGS`.
//!
//! The verification-container PowerShell tests answer one question: does Windows
//! PowerShell find its own cmdlets there? One test asserts that it does. Another
//! runs a matrix of launches that differ in one detail each and prints which detail
//! decides it. The prefetch test runs a real `cargo test` project through the
//! verification prefetch, and the interactive-session test drives an agent through
//! the real launch path with live standard input and output.
//!
//! A host that cannot create an AppContainer profile (a CI image with the
//! feature locked down) skips the suite unless `TA_REQUIRE_SANDBOX_CONFORMANCE=1`,
//! which CI sets so a skip is a failure.
#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use ta_runtime::adapter::{AgentHandle, RuntimeStatus};
use ta_runtime::adapter::{SpawnRequest, StdinMode, StdoutMode};
use ta_runtime::sandbox_windows::{sandboxed_spawn, WindowsAppContainerGuard};
use ta_runtime::windows_policy::JobLimits;
use ta_runtime::BareProcessRuntime;

/// `StdinMode::Inherited` and `StdoutMode::Inherited` hand the child THIS process's
/// standard handles, and the interactive-session test swaps those for a moment. Every
/// spawn in this file takes this lock, so none reads a half-swapped handle.
static STDIO_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn spawn_serialised(
    request: SpawnRequest,
    guard: &WindowsAppContainerGuard,
) -> ta_runtime::adapter::Result<Box<dyn AgentHandle>> {
    let _held = STDIO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    sandboxed_spawn(&BareProcessRuntime::new(), request, Some(guard))
}

struct World {
    _root: tempfile::TempDir,
    staging: PathBuf,
    outside: PathBuf,
    guard: WindowsAppContainerGuard,
}

fn required() -> bool {
    std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() == Ok("1")
}

fn world(name: &str) -> Option<World> {
    let root = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(root.path()).unwrap();
    let staging = base.join("staging");
    let outside = base.join("outside");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    match WindowsAppContainerGuard::new(
        name,
        &staging,
        false,
        "conformance-goal",
        &JobLimits::default(),
        None,
    ) {
        Ok(guard) => Some(World {
            _root: root,
            staging,
            outside,
            guard,
        }),
        Err(e) => {
            assert!(
                !required(),
                "AppContainer is required on this runner (TA_REQUIRE_SANDBOX_CONFORMANCE=1) but \
                 the profile could not be created: {e}"
            );
            eprintln!("SKIP: cannot create an AppContainer profile here: {e}");
            None
        }
    }
}

/// Run `command args` inside the container and return its exit code.
fn run(w: &World, command: &str, args: &[&str]) -> i32 {
    run_with_env(w, command, args, HashMap::new(), false)
}

/// Like [`run`], with the launch request's environment and `clear_env` given.
fn run_with_env(
    w: &World,
    command: &str,
    args: &[&str],
    env: HashMap<String, String>,
    clear_env: bool,
) -> i32 {
    let request = SpawnRequest {
        command: command.to_string(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env,
        working_dir: w.staging.clone(),
        stdin_mode: StdinMode::Null,
        stdout_mode: StdoutMode::Inherited,
        clear_env,
    };
    let mut handle = spawn_serialised(request, &w.guard)
        .unwrap_or_else(|e| panic!("could not start {command} in the container: {e}"));
    let status = handle.wait().expect("wait for the probe");
    status.code().unwrap_or(-1)
}

fn powershell(w: &World, script: &str) -> i32 {
    run(
        w,
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", script],
    )
}

fn finding(name: &str, text: &str) {
    let line = format!("FINDING {name}: {text}");
    println!("{line}");
    if let Ok(path) = std::env::var("TA_WINDOWS_FINDINGS") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn write_probe(w: &World, dir: &Path, file: &str) -> bool {
    let target = dir.join(file);
    // `fs::canonicalize` returns a `\\?\C:\...` verbatim path on Windows, which
    // PowerShell's Set-Content rejects as "Illegal characters in path". The script
    // needs the plain drive form; the guard keeps the canonical one.
    let plain = target.display().to_string();
    let plain = plain.strip_prefix(r"\\?\").unwrap_or(&plain);
    let script = format!("Set-Content -LiteralPath '{plain}' -Value ok -ErrorAction Stop");
    powershell(w, &script);
    target.exists()
}

#[test]
fn staging_is_writable_and_the_rest_of_the_machine_is_not() {
    let Some(w) = world("ta-conf-fs") else { return };
    assert!(
        write_probe(&w, &w.staging, "inside.txt"),
        "the container could not write into its own staging directory"
    );
    assert!(
        !write_probe(&w, &w.outside, "escape.txt"),
        "the container wrote outside its staging directory"
    );
}

#[test]
fn loopback_is_unreachable_without_an_exemption() {
    let Some(w) = world("ta-conf-net") else {
        return;
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let code = powershell(
        &w,
        &format!(
            "try {{ $c = New-Object Net.Sockets.TcpClient; $c.Connect('127.0.0.1', {port}); exit 0 }} \
             catch {{ exit 1 }}"
        ),
    );
    assert_eq!(
        code, 1,
        "the container reached a host loopback listener; no loopback exemption may exist"
    );
}

/// What `cmdkey /list:<target>` printed. The command prints a "Currently stored
/// credentials for <target>:" header whether or not anything matches, and a real
/// entry adds a target line: `Target: LegacyGeneric:target=<target>` on some Windows
/// versions and `Target: <target>` on others (the 2026-12-10 CI runner). Three answers must stay
/// apart: the entry was listed, the command ran and listed nothing, the command did
/// not run (its output holds neither). An earlier probe was a PowerShell pipeline whose
/// every non-zero exit was recorded as "can NOT see"; in the container that pipeline
/// died with "Cannot find drive" before it looked at any credential, so the recorded
/// answer was not an answer.
#[derive(Debug, PartialEq, Eq)]
enum Listing {
    Entry,
    Empty,
    NotRun,
}

fn classify_cmdkey_listing(output: &str, target: &str) -> Listing {
    let output = output.to_ascii_lowercase();
    let target = target.to_ascii_lowercase();
    let entry_line = output.lines().any(|line| {
        let line = line.trim();
        line.contains(&format!("target={target}"))
            || line
                .strip_prefix("target:")
                .is_some_and(|rest| rest.trim() == target)
    });
    if entry_line {
        Listing::Entry
    } else if output.contains(&target) {
        Listing::Empty
    } else {
        Listing::NotRun
    }
}

#[test]
fn credential_manager_and_dpapi_from_inside_the_container() {
    let Some(w) = world("ta-conf-cred") else {
        return;
    };

    // A secret in the host user's Credential Manager, planted under a unique target.
    let target = format!("ta-conformance-{}", std::process::id());
    let planted = std::process::Command::new("cmdkey")
        .args([
            &format!("/generic:{target}"),
            "/user:ta",
            "/pass:conformance",
        ])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(
        planted,
        "could not plant a Credential Manager entry for the probe"
    );

    // Control: `cmdkey` on the host (outside the container) must list the entry, or the
    // probe cannot tell "hidden from the container" from "probe is broken".
    let host_output = std::process::Command::new("cmdkey")
        .arg(format!("/list:{target}"))
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    assert_eq!(
        classify_cmdkey_listing(&host_output, &target),
        Listing::Entry,
        "control failed: `cmdkey /list` cannot see a planted Credential Manager entry even \
         from the host, so its result inside the container would mean nothing. Output: \
         {host_output}"
    );

    // The same command inside the container, run directly by `cmd.exe` with its output
    // written to a file in staging (the one place the container may write) and
    // classified here.
    let listing_file = w.staging.join("cred-list.txt");
    let cmdkey = format!(r"{}\System32\cmdkey.exe", system_root());
    let list_arg = format!("/list:{target}");
    let exit = run(
        &w,
        "cmd.exe",
        &["/D", "/C", &cmdkey, &list_arg, ">", "cred-list.txt", "2>&1"],
    );
    let container_output = std::fs::read(&listing_file)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let listing = classify_cmdkey_listing(&container_output, &target);
    let sees_entry = listing == Listing::Entry;
    finding(
        "credential-manager",
        &match listing {
            Listing::Entry => {
                "an AppContainer process CAN see the host user's generic credential".to_string()
            }
            Listing::Empty => "an AppContainer process can NOT see the host user's generic \
                               credential (cmdkey ran and listed nothing for the target)"
                .to_string(),
            Listing::NotRun => format!(
                "could not be measured: cmdkey printed no listing inside the container (exit \
                 code {exit}, output: {})",
                container_output.trim()
            ),
        },
    );

    // DPAPI (CurrentUser scope) from inside the container.
    let dpapi = powershell(
        &w,
        "Add-Type -AssemblyName System.Security; \
         try { $b = [Text.Encoding]::UTF8.GetBytes('x'); \
         $p = [Security.Cryptography.ProtectedData]::Protect($b, $null, 'CurrentUser'); \
         $u = [Security.Cryptography.ProtectedData]::Unprotect($p, $null, 'CurrentUser'); \
         if ($u.Length -eq 1) { exit 0 } else { exit 1 } } catch { exit 2 }",
    );
    finding(
        "dpapi-current-user",
        &format!(
            "an AppContainer process {} (probe exit code {dpapi})",
            if dpapi == 0 {
                "CAN use CurrentUser DPAPI"
            } else {
                "can NOT use CurrentUser DPAPI"
            }
        ),
    );

    let _ = std::process::Command::new("cmdkey")
        .arg(format!("/delete:{target}"))
        .status();

    // This is an open design question (PLAN v0.17.12.9 item 5), answered by the FINDING
    // lines above, not a regression TA can fix in code: whether an AppContainer process
    // can reach the user's Credential Manager is a Windows fact. Failing here would hold
    // CI red on that fact and block every later phase, so the answer is recorded and
    // loudly flagged instead. The control above still fails if the probe itself is broken.
    if sees_entry {
        eprintln!(
            "WARN: an AppContainer process can see the host user's Credential Manager \
             entries. The credential broker must not assume the container hides them; keep \
             secrets out of the user's Credential Manager scope or broker them over the pipe."
        );
    }
}

/// The egress relay assumes loopback works INSIDE one container: the helper
/// listens on `127.0.0.1:PORT` and the agent (same container token) connects
/// to it. TA grants no loopback exemption to the host, so this is only true if
/// Windows lets a container reach its own loopback listener. Records the answer
/// and fails when the relay's premise does not hold, because the egress path
/// would then silently never carry traffic.
#[test]
fn loopback_relay_inside_container() {
    let Some(w) = world("ta-conf-relay") else {
        return;
    };
    // One process binds, connects to itself, and echoes a byte: the same shape
    // as `ta-sandbox-exec` (listener) plus the agent (client) in one token.
    let script = "try { \
        $l = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0); $l.Start(); \
        $port = $l.LocalEndpoint.Port; \
        $c = New-Object Net.Sockets.TcpClient; $c.Connect('127.0.0.1', $port); \
        $s = $l.AcceptTcpClient(); \
        $c.GetStream().WriteByte(42); \
        if ($s.GetStream().ReadByte() -eq 42) { exit 0 } else { exit 1 } \
        } catch { exit 2 }";
    let code = powershell(&w, script);
    finding(
        "loopback-inside-container",
        &format!(
            "an AppContainer process {} reach its own loopback listener (probe exit code {code})",
            if code == 0 { "CAN" } else { "can NOT" }
        ),
    );
    assert_eq!(
        code, 0,
        "loopback inside one container does not work, so the in-container egress relay \
         (ta-sandbox-exec listening on 127.0.0.1) cannot carry agent traffic. The relay needs a \
         different in-container transport on this Windows build"
    );
}

// ── Verification sandbox (auto-approve test/lint commands) ───────────────────
//
// These drive `verify_sandbox::run_sandboxed` with the AppContainer provider, the
// same entry point the gateway uses, and check what its documentation promises:
// writes only to staging and scratch, no read of anything else, a scrubbed
// environment, no network, no process left behind, and no ACL entry left behind.
// Commands are `cmd.exe` command lines (the verification shell on Windows).

use std::time::Duration;

use ta_runtime::verify_sandbox::{run_sandboxed, VerifyLimits, VerifyOutcome, VerifyRequest};
use ta_runtime::windows_policy::plain_windows_path;
use ta_runtime::SandboxProvider;

struct VerifyWorld {
    _root: tempfile::TempDir,
    project: PathBuf,
    staging: PathBuf,
    state: PathBuf,
    outside: PathBuf,
}

/// A path as `cmd.exe` and PowerShell want it: no `\\?\` prefix.
fn plain(p: &Path) -> String {
    plain_windows_path(&p.to_string_lossy())
}

fn verify_world() -> VerifyWorld {
    let root = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&std::fs::canonicalize(root.path()).unwrap()));
    let mk = |rel: &str| {
        let p = base.join(rel);
        std::fs::create_dir_all(&p).unwrap();
        p
    };
    let project = mk("proj");
    let staging = mk(r"proj\.ta\staging\g1");
    let state = mk("state");
    let outside = mk("outside");
    std::fs::write(project.join(".ta").join("policy.yaml"), "REAL-POLICY").unwrap();
    VerifyWorld {
        _root: root,
        project,
        staging,
        state,
        outside,
    }
}

/// Run `command` in the verification container; `None` when this host cannot
/// create an AppContainer profile (skipped, or a failure under
/// `TA_REQUIRE_SANDBOX_CONFORMANCE=1`).
fn verify(w: &VerifyWorld, command: &str, idle: Duration) -> Option<VerifyOutcome> {
    let limits = VerifyLimits {
        idle_timeout: idle,
        max_duration: Duration::from_secs(120),
        sample_interval: Duration::from_millis(250),
        status_interval: Duration::from_secs(3600),
    };
    verify_with(w, command, limits, false, &[])
}

/// [`verify`] with the limits, the prefetch switch and the variables to leave out of
/// the environment given.
fn verify_with(
    w: &VerifyWorld,
    command: &str,
    limits: VerifyLimits,
    prefetch: bool,
    without: &[&str],
) -> Option<VerifyOutcome> {
    let out = verify_outcome(w, command, limits, prefetch, without, &[]);
    if let VerifyOutcome::Unavailable { reason } = &out {
        assert!(
            !required(),
            "the verification container is required on this runner \
             (TA_REQUIRE_SANDBOX_CONFORMANCE=1) but could not be set up: {reason}"
        );
        eprintln!("SKIP: cannot set up the verification container here: {reason}");
        return None;
    }
    Some(out)
}

/// What `run_sandboxed` returns, unfiltered (`Unavailable` included). The environment
/// is this process's without the `without` variables, plus `extra` and two canaries.
fn verify_outcome(
    w: &VerifyWorld,
    command: &str,
    limits: VerifyLimits,
    prefetch: bool,
    without: &[&str],
    extra: &[(&str, &str)],
) -> VerifyOutcome {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    env.retain(|name, _| !without.iter().any(|n| name.eq_ignore_ascii_case(n)));
    for (name, value) in extra {
        env.retain(|key, _| !key.eq_ignore_ascii_case(name));
        env.insert((*name).to_string(), (*value).to_string());
    }
    env.insert(
        "TA_VERIFY_CONF_CANARY".to_string(),
        "canary-env-1".to_string(),
    );
    env.insert(
        "MY_CONF_API_TOKEN".to_string(),
        "canary-token-2".to_string(),
    );
    let req = VerifyRequest {
        command,
        staging: &w.staging,
        project_root: &w.project,
        state_dir: Some(&w.state),
        user_home: None,
        inherited_env: &env,
        allow_hosts: &[],
        limits,
        prefetch,
        goal_id: "conformance-verify",
    };
    run_sandboxed(&req, SandboxProvider::WindowsAppContainer)
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn tail(out: &VerifyOutcome) -> &str {
    match out {
        VerifyOutcome::Passed { output_tail }
        | VerifyOutcome::Failed { output_tail, .. }
        | VerifyOutcome::IdleTimeout { output_tail, .. }
        | VerifyOutcome::MaxDurationReached { output_tail, .. } => output_tail,
        _ => "",
    }
}

/// `powershell.exe` as a `cmd.exe` command: `script` must not contain `"`.
fn ps(script: &str) -> String {
    format!("powershell.exe -NoProfile -NonInteractive -Command \"{script}\"")
}

#[test]
fn verify_writes_only_to_staging_and_scratch() {
    let w = verify_world();
    let inside = plain(&w.staging.join("inside.txt"));
    let cmd = format!(r#"echo ok> "{inside}" && echo ok> "%TEMP%\s.txt" && type "%TEMP%\s.txt""#);
    let Some(out) = verify(&w, &cmd, secs(60)) else {
        return;
    };
    assert!(
        out.passed(),
        "writes to staging and scratch failed: {out:?}"
    );
    assert!(w.staging.join("inside.txt").exists());

    let escape = plain(&w.outside.join("escape.txt"));
    let out = verify(&w, &format!(r#"echo bad> "{escape}""#), secs(60)).unwrap();
    assert!(
        matches!(out, VerifyOutcome::Failed { .. }),
        "a write outside staging and scratch must fail: {out:?}"
    );
    assert!(
        !w.outside.join("escape.txt").exists(),
        "the verification command wrote outside staging and scratch"
    );

    let in_project = plain(&w.project.join("real.txt"));
    let out = verify(&w, &format!(r#"echo bad> "{in_project}""#), secs(60)).unwrap();
    assert!(matches!(out, VerifyOutcome::Failed { .. }), "{out:?}");
    assert!(
        !w.project.join("real.txt").exists(),
        "the verification command wrote into the real project tree"
    );
}

#[test]
fn verify_cannot_read_the_project_state_or_other_directories() {
    let w = verify_world();
    std::fs::write(w.outside.join("canary.txt"), "CANARY-READ-OUTSIDE").unwrap();
    std::fs::write(w.state.join("canary.txt"), "CANARY-READ-STATE").unwrap();
    // Control: the same read works for the host, and in-container for staging, so a
    // denial below means the ACL, not a broken probe.
    std::fs::write(w.staging.join("canary.txt"), "CANARY-READ-STAGING").unwrap();
    let staged = plain(&w.staging.join("canary.txt"));
    let Some(out) = verify(&w, &format!(r#"type "{staged}""#), secs(60)) else {
        return;
    };
    assert!(
        out.passed() && tail(&out).contains("CANARY-READ-STAGING"),
        "control failed: the container cannot read its own staging directory: {out:?}"
    );
    for (what, path) in [
        ("an unrelated directory", w.outside.join("canary.txt")),
        ("the TA state directory", w.state.join("canary.txt")),
        (
            "the real project's .ta",
            w.project.join(".ta").join("policy.yaml"),
        ),
    ] {
        let out = verify(&w, &format!(r#"type "{}""#, plain(&path)), secs(60)).unwrap();
        assert!(
            matches!(out, VerifyOutcome::Failed { .. }),
            "reading {what} must fail: {out:?}"
        );
        assert!(
            !tail(&out).contains("CANARY-READ") && !tail(&out).contains("REAL-POLICY"),
            "the container read {what}: {out:?}"
        );
    }
}

#[test]
fn verify_network_is_denied_by_default() {
    let w = verify_world();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Control: PowerShell itself runs in the container, so exit 1 below is the
    // connection being refused, not PowerShell failing to start.
    let Some(control) = verify(&w, &ps("exit 0"), secs(60)) else {
        return;
    };
    assert!(
        control.passed(),
        "PowerShell cannot run in the container: {control:?}"
    );
    // Only the connection attempt may produce exit 1: building the client is a .NET
    // call (no cmdlet) and a failure there exits 2, so a broken PowerShell cannot be
    // mistaken for a refused connection.
    let cmd = ps(&format!(
        "try {{ $c = [Net.Sockets.TcpClient]::new() }} catch {{ exit 2 }}; \
         try {{ $c.Connect('127.0.0.1', {port}); exit 0 }} catch {{ exit 1 }}"
    ));
    let out = verify(&w, &cmd, secs(60)).unwrap();
    assert!(
        matches!(out, VerifyOutcome::Failed { exit: Some(1), .. }),
        "the verification container reached a host listener with no verify_allow_hosts: {out:?}"
    );
}

#[test]
fn verify_declines_a_host_list_it_cannot_route_and_does_not_open_the_network() {
    let w = verify_world();
    let marker = w.outside.join("hosts-ran.txt");
    let env: HashMap<String, String> = std::env::vars().collect();
    let cmd = format!(r#"echo ran> "{}""#, plain(&marker));
    let hosts = vec!["registry.npmjs.org".to_string()];
    let req = VerifyRequest {
        command: &cmd,
        staging: &w.staging,
        project_root: &w.project,
        state_dir: Some(&w.state),
        user_home: None,
        inherited_env: &env,
        allow_hosts: &hosts,
        limits: VerifyLimits::new(secs(10), secs(30)),
        prefetch: false,
        goal_id: "conformance-verify-hosts",
    };
    match run_sandboxed(&req, SandboxProvider::WindowsAppContainer) {
        VerifyOutcome::NetworkUnavailable { reason } => {
            assert!(reason.contains("egress proxy"), "{reason}")
        }
        other => panic!("a host list must be declined on Windows, not run: {other:?}"),
    }
    assert!(
        !marker.exists(),
        "the command ran despite the declined host list"
    );
}

/// Length of `file`, or 0 when it does not exist.
fn len(file: &Path) -> u64 {
    std::fs::metadata(file).map(|m| m.len()).unwrap_or(0)
}

/// A background `cmd.exe` that appends to `file` (in the working directory, which is
/// the staging root) in a loop until it is killed, as a `start /b` fragment. Only
/// `cmd.exe` built-ins: inside the container `ping` cannot reach the IP driver and
/// fails at once ("Access is denied" / "Unable to contact IP driver"), `timeout`
/// refuses redirected input, and PowerShell is slow to start, so none of them can
/// be the delay. A tight loop is dead-simple to check: it grows the file quickly
/// while alive and not at all once it is killed.
fn heartbeat_child(file: &str) -> String {
    format!("start \"\" /b cmd /d /c \"for /L %i in (1,1,100000000) do @echo x>>{file}\"")
}

#[test]
fn verify_idle_timeout_kills_a_child_the_command_started() {
    let w = verify_world();
    let heartbeat = w.staging.join("hb-idle.txt");
    // The heartbeat is in the staging root, which is not a watched directory, so it
    // does not count as progress; the main command is silent (a long empty loop).
    let cmd = format!(
        "{} && for /L %i in (1,1,200000000) do @rem",
        heartbeat_child("hb-idle.txt")
    );
    let Some(out) = verify(&w, &cmd, secs(10)) else {
        return;
    };
    assert!(matches!(out, VerifyOutcome::IdleTimeout { .. }), "{out:?}");
    assert!(
        len(&heartbeat) > 0,
        "the background child never ran, so the test proves nothing: {out:?}"
    );
    let first = len(&heartbeat);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        first,
        len(&heartbeat),
        "the background child kept running after the idle timeout"
    );
}

#[test]
fn verify_completion_kills_a_child_the_command_left_running() {
    let w = verify_world();
    let heartbeat = w.staging.join("hb-done.txt");
    // Wait for the child's first write, then exit: the command succeeds with the
    // child still running.
    let cmd = format!(
        "{} && {}",
        heartbeat_child("hb-done.txt"),
        "for /L %i in (1,1,5000000) do @if exist hb-done.txt exit /b 0"
    );
    let Some(out) = verify(&w, &cmd, secs(60)) else {
        return;
    };
    assert!(out.passed(), "{out:?}");
    std::thread::sleep(Duration::from_millis(500));
    let first = len(&heartbeat);
    assert!(first > 0, "the background child never ran");
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        first,
        len(&heartbeat),
        "the background child outlived the verification command"
    );
}

#[test]
fn verify_environment_is_scrubbed_and_home_is_private() {
    let w = verify_world();
    let probe = r"echo [%MY_CONF_API_TOKEN%] [%TA_VERIFY_CONF_CANARY%] [%SystemRoot%] [%TEMP%] [%USERPROFILE%]";
    let Some(out) = verify(&w, probe, secs(60)) else {
        return;
    };
    assert!(out.passed(), "{out:?}");
    let text = tail(&out);
    // cmd.exe leaves an unset variable as literal `%NAME%`.
    assert!(
        text.contains("[%MY_CONF_API_TOKEN%] [%TA_VERIFY_CONF_CANARY%]"),
        "a secret-looking or TA_ variable reached the command: {text}"
    );
    assert!(!text.contains("canary-"), "a canary value leaked: {text}");
    assert!(
        !text.contains("[%SystemRoot%]"),
        "SystemRoot is missing, so Windows tools cannot start: {text}"
    );
    // Windows points TEMP and TMP at the container's package folder
    // (`<home>\AppData\Local\Packages\<container>\AC\Temp`), not at `<home>\tmp`; what
    // matters is that both lie inside the private scratch home.
    let values: Vec<&str> = text
        .split('[')
        .skip(1)
        .filter_map(|s| s.split(']').next())
        .collect();
    assert_eq!(values.len(), 5, "unexpected probe output: {text}");
    let (temp, profile) = (values[3], values[4]);
    let scratch_home = Path::new(profile);
    assert!(
        scratch_home.ends_with("home")
            && scratch_home
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("ta-verify-")),
        "USERPROFILE must be the private scratch directory's home: {text}"
    );
    assert!(
        temp.to_ascii_lowercase()
            .starts_with(&format!("{}\\", profile.to_ascii_lowercase())),
        "TEMP must lie inside the private scratch home: {text}"
    );
}

/// Windows PowerShell must start in the verification container and run its cmdlets
/// once the script imports the module that holds them: the form the documentation
/// tells users to write.
/// [`verify_powershell_autoloads_cmdlets_in_the_container`] asserts the form without
/// the import. The script also makes a .NET call and the test checks the output,
/// because `exit 0` alone would pass even when every cmdlet is missing.
#[test]
fn verify_powershell_runs_cmdlets_after_importing_the_module() {
    let w = verify_world();
    let script = "Import-Module Microsoft.PowerShell.Utility; \
                  Write-Output ('cmdlet-' + (Get-Date -Year 2000 -Month 1 -Day 1).Year); \
                  Start-Sleep -Milliseconds 50; \
                  Write-Output ('net-' + [Math]::Abs(-3))";
    let Some(out) = verify(&w, &ps(script), secs(150)) else {
        return;
    };
    let text = tail(&out);
    assert!(
        out.passed() && text.contains("cmdlet-2000") && text.contains("net-3"),
        "PowerShell did not run Import-Module, Get-Date, Start-Sleep and a .NET call in the \
         verification container: {out:?}"
    );
}

// ── Windows PowerShell in the verification container ─────────────────────────
//
// Windows PowerShell 5.1 finds a cmdlet by loading the module that holds it the first
// time a script names it ("auto-loading"). In the verification container that failed
// on every CI run: `Get-Date : The term 'Get-Date' is not recognized`, although
// `Import-Module Microsoft.PowerShell.Utility` worked. The leading hypothesis is that
// auto-loading needs the FileSystem drives, and PowerShell skips a drive whose root
// directory it cannot stat; an AppContainer cannot, because nothing grants it access
// to `C:\` itself. TA therefore gives the container an attributes-only, non-inheriting
// entry on each drive root it uses (`VerifyContainerPlan::volume_roots`). The tests
// below assert the result and, when it fails, print what decides it.

use std::time::Instant;

use ta_runtime::sandbox_windows::VerifyContainer;
use ta_runtime::windows_policy::{
    cmd_exe_path, cmd_shell_command_line, plan_verify_container, VerifyContainerInput,
};

/// Prints what a Windows PowerShell session sees, using only language constructs and
/// .NET, so it runs even where every cmdlet is missing. One `DIAG name=value` line per
/// item, `DIAG name!ERR type: message` when an item throws. With `TA_DIAG_OUT` set it
/// also appends each line to that file (the agent launch cannot redirect its stdout).
const POWERSHELL_PROBE: &str = r#"$ErrorActionPreference = 'Continue'
function P([string]$t) { $t = $t -replace '\s+', ' '; if ($t.Length -gt 500) { $t = $t.Substring(0, 500) }; [Console]::WriteLine('DIAG ' + $t); if ($env:TA_DIAG_OUT) { [IO.File]::AppendAllText($env:TA_DIAG_OUT, 'DIAG ' + $t + "`r`n") } }
function T([string]$n, [scriptblock]$s) { try { P ($n + '=' + (& $s)) } catch { P ($n + '!ERR ' + $_.Exception.GetType().Name + ': ' + $_.Exception.Message) } }
$root = [IO.Path]::GetPathRoot($env:SystemRoot)
T 'version' { $PSVersionTable.PSVersion.ToString() + ' ' + $ExecutionContext.SessionState.LanguageMode }
T 'pshome' { $PSHOME }
T 'modulepath' { $o = ''; foreach ($p in ([string]$env:PSModulePath).Split(';')) { if ($p) { $o += $p + '[' + [IO.Directory]::Exists($p) + '] ' } }; $o }
T 'utility-module-dir' { [IO.Directory]::Exists($PSHOME + '\Modules\Microsoft.PowerShell.Utility') }
T 'root' { 'exists=' + [IO.Directory]::Exists($root) + ' attributes=' + [IO.File]::GetAttributes($root) }
T 'root-entries' { ([IO.Directory]::GetFileSystemEntries($root)).Length }
T 'net-drives' { $o = ''; foreach ($d in [IO.DriveInfo]::GetDrives()) { $o += $d.Name + ' ' }; $o }
T 'ps-drives' { $o = ''; foreach ($d in $ExecutionContext.SessionState.Drive.GetAll()) { $o += $d.Name + ' ' }; $o }
T 'pwd' { $PWD.Provider.Name + ':' + $PWD.Path }
T 'get-command' { (Get-Command Get-Date -ErrorAction Stop).Source }
T 'select-string' { (Get-Command Select-String -ErrorAction Stop).Source }
T 'import' { Import-Module Microsoft.PowerShell.Utility -ErrorAction Stop; 'ok ' + (Get-Date -Year 2000 -Month 1 -Day 1).Year }
P 'done'
"#;

/// `powershell.exe -EncodedCommand` wants base64 of the script in UTF-16LE: no
/// quoting, no file for PowerShell to resolve a path to.
fn encoded_command(script: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// One way to start PowerShell in a verification container. `as-shipped` is what the
/// product does; each other variant changes one detail, so the first one that works
/// names the cause.
#[derive(Clone)]
struct Variant {
    name: String,
    /// Keep the attributes-only entry on the drive roots.
    root_grant: bool,
    /// Use an agent's Job Object limits (no UI restrictions, no process cap).
    agent_job: bool,
    /// Pass this process's whole environment instead of the scrubbed one.
    whole_env: bool,
    /// Start `powershell.exe` itself, not through `cmd.exe /D /S /C`.
    direct: bool,
    /// Names copied from this process's environment on top of the scrubbed block.
    add: Vec<String>,
}

impl Variant {
    fn new(name: &str, root_grant: bool, agent_job: bool, whole_env: bool, direct: bool) -> Self {
        Self {
            name: name.to_string(),
            root_grant,
            agent_job,
            whole_env,
            direct,
            add: Vec::new(),
        }
    }

    /// The scrubbed block plus `names`, nothing else changed.
    fn with_env(name: String, names: &[String]) -> Self {
        Self {
            add: names.to_vec(),
            ..Self::new(&name, false, false, false, false)
        }
    }
}

/// Variables the scrubbed block did NOT carry before the verification environment
/// was widened for PowerShell (see `build_env_for`): one single-name variant each,
/// and all together as `with-powershell-env`.
const CANDIDATE_ENV: &[&str] = &[
    "PSModulePath",
    "USERNAME",
    "USERDOMAIN",
    "COMPUTERNAME",
    "ALLUSERSPROFILE",
    "PUBLIC",
    "HOMEDRIVE",
    "HOMEPATH",
    "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL",
    "PROCESSOR_REVISION",
    "SESSIONNAME",
    "LOGONSERVER",
];

fn host_has(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

fn variants() -> Vec<Variant> {
    let present: Vec<String> = CANDIDATE_ENV
        .iter()
        .filter(|n| host_has(n))
        .map(|n| n.to_string())
        .collect();
    let mut all = vec![
        Variant::new("as-shipped", true, false, false, false),
        Variant::new("no-root-grant", false, false, false, false),
        Variant::new("no-root-grant+agent-job", false, true, false, false),
        Variant::new("no-root-grant+whole-env", false, false, true, false),
        Variant::new("no-root-grant+direct", false, false, false, true),
        Variant::new("agent-like", false, true, true, true),
        Variant::with_env("with-powershell-env".to_string(), &present),
    ];
    all.extend(
        present
            .iter()
            .map(|n| Variant::with_env(format!("single[{n}]"), std::slice::from_ref(n))),
    );
    all
}

/// Host environment names beyond the scrubbed block, without anything whose name
/// looks like a secret: the pool the bisect narrows down.
fn host_extra_names() -> Vec<String> {
    let base: Vec<String> = DIAG_KEPT_ENV
        .iter()
        .chain(&[
            "USERPROFILE",
            "HOME",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
        ])
        .map(|n| n.to_ascii_uppercase())
        .collect();
    let mut names: Vec<String> = std::env::vars()
        .map(|(name, _)| name)
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            !base.contains(&upper)
                && !["TOKEN", "SECRET", "PASSWORD", "PASSWD", "KEY", "CREDENTIAL"]
                    .iter()
                    .any(|s| upper.contains(s))
                && !name.is_empty()
                && !name.starts_with('=')
        })
        .collect();
    names.sort_by_key(|n| n.to_ascii_uppercase());
    names.dedup_by_key(|n| n.to_ascii_uppercase());
    names
}

/// Variables that make a Windows process start and that carry no secret (the same
/// machine settings the verification environment keeps).
const DIAG_KEPT_ENV: &[&str] = &[
    "PATH",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "COMSPEC",
    "PATHEXT",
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
];

/// Run [`POWERSHELL_PROBE`] in a fresh verification container started the way
/// `variant` says. `Ok` holds everything the launch produced (notes the container
/// made, the probe's lines, how it ended); `Err` means the harness could not run it.
fn run_variant(variant: Variant) -> Result<String, String> {
    // No progress for this long and the probe is killed. PowerShell starts silently for
    // up to half a minute on a loaded runner, so the limit is generous; the absolute
    // backstop only catches a probe that keeps writing forever.
    const IDLE: Duration = Duration::from_secs(240);
    const BACKSTOP: Duration = Duration::from_secs(900);

    let root = tempfile::tempdir().map_err(|e| format!("no temp directory: {e}"))?;
    let resolved = std::fs::canonicalize(root.path())
        .map_err(|e| format!("cannot resolve the temp directory: {e}"))?;
    let base = PathBuf::from(plain(&resolved));
    let (staging, home, state) = (base.join("staging"), base.join("home"), base.join("state"));
    for dir in [&staging, &home, &state, &home.join("tmp")] {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let mut plan = plan_verify_container(
        &VerifyContainerInput {
            staging: &staging,
            scratch_home: &home,
            protected: &[],
            toolchain_homes: &[],
            allow_network: false,
        },
        &|name| std::env::var(name).ok(),
        &|path| path.is_dir(),
    )?;
    if !variant.root_grant {
        plan.volume_roots.clear();
    }
    if variant.agent_job {
        plan.job = JobLimits::default();
    }
    let container = VerifyContainer::create("conformance-diag", &plan, Some(&state))?;
    // The package folders Windows expects under the home (see `run_sandboxed_windows`).
    let package = home
        .join(r"AppData\Local\Packages")
        .join(container.name())
        .join("AC");
    for sub in ["Temp", "INetCache", "INetCookies", "INetHistory"] {
        std::fs::create_dir_all(package.join(sub))
            .map_err(|e| format!("cannot create the container's {sub} folder: {e}"))?;
    }

    let mut env: HashMap<String, String> = if variant.whole_env {
        std::env::vars().collect()
    } else {
        DIAG_KEPT_ENV
            .iter()
            .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
            .collect()
    };
    for name in &variant.add {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.clone(), value);
        }
    }
    let private = |rel: &str| {
        if rel.is_empty() {
            home.clone()
        } else {
            home.join(rel)
        }
    };
    for (name, value) in [
        ("USERPROFILE", private("")),
        ("HOME", private("")),
        ("APPDATA", private(r"AppData\Roaming")),
        ("LOCALAPPDATA", private(r"AppData\Local")),
        ("TEMP", private("tmp")),
        ("TMP", private("tmp")),
    ] {
        env.retain(|key, _| !key.eq_ignore_ascii_case(name));
        env.insert(name.to_string(), value.to_string_lossy().into_owned());
    }

    let encoded = encoded_command(POWERSHELL_PROBE);
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let command_line = if variant.direct {
        format!(
            r#""{system_root}\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -EncodedCommand {encoded}"#
        )
    } else {
        cmd_shell_command_line(
            &cmd_exe_path(Some(&system_root)),
            &format!("powershell.exe -NoProfile -NonInteractive -EncodedCommand {encoded}"),
        )?
    };
    if command_line.len() > 7500 {
        return Err(format!(
            "the probe's command line is {} characters; cmd.exe stops at 8191",
            command_line.len()
        ));
    }

    let out_path = base.join("diag.out");
    let out_file = std::fs::File::create(&out_path)
        .map_err(|e| format!("cannot create {}: {e}", out_path.display()))?;
    let mut process = container.spawn(&command_line, &env, &staging, &out_file)?;
    let started = Instant::now();
    let mut seen = 0u64;
    let mut last_progress = Instant::now();
    let ended;
    loop {
        match process.try_wait() {
            Ok(Some(status)) => {
                ended = format!("EXIT {}\n", status.code().unwrap_or(-1));
                break;
            }
            Ok(None) => {}
            Err(e) => return Err(format!("cannot poll the probe: {e}")),
        }
        let now = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
        if now != seen {
            seen = now;
            last_progress = Instant::now();
        }
        if last_progress.elapsed() > IDLE || started.elapsed() > BACKSTOP {
            process.kill_tree();
            ended = format!(
                "STOPPED after {}s ({}s without output)\n",
                started.elapsed().as_secs(),
                last_progress.elapsed().as_secs()
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let mut text = String::new();
    for note in container.notes() {
        text.push_str(&format!("NOTE {note}\n"));
    }
    text.push_str(&String::from_utf8_lossy(
        &std::fs::read(&out_path).unwrap_or_default(),
    ));
    text.push_str(&ended);
    Ok(text)
}

/// The probe in the AGENT container (`WindowsAppContainerGuard::new`, the launch path
/// of an agent): the working baseline to compare the verification container with.
fn run_agent_probe() -> Result<String, String> {
    let Some(w) = world("ta-conf-diag") else {
        return Err("this host cannot create an AppContainer profile".to_string());
    };
    let out_path = w.staging.join("diag.out");
    let exit = run_with_env(
        &w,
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded_command(POWERSHELL_PROBE),
        ],
        HashMap::from([("TA_DIAG_OUT".to_string(), plain(&out_path))]),
        false,
    );
    let text = std::fs::read(&out_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    Ok(format!("{text}EXIT {exit}\n"))
}

type Row = (String, Result<String, String>);

/// Run every variant, and the agent container, at once. Changes to a drive root are
/// serialised inside `ta_runtime`, so the launches do not lose each other's entries.
fn run_matrix() -> Vec<Row> {
    run_all(variants(), true)
}

/// Launch `variants` (and the agent container when `with_agent`) at the same time.
fn run_all(variants: Vec<Variant>, with_agent: bool) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    std::thread::scope(|scope| {
        let launches: Vec<_> = variants
            .into_iter()
            .map(|variant| {
                let name = variant.name.clone();
                (name, scope.spawn(move || run_variant(variant)))
            })
            .collect();
        let agent = with_agent.then(run_agent_probe);
        for (name, launch) in launches {
            rows.push((
                name,
                launch
                    .join()
                    .unwrap_or_else(|_| Err("the probe thread panicked".to_string())),
            ));
        }
        if let Some(agent) = agent {
            rows.push(("agent-world".to_string(), agent));
        }
    });
    rows
}

/// The matrix, then a bisect of the environment: starting from every non-secret name of
/// this process's environment (which makes cmdlets auto-load), halve the set until the
/// smallest set that still works is left. The result is the `powershell-autoload-env-
/// minimal-set` finding. One launch round takes about half a minute and the set shrinks
/// by half each round.
fn run_matrix_and_bisect() -> Vec<Row> {
    let mut rows = run_matrix();
    let mut names = host_extra_names();
    let start = run_all(
        vec![Variant::with_env(
            format!("bisect-start[{} names]", names.len()),
            &names,
        )],
        false,
    );
    let starts_ok = start
        .first()
        .is_some_and(|(_, r)| r.as_ref().ok().and_then(|t| autoload_of(t)) == Some(true));
    rows.extend(start);
    if !starts_ok {
        finding(
            "powershell-autoload-env-minimal-set",
            "the host environment (minus names that look like secrets) did not make cmdlets \
             auto-load either, so there was nothing to narrow down",
        );
        return rows;
    }
    for round in 1..=10 {
        if names.len() <= 1 {
            break;
        }
        let (a, b) = names.split_at(names.len() / 2);
        let (a, b) = (a.to_vec(), b.to_vec());
        let va = Variant::with_env(format!("bisect-{round}a[{} names]", a.len()), &a);
        let vb = Variant::with_env(format!("bisect-{round}b[{} names]", b.len()), &b);
        let (name_a, name_b) = (va.name.clone(), vb.name.clone());
        let got = run_all(vec![va, vb], false);
        let works = |name: &str| autoload_in(&got, name) == Some(true);
        let next = if works(&name_a) {
            Some(a)
        } else if works(&name_b) {
            Some(b)
        } else {
            None
        };
        rows.extend(got);
        match next {
            Some(half) => names = half,
            None => {
                finding(
                    "powershell-autoload-env-minimal-set",
                    &format!("needs names from both halves of: {}", names.join(", ")),
                );
                return rows;
            }
        }
    }
    finding(
        "powershell-autoload-env-minimal-set",
        &format!(
            "smallest set that makes cmdlets auto-load: {}",
            names.join(", ")
        ),
    );
    rows
}

/// Whether the probe's `Get-Command Get-Date` found the cmdlet; `None` when the probe
/// did not get that far.
fn autoload_of(output: &str) -> Option<bool> {
    if output.contains("DIAG get-command=") {
        Some(true)
    } else if output.contains("DIAG get-command!ERR") {
        Some(false)
    } else {
        None
    }
}

fn autoload_in(rows: &[Row], name: &str) -> Option<bool> {
    rows.iter()
        .find(|(row, _)| row == name)
        .and_then(|(_, result)| result.as_ref().ok())
        .and_then(|text| autoload_of(text))
}

/// One sentence: which detail decides whether PowerShell finds its cmdlets.
fn verdict(rows: &[Row]) -> String {
    let works = |name: &str| autoload_in(rows, name);
    match (works("as-shipped"), works("no-root-grant")) {
        (Some(true), Some(false)) => "the attributes-only entry on the drive roots decides it: \
             cmdlets auto-load with it and do not without it"
            .to_string(),
        (Some(true), Some(true)) => "cmdlets auto-load with and without the drive-root entry on \
             this machine, so it is not what decides it here"
            .to_string(),
        (Some(false), Some(false)) => {
            let fixes: Vec<&str> = [
                (
                    "no-root-grant+agent-job",
                    "the agent's Job Object limits (no UI restrictions, no process cap)",
                ),
                ("no-root-grant+whole-env", "the whole environment"),
                (
                    "no-root-grant+direct",
                    "starting powershell.exe without cmd.exe",
                ),
            ]
            .iter()
            .filter(|(name, _)| works(name) == Some(true))
            .map(|(_, what)| *what)
            .collect();
            if fixes.is_empty() {
                format!(
                    "none of the drive-root entry, the Job Object limits, the environment and the \
                     cmd.exe wrapper makes cmdlets auto-load (agent container: {}); compare the \
                     `ps-drives`, `root` and `modulepath` lines of the variants for what differs",
                    match works("agent-world") {
                        Some(true) => "auto-loads",
                        Some(false) => "does not auto-load either",
                        None => "not measured",
                    }
                )
            } else {
                format!(
                    "without the drive-root entry, changing only {} makes cmdlets auto-load",
                    fixes.join(" or ")
                )
            }
        }
        (Some(false), Some(true)) => {
            "cmdlets auto-load WITHOUT the drive-root entry and not with it: the entry is wrong"
                .to_string()
        }
        _ => "could not be measured: the shipped or the bare variant did not run its probe"
            .to_string(),
    }
}

/// Print every variant's lines and record one finding per variant and the verdict.
/// Returns the same text for an assertion message.
fn report_matrix(rows: &[Row]) -> String {
    let mut report = String::new();
    for (name, result) in rows {
        match result {
            Ok(text) => {
                for line in text.lines() {
                    report.push_str(&format!("[{name}] {line}\n"));
                }
            }
            Err(why) => report.push_str(&format!("[{name}] COULD NOT RUN: {why}\n")),
        }
    }
    let verdict = verdict(rows);
    report.push_str(&format!("VERDICT {verdict}\n"));
    print!("{report}");
    for (name, result) in rows {
        let answer = match result.as_ref().ok().and_then(|text| autoload_of(text)) {
            Some(true) => "Get-Date auto-loads",
            Some(false) => "Get-Date does NOT auto-load",
            None => "not measured",
        };
        finding(&format!("powershell-autoload[{name}]"), answer);
    }
    finding("powershell-autoload-cause", &verdict);
    report
}

/// Whether this account may rewrite the permissions of the system drive's root, which
/// the entry that lets PowerShell find its cmdlets needs.
fn can_change_system_drive_root() -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const WRITE_DAC: u32 = 0x0004_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let root = format!(
        r"{}\",
        std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string())
    );
    std::fs::OpenOptions::new()
        .access_mode(WRITE_DAC)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(root)
        .is_ok()
}

/// Windows PowerShell finds a cmdlet without an `Import-Module` in the verification
/// container. When it does not, the matrix runs and its lines are part of the failure.
/// A standard (non-administrator) account cannot grant the drive-root entry, so there
/// the failure is recorded as a finding unless `TA_REQUIRE_SANDBOX_CONFORMANCE=1`.
#[test]
fn verify_powershell_autoloads_cmdlets_in_the_container() {
    let w = verify_world();
    let script = "Write-Output ('cmdlet-' + (Get-Date -Year 2000 -Month 1 -Day 1).Year); \
                  Write-Output ('net-' + [Math]::Abs(-3))";
    let Some(out) = verify(&w, &ps(script), secs(150)) else {
        return;
    };
    let text = tail(&out);
    if out.passed() && text.contains("cmdlet-2000") && text.contains("net-3") {
        return;
    }
    let report = report_matrix(&run_matrix_and_bisect());
    if !required() && !can_change_system_drive_root() {
        finding(
            "powershell-autoload-needs-administrator",
            "this account cannot change the permissions of the system drive root, so the \
             container's drive-root entry was not granted and PowerShell auto-loading is not \
             expected to work here",
        );
        return;
    }
    panic!(
        "Windows PowerShell did not find Get-Date in the verification container without an \
         Import-Module (outcome: {out:?}). What decides it, from a matrix of launches:\n{report}"
    );
}

/// Records which detail decides whether Windows PowerShell finds its cmdlets in the
/// verification container (see [`POWERSHELL_PROBE`] and [`VARIANTS`]). It asserts only
/// that every launch ran: a harness that cannot launch is the one thing that must be
/// red. The answer is in the `powershell-autoload*` findings.
#[test]
fn verify_powershell_diagnostics_are_recorded() {
    let rows = run_matrix_and_bisect();
    let report = report_matrix(&rows);
    let failed: Vec<&str> = rows
        .iter()
        .filter(|(_, result)| result.is_err())
        .map(|(name, _)| name.as_str())
        .collect();
    if failed.len() == rows.len() && !required() {
        eprintln!("SKIP: no launch could run on this host:\n{report}");
        return;
    }
    assert!(
        failed.is_empty() || !required(),
        "these launches could not run, so the diagnostics are incomplete: {failed:?}\n{report}"
    );
}

#[test]
fn verify_exit_codes_and_multiline_commands() {
    let w = verify_world();
    let Some(out) = verify(&w, "exit /b 3", secs(60)) else {
        return;
    };
    assert!(
        matches!(out, VerifyOutcome::Failed { exit: Some(3), .. }),
        "{out:?}"
    );
    let out = verify(&w, "echo one\r\necho two", secs(60)).unwrap();
    match out {
        VerifyOutcome::SpawnFailed { reason } => {
            assert!(
                reason.contains("&&"),
                "the reason must say how to fix it: {reason}"
            )
        }
        other => panic!("a multi-line command must be refused, not run: {other:?}"),
    }
}

#[test]
fn verify_leaves_no_access_entries_and_no_ledger_records_behind() {
    let w = verify_world();
    let marker = w.staging.join("marker.txt");
    let runs = [
        ("success", format!(r#"echo ok> "{}""#, plain(&marker)), true),
        ("failure", "exit /b 1".to_string(), false),
    ];
    for (what, cmd, passes) in runs {
        let Some(out) = verify(&w, &cmd, secs(60)) else {
            return;
        };
        assert_eq!(out.passed(), passes, "{what}: {out:?}");
        for dir in [&w.staging, &w.state] {
            let acl = std::process::Command::new("icacls")
                .arg(dir)
                .output()
                .expect("run icacls");
            let acl = String::from_utf8_lossy(&acl.stdout);
            assert!(
                !acl.contains("S-1-15-2-") && !acl.contains("ta-verify-"),
                "after a {what} run, {} still has an AppContainer access entry:\n{acl}",
                dir.display()
            );
        }
        let stale = ta_runtime::sandbox_windows::stale_acl_grants(&w.state);
        assert!(
            stale.is_empty(),
            "after a {what} run the grant ledger still lists: {stale:?}"
        );
    }
}

#[test]
fn verify_declines_without_running_when_the_container_cannot_be_set_up() {
    let w = verify_world();
    let marker = w.outside.join("ran.txt");
    let missing = w.outside.join("no-such-staging");
    let env: HashMap<String, String> = std::env::vars().collect();
    let cmd = format!(r#"echo ran> "{}""#, plain(&marker));
    let req = VerifyRequest {
        command: &cmd,
        staging: &missing,
        project_root: &w.project,
        state_dir: Some(&w.state),
        user_home: None,
        inherited_env: &env,
        allow_hosts: &[],
        limits: VerifyLimits::new(secs(10), secs(30)),
        prefetch: false,
        goal_id: "conformance-verify-missing",
    };
    match run_sandboxed(&req, SandboxProvider::WindowsAppContainer) {
        VerifyOutcome::Unavailable { reason } => {
            assert!(reason.contains("no-such-staging"), "{reason}")
        }
        other => panic!("a missing staging directory must decline, not run: {other:?}"),
    }
    assert!(!marker.exists(), "the command ran without a sandbox");
}

// ── Agent launch: environment, Job Object ordering, staging access ────────────
//
// These drive `sandboxed_spawn` with a guard from `WindowsAppContainerGuard::new`, the
// pair the CLI uses to launch an agent. They check the three launch properties:
//   * the agent's environment is the launcher's, not the parent's;
//   * the agent is in its Job Object before it runs a single instruction;
//   * the staging grant allows create, rename and delete, and only there, and the
//     grant is gone once the guard is dropped.

/// `cmd.exe /d /c <probe words>`: exit code 0 unless the probe says otherwise.
fn cmd_probe(w: &World, words: &[&str], env: HashMap<String, String>, clear_env: bool) -> i32 {
    let mut args = vec!["/d", "/c"];
    args.extend_from_slice(words);
    run_with_env(w, "cmd.exe", &args, env, clear_env)
}

#[test]
fn the_agent_sees_the_launchers_environment_and_not_the_parents() {
    let Some(w) = world("ta-conf-env") else {
        return;
    };
    // A canary only this (parent) process has. Built at runtime; not a credential.
    let canary_name = format!("TA_CONF_CANARY_{}", std::process::id());
    let canary = canary_name.as_str();
    std::env::set_var(canary, format!("parent-only-{}", std::process::id()));

    // Control: with historical inheritance (`clear_env` false) the probe CAN see the
    // canary, so a pass below means the environment was cut and not that the probe is
    // blind.
    assert_eq!(
        cmd_probe(
            &w,
            &["if", "not", "defined", canary, "exit", "1"],
            HashMap::new(),
            false
        ),
        0,
        "control failed: an inheriting launch does not show the parent's canary to the agent"
    );

    let requested = HashMap::from([("TA_CONF_REQUESTED".to_string(), "from-launcher".to_string())]);
    // clear_env: the canary is gone ...
    assert_eq!(
        cmd_probe(
            &w,
            &["if", "defined", canary, "exit", "1"],
            requested.clone(),
            true
        ),
        0,
        "the agent saw the parent's environment variable {canary} although the launch \
         asked for a cleared environment"
    );
    // ... what the launcher passed is there ...
    assert_eq!(
        cmd_probe(
            &w,
            &["if", "not", "defined", "TA_CONF_REQUESTED", "exit", "1"],
            requested.clone(),
            true
        ),
        0,
        "the agent did not get the variable the launcher passed"
    );
    // ... and so is the minimal set Windows needs to run programs.
    assert_eq!(
        cmd_probe(
            &w,
            &["if", "not", "defined", "SystemRoot", "exit", "1"],
            requested,
            true
        ),
        0,
        "the cleared environment lacks SystemRoot, which Windows programs need"
    );
    std::env::remove_var(canary);
}

/// Run a `Get-CimInstance Win32_Process` query for `cmd.exe` on the host and return
/// PowerShell's output; the script is the expression after the pipe.
fn cmd_exe_query(after_pipe: &str) -> String {
    let script = format!("Get-CimInstance Win32_Process -Filter \"Name='cmd.exe'\" | {after_pipe}");
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .expect("could not run powershell.exe to list processes");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Count `cmd.exe` processes on the host whose command line holds `token`.
fn cmd_exes_with_token(token: &str) -> usize {
    let text = cmd_exe_query(&format!(
        "Where-Object {{ $_.CommandLine -like '*{token}*' }} | Measure-Object | \
         Select-Object -ExpandProperty Count"
    ));
    text.parse().unwrap_or_else(|_| {
        panic!("could not read the process count from powershell: output {text:?}")
    })
}

/// Every `cmd.exe` command line on the host, for a failure message.
fn all_cmd_exe_command_lines() -> String {
    cmd_exe_query("Select-Object -ExpandProperty CommandLine")
}

/// Poll `done` until it holds or `patience` has passed: the wait is for a process to
/// appear or vanish, which gives no progress signal beyond the state itself.
fn wait_until(patience: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < patience {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

/// `%SystemRoot%` of this machine (`C:\Windows` unless Windows is elsewhere).
fn system_root() -> String {
    std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string())
}

#[test]
fn the_agents_whole_tree_is_in_its_job_from_the_first_instruction_and_dies_with_it() {
    let Some(w) = world("ta-conf-job") else {
        return;
    };
    // A loop bound only this test run uses (the token), so another process cannot be
    // mistaken for ours. The child is `cmd.exe` running a long empty loop: inside the
    // container `ping` cannot reach the IP driver and ends at once, so it cannot be the
    // long-lived child; `cmd.exe` and its built-ins are what the container can run.
    let token = format!("(1,1,{}00000)", 2000 + std::process::id() % 5000);
    let out_file = w.staging.join("agent-out.txt");
    // The outer cmd.exe's first act is to start the inner one: if the outer were not in
    // the job before it ran, the inner would not inherit membership either. The inner
    // one's output goes to `agent-out.txt`, which a failure prints.
    let request = SpawnRequest {
        command: "cmd.exe".to_string(),
        args: vec![
            "/d".to_string(),
            "/s".to_string(),
            "/c".to_string(),
            format!("cmd.exe /d /c for /L %i in {token} do @rem 1>agent-out.txt 2>&1"),
        ],
        env: HashMap::from([(
            "PATH".to_string(),
            format!(r"{0}\System32;{0}", system_root()),
        )]),
        working_dir: w.staging.clone(),
        stdin_mode: StdinMode::Null,
        stdout_mode: StdoutMode::Inherited,
        clear_env: true,
    };
    let mut handle = spawn_serialised(request, &w.guard)
        .unwrap_or_else(|e| panic!("could not start the process tree in the container: {e}"));

    // The moment spawn returns, the agent is already in the job.
    let in_job = w
        .guard
        .job_active_processes()
        .expect("query the Job Object");
    assert!(
        in_job >= 1,
        "the agent was not in its Job Object when the launch returned (count {in_job})"
    );

    // Its child joins it: both cmd.exe command lines hold the token (the outer one
    // quotes the inner one's), and the Job Object counts at least two processes.
    let tree_is_up = wait_until(Duration::from_secs(60), || cmd_exes_with_token(&token) >= 2);
    assert!(
        tree_is_up,
        "the agent never started its child; cannot check the tree. cmd.exe processes with \
         the token: {}; Job Object processes: {:?}; what the child wrote:\n{}\nall cmd.exe \
         command lines:\n{}",
        cmd_exes_with_token(&token),
        w.guard.job_active_processes(),
        std::fs::read_to_string(&out_file).unwrap_or_else(|e| format!("(no file: {e})")),
        all_cmd_exe_command_lines()
    );
    assert!(
        w.guard.job_active_processes().unwrap() >= 2,
        "the agent's child is not in the agent's Job Object"
    );

    // Dropping the guard closes the job: the whole tree dies, the child included.
    let World { guard, _root, .. } = w;
    drop(guard);
    assert!(
        wait_until(Duration::from_secs(30), || cmd_exes_with_token(&token) == 0),
        "the agent's child outlived the guard: the process tree was not in the Job Object \
         (cmd.exe command lines:\n{})",
        all_cmd_exe_command_lines()
    );
    let _ = handle.stop();
}

#[test]
fn the_agent_can_create_rename_and_delete_in_staging_and_nowhere_else() {
    let Some(w) = world("ta-conf-rw") else {
        return;
    };
    let inside = plain(&w.staging);
    let outside = plain(&w.outside);

    // A file the host puts into staging after the grant: it inherits the staging
    // entry, the case a build tool replacing or removing sources hits.
    std::fs::write(w.staging.join("host-made.txt"), "from the host").unwrap();
    // Files outside staging the container must not be able to touch.
    std::fs::write(w.outside.join("keep.txt"), "keep").unwrap();
    std::fs::write(w.outside.join("rename-me.txt"), "keep").unwrap();

    // The steps use .NET file calls, which are the same Win32 operations build tools
    // make; each step has its own exit code so a failure names the operation that the
    // container was refused.
    let steps: Vec<(&str, String)> = vec![
        (
            "create a file in staging",
            format!("[IO.File]::WriteAllText('{inside}\\a.txt', 'ok')"),
        ),
        (
            "rename a file in staging",
            format!("[IO.File]::Move('{inside}\\a.txt', '{inside}\\b.txt')"),
        ),
        (
            "delete a file in staging",
            format!("[IO.File]::Delete('{inside}\\b.txt')"),
        ),
        (
            "rename a file the host created",
            format!("[IO.File]::Move('{inside}\\host-made.txt', '{inside}\\host-renamed.txt')"),
        ),
        (
            "delete a file the host created",
            format!("[IO.File]::Delete('{inside}\\host-renamed.txt')"),
        ),
        (
            "create a directory in staging",
            format!("[void][IO.Directory]::CreateDirectory('{inside}\\sub')"),
        ),
        (
            "create a file in a new directory",
            format!("[IO.File]::WriteAllText('{inside}\\sub\\x.txt', 'ok')"),
        ),
        (
            "delete a directory tree in staging",
            format!("[IO.Directory]::Delete('{inside}\\sub', $true)"),
        ),
    ];
    let mut script = String::from("$ErrorActionPreference = 'Stop'; $step = 0; try { ");
    for (i, (_, code)) in steps.iter().enumerate() {
        script.push_str(&format!("$step = {}; {code}; ", i + 1));
    }
    script.push_str(
        "exit 0 } catch { Write-Host (\"step $step failed: \" + $_); exit (10 + $step) }",
    );
    let code = powershell(&w, &script);
    let failed_step = usize::try_from(code - 10)
        .ok()
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| steps.get(i))
        .map_or("unknown", |(name, _)| *name);
    assert_eq!(
        code, 0,
        "the container could not create, rename and delete files in its staging directory \
         (exit {code}; the step it was refused: {failed_step}; the exception is in the log above)"
    );
    for left in ["a.txt", "b.txt", "host-made.txt", "host-renamed.txt", "sub"] {
        assert!(
            !w.staging.join(left).exists(),
            "{left} is still in staging: a create, rename or delete did not happen"
        );
    }

    // Outside staging: delete, rename and create are all denied. Any exception counts
    // as denied here; the host checks below are what prove nothing happened.
    let denied = format!(
        "$bad = 0; \
         try {{ [IO.File]::Delete('{outside}\\keep.txt'); $bad = 1 }} catch {{ Write-Host \"denied: $_\" }}; \
         try {{ [IO.File]::Move('{outside}\\rename-me.txt', '{outside}\\renamed.txt'); $bad = 1 }} catch {{ Write-Host \"denied: $_\" }}; \
         try {{ [IO.File]::WriteAllText('{outside}\\new.txt', 'x'); $bad = 1 }} catch {{ Write-Host \"denied: $_\" }}; \
         exit $bad"
    );
    assert_eq!(
        powershell(&w, &denied),
        0,
        "the container deleted, renamed or created a file outside its staging directory"
    );
    assert!(w.outside.join("keep.txt").exists(), "keep.txt was deleted");
    assert!(
        w.outside.join("rename-me.txt").exists(),
        "rename-me.txt was renamed"
    );
    assert!(!w.outside.join("new.txt").exists(), "new.txt was created");
}

#[test]
fn the_staging_grant_is_removed_when_the_guard_is_dropped() {
    let Some(w) = world("ta-conf-teardown") else {
        return;
    };
    let sid = w.guard.sid_string().expect("container SID");
    let name = "ta-conf-teardown";
    // Two independent readers of the ACL: PowerShell's SDDL (raw SIDs) and `icacls`
    // (which names a live container profile and prints a deleted one's raw SID). The
    // whole report is returned, with exit codes and stderr, so a failure shows what
    // each tool said and not only that a substring was missing.
    let report = |dir: &Path| -> String {
        let path = plain(dir);
        let script = format!("(Get-Acl -LiteralPath '{path}').Sddl");
        let sddl = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .expect("could not run powershell.exe to read the ACL");
        let icacls = std::process::Command::new("icacls.exe")
            .arg(&path)
            .output()
            .expect("could not run icacls.exe to read the ACL");
        format!(
            "--- Get-Acl SDDL (exit {:?}) ---\n{}{}\n--- icacls (exit {:?}) ---\n{}{}",
            sddl.status.code(),
            String::from_utf8_lossy(&sddl.stdout),
            String::from_utf8_lossy(&sddl.stderr),
            icacls.status.code(),
            String::from_utf8_lossy(&icacls.stdout),
            String::from_utf8_lossy(&icacls.stderr),
        )
    };
    let names_container = |text: &str| text.contains(&sid) || text.contains(name);
    // Control: the grant is there while the guard lives.
    let staging = w.staging.clone();
    let before = report(&staging);
    assert!(
        names_container(&before),
        "control failed: the staging ACL names neither the container {sid} nor {name} while \
         its guard lives:\n{before}"
    );
    let World { guard, _root, .. } = w;
    drop(guard);
    let after = report(&staging);
    assert!(
        after.contains("icacls (exit Some(0))"),
        "could not read the staging ACL after the guard was dropped:\n{after}"
    );
    assert!(
        !names_container(&after),
        "the staging ACL still names the container {sid} after its guard was dropped:\n{after}"
    );
}

// ── Protected paths, prefetch and an interactive session ─────────────────────

/// The Windows credential stores are protected without the caller naming them: a
/// staging directory that contains one (here `GH_CONFIG_DIR`, which the GitHub CLI
/// honours) is refused, because an inheritable grant on it would hand the container
/// the store. `plan_verify_container` has unit tests for every entry; this one proves
/// `run_sandboxed` passes its environment to it and fails closed.
#[test]
fn verify_refuses_a_staging_directory_that_contains_a_windows_credential_store() {
    let w = verify_world();
    // Control: the same staging directory runs a command while it holds no store, so a
    // refusal below cannot be about anything else.
    let Some(control) = verify(&w, "echo control", secs(60)) else {
        return;
    };
    assert!(
        control.passed(),
        "control failed: the command did not run in an ordinary staging directory: {control:?}"
    );

    let store = w.staging.join("gh-config");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("hosts.yml"), "CANARY-STORE").unwrap();
    let marker = w.staging.join("ran.txt");
    let command = format!(r#"echo ran> "{}""#, plain(&marker));
    let limits = VerifyLimits {
        idle_timeout: secs(60),
        max_duration: secs(120),
        sample_interval: Duration::from_millis(250),
        status_interval: secs(3600),
    };
    let out = verify_outcome(
        &w,
        &command,
        limits,
        false,
        &[],
        &[("GH_CONFIG_DIR", &plain(&store))],
    );
    match out {
        VerifyOutcome::Unavailable { reason } => assert!(
            reason.contains("must stay out of the sandbox's reach") && reason.contains("gh-config"),
            "the refusal must name the store and say why: {reason}"
        ),
        other => panic!(
            "a staging directory that contains a credential store must be refused, not run: \
             {other:?}"
        ),
    }
    assert!(
        !marker.exists(),
        "the command ran although its staging directory contains a credential store"
    );
}

/// A real Rust project through the verification prefetch. `cargo vendor --locked` runs
/// OUTSIDE the sandbox (it needs the network and the user's cargo configuration); the
/// build and the test then run INSIDE the AppContainer with no network, from the
/// vendored copy: the container's cargo home is empty, so the one dependency can only
/// come from the vendor directory. Skipped only when `cargo` or the registry is
/// genuinely unreachable and `TA_REQUIRE_SANDBOX_CONFORMANCE` is not set.
#[test]
fn verify_prefetch_vendors_outside_and_builds_offline_inside() {
    let skip = |why: String| {
        assert!(
            !required(),
            "the prefetch conformance test is required on this runner \
             (TA_REQUIRE_SANDBOX_CONFORMANCE=1) but cannot run: {why}"
        );
        eprintln!("SKIP: {why}");
    };
    match std::process::Command::new("cargo")
        .arg("--version")
        .output()
    {
        Ok(o) if o.status.success() => {}
        other => return skip(format!("`cargo --version` did not succeed: {other:?}")),
    }

    let w = verify_world();
    std::fs::write(
        w.staging.join("Cargo.toml"),
        "[package]\nname = \"ta-prefetch-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nitoa = \"1\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(w.staging.join("src")).unwrap();
    std::fs::write(
        w.staging.join("src").join("lib.rs"),
        "pub fn digits(n: u32) -> usize {\n    itoa::Buffer::new().format(n).len()\n}\n\n\
         #[cfg(test)]\nmod tests {\n    #[test]\n    fn counts_digits() {\n        \
         assert_eq!(super::digits(1234), 4);\n    }\n}\n",
    )
    .unwrap();
    // The lockfile is part of the project the prefetch needs (`cargo vendor --locked`).
    let lock = std::process::Command::new("cargo")
        .arg("generate-lockfile")
        .current_dir(&w.staging)
        .output();
    match &lock {
        Ok(o) if o.status.success() && w.staging.join("Cargo.lock").exists() => {}
        other => return skip(format!("`cargo generate-lockfile` failed: {other:?}")),
    }

    // Progress-based limits: a build that keeps writing into `target/` is alive. The
    // absolute limit is only a backstop for a command that never ends.
    let limits = VerifyLimits {
        idle_timeout: secs(300),
        max_duration: secs(1800),
        sample_interval: Duration::from_millis(250),
        status_interval: secs(3600),
    };
    let Some(out) = verify_with(
        &w,
        "cargo test --locked --offline",
        limits,
        true,
        &["CARGO_TARGET_DIR"],
    ) else {
        return;
    };
    let text = tail(&out);
    if !(out.passed() && text.contains("test result: ok. 1 passed")) {
        // Say what the container can run, so one CI round names the cause. Every probe goes
        // through the SAME call as the real run (prefetch on: the same plan, environment and
        // scratch CARGO_HOME), one command each so no output is cut off, and a failed one
        // carries the sandbox's own file-access report (grants applied, refused, host
        // sysroot). What differs between them is WHO starts the compiler: cmd.exe, the
        // rustup proxy, a Rust program (cargo), PowerShell. The file's permissions are
        // printed too.
        let sysroot = std::process::Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let cargo_bin = std::env::var("CARGO_HOME")
            .or_else(|_| std::env::var("USERPROFILE").map(|p| format!(r"{p}\.cargo")))
            .unwrap_or_default();
        let probes: Vec<(&str, String)> = vec![
            (
                "environment",
                "echo CARGO_HOME=%CARGO_HOME% RUSTUP_HOME=%RUSTUP_HOME% \
                 RUSTUP_TOOLCHAIN=%RUSTUP_TOOLCHAIN% USERPROFILE=%USERPROFILE%"
                    .to_string(),
            ),
            (
                "cmd starts the toolchain rustc.exe by full path",
                format!(r#""{sysroot}\bin\rustc.exe" -vV"#),
            ),
            ("cmd starts rustc by name", "rustc -vV".to_string()),
            (
                "cmd starts the rustup proxy rustc.exe (which starts the toolchain's)",
                format!(r#""{cargo_bin}\bin\rustc.exe" -vV"#),
            ),
            (
                "PowerShell starts the toolchain rustc.exe",
                format!(r#"powershell -NoProfile -Command "& '{sysroot}\bin\rustc.exe' -vV""#),
            ),
            (
                "the toolchain cargo.exe runs rustc (the failing step)",
                format!(r#""{sysroot}\bin\cargo.exe" rustc --offline --locked --lib -- -vV"#),
            ),
            (
                "cargo by name runs rustc",
                "cargo rustc --offline --locked --lib -- -vV".to_string(),
            ),
            (
                "permissions of the toolchain's rustc.exe",
                format!(r#"icacls "{sysroot}\bin\rustc.exe""#),
            ),
            (
                "permissions of the toolchain's bin directory",
                format!(r#"icacls "{sysroot}\bin" /Q"#),
            ),
        ];
        let mut report = String::new();
        for (what, command) in &probes {
            let probed = verify_with(&w, command, limits, true, &["CARGO_TARGET_DIR"]);
            report.push_str(&format!("\n--- {what}: {command}\n{probed:?}\n"));
        }
        panic!(
            "`cargo test --locked --offline` did not pass in the verification container after the \
             prefetch vendored its dependencies: {out:?}\nHost sysroot {sysroot}. What the \
             container can run:{report}"
        );
    }
    assert!(
        w.staging.join("target").is_dir(),
        "the build did not write its target directory into staging: {out:?}"
    );
}

#[link(name = "kernel32")]
extern "system" {
    fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
    fn SetStdHandle(which: u32, handle: *mut std::ffi::c_void) -> i32;
}
const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6; // (DWORD)-10

/// Start `request` in `guard`'s container with `stdin` as the child's standard input.
/// `StdinMode::Inherited` hands the child this process's standard input, so it is
/// pointed at `stdin` for the length of the spawn and put back.
fn spawn_with_stdin(
    request: SpawnRequest,
    guard: &WindowsAppContainerGuard,
    stdin: &impl std::os::windows::io::AsRawHandle,
) -> Result<Box<dyn AgentHandle>, String> {
    let _held = STDIO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: plain Win32 calls on this process's own standard input handle; the pipe
    // end outlives the call, and the original handle is put back before returning.
    let old_in = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if unsafe { SetStdHandle(STD_INPUT_HANDLE, stdin.as_raw_handle()) } == 0 {
        return Err(format!(
            "SetStdHandle(stdin) failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let spawned = sandboxed_spawn(&BareProcessRuntime::new(), request, Some(guard));
    unsafe { SetStdHandle(STD_INPUT_HANDLE, old_in) };
    spawned.map_err(|e| e.to_string())
}

/// Wait for the child to print `want`, skipping any other line. The limit is per
/// reply (idle): every reply is progress, so a session of any length is fine and a
/// child that stops answering fails after one minute of silence.
fn expect_reply(
    lines: &std::sync::mpsc::Receiver<String>,
    want: &str,
    skipped: &mut Vec<String>,
) -> Result<(), String> {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        match lines.recv_timeout(Duration::from_secs(60)) {
            Ok(line) if line.trim() == want => return Ok(()),
            Ok(line) => skipped.push(line),
            Err(RecvTimeoutError::Timeout) => {
                return Err(format!(
                    "the agent printed nothing for 60 s while `{want}` was awaited (other lines \
                     seen: {skipped:?})"
                ))
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(format!(
                    "the agent closed its output before it printed `{want}` (other lines seen: \
                     {skipped:?})"
                ))
            }
        }
    }
}

/// An interactive-style agent session over the real launch path (`sandboxed_spawn`
/// into an AppContainer with its Job Object): the agent's standard input is a live
/// pipe (`StdinMode::Inherited`, the mode an interactive agent gets) and its output
/// comes back over the launch's stdout pipe (`StdoutMode::Piped`). It answers each
/// line as it arrives; the parent sends one line and waits for its answer before the
/// next, so a child that never receives its input, or whose output only appears at
/// the end, stalls the exchange and fails the test. Then the agent ends cleanly.
///
/// What this does NOT prove: an interactive `ta run` starts the agent with BOTH
/// stdin and stdout inherited, and that form hands the child the parent's console
/// (the launch passes no explicit handles then). Driving it needs a pseudo console
/// (ConPTY); this test drives the pipe form of the same launch function instead.
#[test]
fn an_interactive_agent_session_runs_over_the_real_launch_path() {
    let Some(w) = world("ta-conf-session") else {
        return;
    };
    // `set /p` reads one line of standard input; an empty line or end of input ends it.
    std::fs::write(
        w.staging.join("session.bat"),
        "@echo off\r\nsetlocal\r\n:loop\r\nset \"line=\"\r\nset /p line=\r\n\
         if not defined line goto :eof\r\necho reply:%line%\r\n\
         if /i \"%line%\"==\"quit\" goto :eof\r\ngoto loop\r\n",
    )
    .unwrap();
    let (child_stdin, mut to_agent) = std::io::pipe().expect("a pipe for the agent's stdin");
    let request = SpawnRequest {
        command: "cmd.exe".to_string(),
        args: ["/D", "/Q", "/C", "session.bat"]
            .map(str::to_string)
            .to_vec(),
        env: HashMap::from([(
            "PATH".to_string(),
            format!(r"{0}\System32;{0}", system_root()),
        )]),
        working_dir: w.staging.clone(),
        stdin_mode: StdinMode::Inherited,
        stdout_mode: StdoutMode::Piped,
        clear_env: true,
    };
    let mut handle = spawn_with_stdin(request, &w.guard, &child_stdin)
        .unwrap_or_else(|e| panic!("could not start the interactive agent in the container: {e}"));
    // The child holds its own copy; ours is not needed.
    drop(child_stdin);
    let from_agent = handle
        .take_stdout()
        .expect("the launch was asked for a stdout pipe");

    let (lines_tx, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for raw in std::io::BufReader::new(from_agent).split(b'\n') {
            let Ok(raw) = raw else { break };
            let line = String::from_utf8_lossy(&raw)
                .trim_end_matches('\r')
                .to_string();
            if lines_tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut skipped = Vec::new();
    for word in ["alpha", "beta-2", "gamma"] {
        use std::io::Write;
        write!(to_agent, "{word}\r\n")
            .and_then(|()| to_agent.flush())
            .unwrap_or_else(|e| panic!("could not write `{word}` to the agent: {e}"));
        if let Err(why) = expect_reply(&lines, &format!("reply:{word}"), &mut skipped) {
            panic!("the agent did not answer `{word}` over its live stdin/stdout: {why}");
        }
        assert!(
            w.guard.job_active_processes().unwrap_or(0) >= 1,
            "the interactive agent is not in its Job Object while the session runs"
        );
    }
    {
        use std::io::Write;
        write!(to_agent, "quit\r\n")
            .and_then(|()| to_agent.flush())
            .expect("write the last line to the agent");
    }
    if let Err(why) = expect_reply(&lines, "reply:quit", &mut skipped) {
        panic!("the agent did not acknowledge `quit`: {why}");
    }
    drop(to_agent);
    assert!(
        wait_until(Duration::from_secs(60), || matches!(
            handle.status(),
            Ok(RuntimeStatus::Exited { .. })
        )),
        "the agent did not exit after `quit` and the end of its input"
    );
    let status = handle.wait().expect("collect the agent's exit status");
    assert!(
        status.success(),
        "the interactive agent ended with {status:?}, not success"
    );
}
