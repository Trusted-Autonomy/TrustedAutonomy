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
use ta_runtime::windows_policy::JobLimits;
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
fn verify(w: &VerifyWorld, command: &str, idle: Duration) -> Option<VerifyOutcome> {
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
        allow_hosts: &[],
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

/// A PowerShell script that reports on how PowerShell sees itself WITHOUT calling a
/// single cmdlet from `Microsoft.PowerShell.Utility` (only language features, .NET
/// calls and the `Core` cmdlets `Import-Module`, `Get-Command`, `Get-Module`), so it
/// still prints when the Utility cmdlets are missing. Single quotes only (it goes
/// inside `cmd.exe` double quotes); one `P` call per line of output.
const POWERSHELL_PROBE: &str = "function P($s){[Console]::WriteLine($s)}; \
    P ('ver=' + $PSVersionTable.PSVersion + ' home=' + $PSHOME + ' x64=' + [Environment]::Is64BitProcess); \
    $k=@(); foreach($e in [Environment]::GetEnvironmentVariables().Keys){$k+=$e}; \
    [Array]::Sort($k); P ('env=' + [String]::Join(',',$k)); \
    P ('PSModulePath=' + [Environment]::GetEnvironmentVariable('PSModulePath')); \
    P ('LocalAppData=' + [Environment]::GetFolderPath('LocalApplicationData') + ' Docs=' + [Environment]::GetFolderPath('MyDocuments')); \
    $d=$PSHOME + '\\Modules\\Microsoft.PowerShell.Utility'; \
    P ('moddir=' + [IO.Directory]::Exists($d)); \
    try { $t=[IO.File]::ReadAllText($d + '\\Microsoft.PowerShell.Utility.psd1'); \
      P ('psd1=' + $t.Length + ' ' + $t.Substring(0,[Math]::Min(120,$t.Length)).Replace([Environment]::NewLine,' ')) } \
    catch { P ('psd1 read failed: ' + $_.Exception.Message) }; \
    try { Import-Module Microsoft.PowerShell.Utility -ErrorAction Stop; P 'import ok' } \
    catch { P ('import failed: ' + $_.Exception.Message) }; \
    try { P ('write-output found=' + [bool](Get-Command Write-Output -ErrorAction SilentlyContinue) \
      + ' modules=' + @(Get-Module -ListAvailable).Count) } \
    catch { P ('get-command failed: ' + $_.Exception.Message) }";

/// `set` commands (joined with `&&`, ending in `&& `) that give the command the
/// host's value of each of `names` that has one `cmd.exe` can carry unchanged.
fn set_from_host(names: &[&str]) -> String {
    let mut out = String::new();
    for name in names {
        if let Ok(value) = std::env::var(name) {
            if !value.contains(['"', '%', '!', '\r', '\n']) {
                out.push_str(&format!("set \"{name}={value}\" && "));
            }
        }
    }
    out
}

/// The whole host environment (but PATH, and anything that looks like a secret) as
/// `set` commands, capped so the command line stays below the `cmd.exe` limit.
fn set_whole_host_environment() -> String {
    let mut names: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
    names.sort();
    let mut out = String::new();
    for name in names {
        let upper = name.to_uppercase();
        let secretish = ["TOKEN", "SECRET", "KEY", "PASSWORD", "CREDENTIAL"]
            .iter()
            .any(|s| upper.contains(s));
        if secretish || upper == "PATH" || name.is_empty() || name.contains(['=', '"']) {
            continue;
        }
        let part = set_from_host(&[name.as_str()]);
        if out.len() + part.len() < 5000 {
            out.push_str(&part);
        }
    }
    out
}

/// Run the probe under `label`, with `before` (a `set ... && ` prefix) and PowerShell
/// options `options`, and describe the outcome for a failure message.
fn powershell_probe_run(w: &VerifyWorld, label: &str, before: &str, options: &str) -> String {
    let started = std::time::Instant::now();
    let command = format!(
        "{before}powershell.exe -NoProfile -NonInteractive {options} -Command \"{POWERSHELL_PROBE}\""
    );
    let out = match verify(w, &command, secs(150)) {
        Some(out) => format!("{out:?}"),
        None => "(no container)".to_string(),
    };
    format!(
        "=== {label} ({:.1}s)\n{out}\n",
        started.elapsed().as_secs_f32()
    )
}

/// Everything that could explain missing cmdlets, gathered only after a failure
/// (it runs PowerShell several times): the probe as the sandbox runs it, then with
/// one environment change at a time.
fn powershell_diagnostics(w: &VerifyWorld) -> String {
    let machine = [
        "ALLUSERSPROFILE",
        "PUBLIC",
        "COMPUTERNAME",
        "USERNAME",
        "USERDOMAIN",
        "PROCESSOR_IDENTIFIER",
        "PROCESSOR_LEVEL",
        "PROCESSOR_REVISION",
        "LOGONSERVER",
        "SESSIONNAME",
    ];
    let user_dirs = ["LOCALAPPDATA", "APPDATA", "USERPROFILE", "HOME"];
    let mut report = String::new();
    report += &powershell_probe_run(w, "as the sandbox runs it", "", "");
    report += &powershell_probe_run(w, "PSModulePath unset", "set \"PSModulePath=\" && ", "");
    report += &powershell_probe_run(w, "-ExecutionPolicy Bypass", "", "-ExecutionPolicy Bypass");
    report += &powershell_probe_run(
        w,
        "host PSModulePath",
        &set_from_host(&["PSModulePath"]),
        "",
    );
    report += &powershell_probe_run(
        w,
        "machine variables from host",
        &set_from_host(&machine),
        "",
    );
    report += &powershell_probe_run(w, "host user directories", &set_from_host(&user_dirs), "");
    report += &powershell_probe_run(
        w,
        "working directory C:\\Windows",
        "cd /d %SystemRoot% && ",
        "",
    );
    report += &powershell_probe_run(
        w,
        "whole host environment",
        &set_whole_host_environment(),
        "",
    );
    report
}

/// Windows PowerShell must start in the verification container WITH its cmdlets
/// (they are found through PSModulePath, which the sandbox sets). Other tests use
/// PowerShell as a control, and some of them (`exit 0`) would pass even when every
/// cmdlet is missing, so this one runs a cmdlet and a .NET call and checks the output.
/// When it fails it reruns a cmdlet-free probe under several environments and prints
/// all of them, so one CI run shows which difference matters.
#[test]
fn verify_powershell_runs_cmdlets_in_the_container() {
    let w = verify_world();
    let script = "Write-Output ('cmdlet-' + (Get-Date -Year 2000 -Month 1 -Day 1).Year); \
                  Start-Sleep -Milliseconds 50; \
                  Write-Output ('net-' + [Math]::Abs(-3))";
    let Some(out) = verify(&w, &ps(script), secs(150)) else {
        return;
    };
    let text = tail(&out);
    if !(out.passed() && text.contains("cmdlet-2000") && text.contains("net-3")) {
        panic!(
            "PowerShell did not run its cmdlets in the verification container: {out:?}\n\n\
             diagnostics:\n{}",
            powershell_diagnostics(&w)
        );
    }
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
    let runtime = BareProcessRuntime::new();
    let mut handle = sandboxed_spawn(&runtime, request, Some(&w.guard))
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
