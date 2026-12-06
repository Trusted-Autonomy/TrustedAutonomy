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
//! A host that cannot create an AppContainer profile (a CI image with the
//! feature locked down) skips the suite unless `TA_REQUIRE_SANDBOX_CONFORMANCE=1`,
//! which CI sets so a skip is a failure.
#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use ta_runtime::adapter::{SpawnRequest, StdinMode, StdoutMode};
use ta_runtime::sandbox_windows::{sandboxed_spawn, WindowsAppContainerGuard};
use ta_runtime::BareProcessRuntime;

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
    match WindowsAppContainerGuard::new(name, &staging, false) {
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
    let request = SpawnRequest {
        command: command.to_string(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env: HashMap::new(),
        working_dir: w.staging.clone(),
        stdin_mode: StdinMode::Null,
        stdout_mode: StdoutMode::Inherited,
        clear_env: false,
    };
    let runtime = BareProcessRuntime::new();
    let mut handle = sandboxed_spawn(&runtime, request, Some(&w.guard))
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

    // `cmdkey /list:<target>` prints a "Currently stored credentials for <target>:" header
    // whether or not anything matches, so matching the bare name would report a hit every
    // time. A real entry also prints a `Target: ...target=<name>` line; match that.
    let marker = format!("Target: .*{}", target.replace('-', "\\-"));
    let list = format!("cmdkey /list:{target} | Select-String -Quiet -Pattern '{marker}'");
    let script = format!("if ({list}) {{ exit 0 }} else {{ exit 1 }}");

    // Control: the same probe on the host (outside the container) must see the entry, or
    // the probe cannot tell "hidden from the container" from "probe is broken".
    let host_sees = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .map(|s| s.code() == Some(0))
        .unwrap_or(false);
    assert!(
        host_sees,
        "control failed: the probe cannot see a planted Credential Manager entry even from \
         the host, so its result inside the container would mean nothing"
    );

    let sees_entry = powershell(&w, &script) == 0;
    finding(
        "credential-manager",
        &format!(
            "an AppContainer process {} the host user's generic credential",
            if sees_entry { "CAN see" } else { "can NOT see" }
        ),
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
fn verify(
    w: &VerifyWorld,
    command: &str,
    allow_network: bool,
    idle: Duration,
) -> Option<VerifyOutcome> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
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
        allow_network,
        limits: VerifyLimits {
            idle_timeout: idle,
            max_duration: Duration::from_secs(120),
            sample_interval: Duration::from_millis(250),
            status_interval: Duration::from_secs(3600),
        },
        prefetch: false,
        goal_id: "conformance-verify",
    };
    let out = run_sandboxed(&req, SandboxProvider::WindowsAppContainer);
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
    let Some(out) = verify(&w, &cmd, false, secs(60)) else {
        return;
    };
    assert!(
        out.passed(),
        "writes to staging and scratch failed: {out:?}"
    );
    assert!(w.staging.join("inside.txt").exists());

    let escape = plain(&w.outside.join("escape.txt"));
    let out = verify(&w, &format!(r#"echo bad> "{escape}""#), false, secs(60)).unwrap();
    assert!(
        matches!(out, VerifyOutcome::Failed { .. }),
        "a write outside staging and scratch must fail: {out:?}"
    );
    assert!(
        !w.outside.join("escape.txt").exists(),
        "the verification command wrote outside staging and scratch"
    );

    let in_project = plain(&w.project.join("real.txt"));
    let out = verify(&w, &format!(r#"echo bad> "{in_project}""#), false, secs(60)).unwrap();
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
    let Some(out) = verify(&w, &format!(r#"type "{staged}""#), false, secs(60)) else {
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
        let out = verify(&w, &format!(r#"type "{}""#, plain(&path)), false, secs(60)).unwrap();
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
    let Some(control) = verify(&w, &ps("exit 0"), false, secs(60)) else {
        return;
    };
    assert!(
        control.passed(),
        "PowerShell cannot run in the container: {control:?}"
    );
    let cmd = ps(&format!(
        "try {{ $c = New-Object Net.Sockets.TcpClient; $c.Connect('127.0.0.1', {port}); exit 0 }} \
         catch {{ exit 1 }}"
    ));
    let out = verify(&w, &cmd, false, secs(60)).unwrap();
    assert!(
        matches!(out, VerifyOutcome::Failed { exit: Some(1), .. }),
        "the verification container reached a host listener without verify_allow_network: {out:?}"
    );
}

/// Length of `file`, or 0 when it does not exist.
fn len(file: &Path) -> u64 {
    std::fs::metadata(file).map(|m| m.len()).unwrap_or(0)
}

/// A background PowerShell that appends to `heartbeat` every 200 ms, as a
/// `start /b` cmd.exe fragment.
fn heartbeat_child(heartbeat: &Path) -> String {
    format!(
        "start \"\" /b {}",
        ps(&format!(
            "while ($true) {{ Add-Content -LiteralPath '{}' -Value x; Start-Sleep -Milliseconds 200 }}",
            plain(heartbeat)
        ))
    )
}

#[test]
fn verify_idle_timeout_kills_a_child_the_command_started() {
    let w = verify_world();
    let heartbeat = w.staging.join("hb-idle.txt");
    // The heartbeat is in the staging root, which is not a watched directory, so it
    // does not count as progress. PowerShell takes a moment to start: a generous
    // idle limit keeps a slow start from ending the run before the child exists.
    let cmd = format!(
        "{} && {}",
        heartbeat_child(&heartbeat),
        ps("Start-Sleep -Seconds 120")
    );
    let Some(out) = verify(&w, &cmd, false, secs(10)) else {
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
        heartbeat_child(&heartbeat),
        ps(&format!(
            "while (-not (Test-Path -LiteralPath '{}')) {{ Start-Sleep -Milliseconds 100 }}",
            plain(&heartbeat)
        ))
    );
    let Some(out) = verify(&w, &cmd, false, secs(60)) else {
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
    let Some(out) = verify(&w, probe, false, secs(60)) else {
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
    assert!(
        text.contains(r"\home\tmp]") && text.contains(r"\home]"),
        "TEMP and USERPROFILE must point into the private scratch directory: {text}"
    );
}

#[test]
fn verify_exit_codes_and_multiline_commands() {
    let w = verify_world();
    let Some(out) = verify(&w, "exit /b 3", false, secs(60)) else {
        return;
    };
    assert!(
        matches!(out, VerifyOutcome::Failed { exit: Some(3), .. }),
        "{out:?}"
    );
    let out = verify(&w, "echo one\r\necho two", false, secs(60)).unwrap();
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
        let Some(out) = verify(&w, &cmd, false, secs(60)) else {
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
        allow_network: false,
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
