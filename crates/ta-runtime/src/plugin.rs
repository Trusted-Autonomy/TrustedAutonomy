// plugin.rs — JSON-over-stdio protocol for external runtime plugins.
//
// External runtimes (OCI, VM, remote) are provided as separate binaries that
// speak this protocol.  TA spawns the plugin binary and communicates with it
// over stdin/stdout using newline-delimited JSON.
//
// ## Protocol overview
//
//   TA → plugin: {"method":"<name>","params":{...}}\n
//   plugin → TA: {"ok":true,"result":{...}}\n
//            or  {"ok":false,"error":"..."}\n
//
// While a request is outstanding the plugin may also send notifications
// (no `ok` key):
//
//   plugin → TA: {"method":"heartbeat","params":{"message":"pulling layer 3/8"}}\n
//
// `heartbeat` is the one notification TA defines; `params.message` is
// optional.  Notifications with another `method` are ignored but still count
// as progress, so newer plugins stay usable with older TA builds.
//
// ## Session model
//
// Unlike VCS plugins (which are per-call), runtime plugins are LONG-LIVED:
//
//   1. TA spawns the plugin binary: `ta-runtime-oci --session <id>`
//   2. TA sends `handshake` to negotiate protocol version.
//   3. TA sends `spawn` to start the agent. `params.options` is the agent's
//      `runtime.options` map exactly as configured (`{}` when there are
//      none): TA does not interpret it, the plugin owns its meaning (image,
//      registry, memory...). Values may hold secrets; TA never logs them.
//   4. TA may send `status` and `stop` while the agent runs.
//   5. When done (or on error), TA sends `shutdown` and the plugin exits.
//
// The plugin binary manages the actual container/VM lifecycle and keeps a
// mapping from session-scoped agent IDs to their running instances.
//
// ## Methods
//
// | Method     | Description                                            |
// |------------|--------------------------------------------------------|
// | handshake  | Version negotiation; first call                        |
// | spawn      | Start an agent in the runtime environment              |
// | status     | Poll the current state of a running agent              |
// | stop       | Request graceful (then forceful) shutdown of an agent  |
// | shutdown   | Clean up the plugin session; plugin exits after reply  |
//
// ## Deadlines
//
// Every call is bounded by silence, not by wall-clock time (a container image
// pull can legitimately take many minutes). A reader thread owns the plugin's
// stdout and stderr; a protocol line, a `heartbeat` notification or any
// stderr output counts as progress and restarts the idle timer. A call fails
// when the plugin is silent for the method's idle limit, or when it has been
// running for the absolute backstop. The error names the plugin, the method,
// the idle limit and the config key that sets it. See [`PluginTimeouts`] for
// the keys and defaults, and docs/PLUGIN-AUTHORING.md for the plugin-author
// view.
//
// ## One slow call does not end the others
//
// The plugin is shared by every goal that uses the runtime, and the protocol
// has no request ids and no cancel message. A call that times out therefore
// fails ALONE: TA stops waiting for it, leaves the plugin running and drops
// the late answer (answers come back in request order). Only when the plugin
// also leaves the next call unanswered (it is stuck), or a handshake or
// shutdown times out, or its stdout is not protocol JSON, does TA kill the
// plugin's whole process tree. Calls on agents that process was running then
// fail at once with a "plugin restarted" error, and the next `spawn` (the
// next goal) starts and handshakes a fresh plugin. The agents (containers,
// VMs) a killed plugin was running are not stopped by TA: the plugin was
// their only supervisor.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::adapter::{
    AgentHandle, Result, RuntimeAdapter, RuntimeError, RuntimeStatus, SpawnRequest, TransportInfo,
};
use crate::credential::ScopedCredential;

/// Protocol version implemented by this TA build.
pub const RUNTIME_PLUGIN_PROTOCOL_VERSION: u32 = 1;

// ── Timeouts ─────────────────────────────────────────────────────────────────

/// Config path of [`PluginTimeouts`] inside agent YAML, quoted in error
/// messages so the user knows exactly which key to change.
const TIMEOUT_KEY_PREFIX: &str = "runtime.plugin_timeouts";

/// Idle limit for the first call (`handshake`): the plugin has only to start.
pub const DEFAULT_HANDSHAKE_IDLE_SECS: u64 = 30;
/// Idle limit for `spawn`: an image pull can be silent unless the plugin sends
/// heartbeats, so this is long.
pub const DEFAULT_SPAWN_IDLE_SECS: u64 = 600;
/// Idle limit for every other call (`status`, `stop`, ...).
pub const DEFAULT_CALL_IDLE_SECS: u64 = 60;
/// How long `shutdown` (sent when the session ends) may stay silent, and how
/// long the plugin then has to exit, before it is killed.
pub const DEFAULT_SHUTDOWN_GRACE_SECS: u64 = 10;
/// Absolute backstop for any one call, however much the plugin keeps saying.
pub const DEFAULT_MAX_CALL_SECS: u64 = 3600;

/// Deadlines for calls to a runtime plugin.
///
/// Set in the agent's `runtime:` block; every key is optional and is a number
/// of seconds (at least 1). Idle limits restart whenever the plugin shows
/// progress (a response, a `heartbeat` notification or stderr output), so a
/// plugin that reports progress can run a call for as long as it needs, up to
/// `max_call_secs`.
///
/// ```yaml
/// runtime:
///   name: oci
///   plugin_timeouts:
///     spawn_idle_secs: 900
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginTimeouts {
    /// Silence allowed during `handshake` (default 30).
    pub handshake_idle_secs: u64,
    /// Silence allowed during `spawn` (default 600).
    pub spawn_idle_secs: u64,
    /// Silence allowed during `status`, `stop` and any other call (default 60).
    pub call_idle_secs: u64,
    /// Silence allowed during `shutdown`, and then the time the plugin has to
    /// exit before it is killed (default 10).
    pub shutdown_grace_secs: u64,
    /// Absolute limit for one call, even while the plugin keeps showing
    /// progress (default 3600).
    pub max_call_secs: u64,
}

impl Default for PluginTimeouts {
    fn default() -> Self {
        PluginTimeouts {
            handshake_idle_secs: DEFAULT_HANDSHAKE_IDLE_SECS,
            spawn_idle_secs: DEFAULT_SPAWN_IDLE_SECS,
            call_idle_secs: DEFAULT_CALL_IDLE_SECS,
            shutdown_grace_secs: DEFAULT_SHUTDOWN_GRACE_SECS,
            max_call_secs: DEFAULT_MAX_CALL_SECS,
        }
    }
}

impl PluginTimeouts {
    /// Validate the values and convert them to the durations the session uses.
    fn limits(&self) -> Result<CallLimits> {
        let keyed = [
            ("handshake_idle_secs", self.handshake_idle_secs),
            ("spawn_idle_secs", self.spawn_idle_secs),
            ("call_idle_secs", self.call_idle_secs),
            ("shutdown_grace_secs", self.shutdown_grace_secs),
            ("max_call_secs", self.max_call_secs),
        ];
        for (key, value) in keyed {
            if value == 0 {
                return Err(RuntimeError::PluginError(format!(
                    "invalid runtime plugin timeout: `{TIMEOUT_KEY_PREFIX}.{key}` is 0. \
                     Every limit must be at least 1 second; remove the key to use its default \
                     ({DEFAULT_HANDSHAKE_IDLE_SECS}s handshake, {DEFAULT_SPAWN_IDLE_SECS}s spawn, \
                     {DEFAULT_CALL_IDLE_SECS}s other calls, {DEFAULT_SHUTDOWN_GRACE_SECS}s shutdown, \
                     {DEFAULT_MAX_CALL_SECS}s absolute) or set a positive number of seconds."
                )));
            }
        }
        Ok(CallLimits {
            handshake_idle: Duration::from_secs(self.handshake_idle_secs),
            spawn_idle: Duration::from_secs(self.spawn_idle_secs),
            call_idle: Duration::from_secs(self.call_idle_secs),
            shutdown_grace: Duration::from_secs(self.shutdown_grace_secs),
            max_call: Duration::from_secs(self.max_call_secs),
        })
    }
}

/// [`PluginTimeouts`] as durations (tests use sub-second values).
#[derive(Debug, Clone, Copy)]
struct CallLimits {
    handshake_idle: Duration,
    spawn_idle: Duration,
    call_idle: Duration,
    shutdown_grace: Duration,
    max_call: Duration,
}

/// The idle limit that applies to one method, and the key that sets it.
#[derive(Debug, Clone, Copy)]
struct MethodLimit {
    idle: Duration,
    key: &'static str,
}

impl CallLimits {
    fn for_method(&self, method: &str) -> MethodLimit {
        let (idle, key) = match method {
            "handshake" => (self.handshake_idle, "handshake_idle_secs"),
            "spawn" => (self.spawn_idle, "spawn_idle_secs"),
            "shutdown" => (self.shutdown_grace, "shutdown_grace_secs"),
            _ => (self.call_idle, "call_idle_secs"),
        };
        MethodLimit { idle, key }
    }
}

/// `30s` for whole seconds, `250ms` below that or for fractions.
fn fmt_duration(d: Duration) -> String {
    if d.subsec_nanos() == 0 {
        format!("{}s", d.as_secs())
    } else {
        format!("{}ms", d.as_millis())
    }
}

// ── Request / Response envelopes ─────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct PluginRequest {
    method: String,
    params: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize)]
struct PluginResponse {
    ok: bool,
    #[serde(default)]
    result: serde_json::Value,
    #[serde(default)]
    error: Option<String>,
}

/// What one line on the plugin's stdout is.
#[derive(Debug)]
enum Incoming {
    /// The answer to the outstanding request.
    Response(PluginResponse),
    /// A notification (`heartbeat` or a future kind). Counts as progress.
    Notification {
        method: String,
        message: Option<String>,
    },
    /// Blank line: ignored, not progress.
    Blank,
    /// Not protocol JSON.
    Malformed(String),
}

fn classify_line(line: &str) -> Incoming {
    if line.trim().is_empty() {
        return Incoming::Blank;
    }
    let value: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Incoming::Malformed(format!("not valid JSON: {e}")),
    };
    let Some(object) = value.as_object() else {
        return Incoming::Malformed("valid JSON but not an object".to_string());
    };
    if object.contains_key("ok") {
        return match serde_json::from_value::<PluginResponse>(value) {
            Ok(response) => Incoming::Response(response),
            Err(e) => Incoming::Malformed(format!("a response with the wrong shape: {e}")),
        };
    }
    if let Some(method) = object.get("method").and_then(serde_json::Value::as_str) {
        let message = object
            .get("params")
            .and_then(|p| p.get("message"))
            .and_then(serde_json::Value::as_str)
            .map(|m| sanitize(m, 200));
        return Incoming::Notification {
            method: sanitize(method, 64),
            message,
        };
    }
    Incoming::Malformed("neither a response (`ok`) nor a notification (`method`)".to_string())
}

/// Plugin-supplied text, safe to put in an error: control characters become
/// spaces and the length is bounded.
fn sanitize(text: &str, max_chars: usize) -> String {
    let mut out: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max_chars + 1)
        .collect();
    if out.chars().count() > max_chars {
        out = out.chars().take(max_chars).collect();
        out.push_str("...");
    }
    out
}

// ── Handshake ─────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct HandshakeParams {
    protocol_version: u32,
    ta_version: String,
    /// TA understands `heartbeat` notifications (see the module docs).
    heartbeat: bool,
    /// The idle limits in force, so a plugin can pick a heartbeat interval
    /// comfortably below them.
    idle_limits_secs: IdleLimitsSecs,
}

#[derive(Debug, Serialize, Deserialize)]
struct IdleLimitsSecs {
    spawn: u64,
    call: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct HandshakeResult {
    protocol_version: u32,
    plugin_version: String,
    capabilities: Vec<String>,
}

// ── Spawn ─────────────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize)]
struct SpawnParams {
    agent_id: String,
    command: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    working_dir: String,
    stdin_mode: String,  // "null" | "inherited" | "piped"
    stdout_mode: String, // "inherited" | "piped"
    /// The agent's `runtime.options` as configured (`{}` when there are none).
    options: serde_json::Value,
}

/// The names of `env` and `options` are useful in a log; their values can be
/// secrets (a token handed to the agent, a registry password), so they are
/// never printed.
impl std::fmt::Debug for SpawnParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut env_keys: Vec<&String> = self.env.keys().collect();
        env_keys.sort();
        let option_keys: Vec<&String> = self
            .options
            .as_object()
            .map(|o| o.keys().collect())
            .unwrap_or_default();
        f.debug_struct("SpawnParams")
            .field("agent_id", &self.agent_id)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env_names", &env_keys)
            .field("working_dir", &self.working_dir)
            .field("stdin_mode", &self.stdin_mode)
            .field("stdout_mode", &self.stdout_mode)
            .field("option_names", &option_keys)
            .finish()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct SpawnResult {
    agent_id: String,
    pid: Option<u32>,
    transport: TransportResult,
}

#[derive(Debug, Serialize, Deserialize)]
struct TransportResult {
    #[serde(rename = "type")]
    transport_type: String, // "stdio" | "unix" | "tcp"
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    tls: bool,
}

// ── Status ────────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct StatusParams {
    agent_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct StatusResult {
    state: String, // "running" | "exited" | "unknown"
    exit_code: Option<i32>,
}

// ── Stop ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct StopParams {
    agent_id: String,
    grace_secs: u64,
}

// ── Environment handed to a plugin ───────────────────────────────────────────

/// True for dynamic-linker variables that inject code into every process that
/// starts under them: `LD_PRELOAD`, `LD_LIBRARY_PATH`, `LD_AUDIT` and the
/// whole `DYLD_*` family. TA never passes them to a plugin or on to the agent
/// a plugin starts.
fn is_loader_env(key: &str) -> bool {
    matches!(key, "LD_PRELOAD" | "LD_LIBRARY_PATH" | "LD_AUDIT") || key.starts_with("DYLD_")
}

/// `env` without the loader variables, plus the names that were removed.
fn without_loader_env(env: HashMap<String, String>) -> (HashMap<String, String>, Vec<String>) {
    let mut removed: Vec<String> = env.keys().filter(|k| is_loader_env(k)).cloned().collect();
    removed.sort();
    let kept = env.into_iter().filter(|(k, _)| !is_loader_env(k)).collect();
    (kept, removed)
}

/// The command that starts the plugin: piped stdio, its own process group on
/// Unix (so one signal reaches everything it starts) and none of the loader
/// variables in `parent_env`.
fn plugin_command(plugin_path: &Path, parent_env: impl Iterator<Item = OsString>) -> Command {
    let mut cmd = Command::new(plugin_path);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in parent_env {
        if key.to_str().is_some_and(is_loader_env) {
            cmd.env_remove(key);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

// ── Plugin process management ─────────────────────────────────────────────────

/// Longest protocol line accepted from a plugin's stdout.
const STDOUT_LINE_MAX: usize = 4 * 1024 * 1024;
/// Stderr is forwarded in chunks of at most this many bytes per line.
const STDERR_LINE_MAX: usize = 64 * 1024;
/// Events buffered between the reader threads and a call. Stdout applies
/// backpressure when it is full; stderr drops its marker (a queued event
/// already proves activity).
const EVENT_QUEUE: usize = 256;
/// Stderr lines kept to explain a failure.
const STDERR_TAIL_LINES: usize = 20;

/// What the reader and writer threads report.
#[derive(Debug)]
enum Event {
    /// One line from stdout, newline removed.
    Stdout(String),
    /// The plugin wrote to stderr (the text itself was forwarded).
    Stderr,
    /// Stdout ended: EOF (`None`) or a read error.
    StdoutClosed(Option<String>),
    /// Writing a request to the plugin's stdin failed.
    WriteFailed(String),
}

/// The last few stderr lines of the plugin, for failure messages.
#[derive(Default)]
struct StderrTail {
    lines: VecDeque<String>,
}

impl StderrTail {
    fn push(&mut self, line: &str) {
        if self.lines.len() == STDERR_TAIL_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(sanitize(line, 300));
    }

    /// ` Plugin stderr (last lines): a | b.` or an empty string.
    fn render(&self) -> String {
        let shown: Vec<&str> = self
            .lines
            .iter()
            .rev()
            .take(5)
            .rev()
            .map(String::as_str)
            .filter(|l| !l.trim().is_empty())
            .collect();
        if shown.is_empty() {
            String::new()
        } else {
            format!(" Plugin stderr (last lines): {}.", shown.join(" | "))
        }
    }
}

fn lock_ignoring_poison<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Read `\n`-terminated lines until EOF, `on_line` returns false, or an error.
///
/// A line longer than `max_line` is an error when `overlong_is_error`,
/// otherwise it is delivered in `max_line`-sized pieces. Returns the error text,
/// or `None` for a clean end.
fn read_lines<R: BufRead>(
    mut reader: R,
    max_line: usize,
    overlong_is_error: bool,
    mut on_line: impl FnMut(String) -> bool,
) -> Option<String> {
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read = (&mut reader)
            .take(max_line as u64 + 1)
            .read_until(b'\n', &mut buf);
        match read {
            Ok(0) => return None,
            Ok(_) => {}
            Err(e) => return Some(e.to_string()),
        }
        if buf.ends_with(b"\n") {
            buf.pop();
            if buf.ends_with(b"\r") {
                buf.pop();
            }
        } else if buf.len() > max_line {
            if overlong_is_error {
                return Some(format!("a line longer than {max_line} bytes"));
            }
            buf.truncate(max_line);
        }
        if !on_line(String::from_utf8_lossy(&buf).into_owned()) {
            return None;
        }
    }
}

fn spawn_detached(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    // The handle is dropped: a reader can stay blocked on a pipe a grandchild
    // still holds open, and joining it would hang teardown. It ends on EOF.
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(f)
        .map(drop)
}

/// Kill `child` and everything it started, then reap it.
fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        // SAFETY: `kill` only sends a signal. The child is its own process
        // group leader (`process_group(0)` in `plugin_command`), so `-pid`
        // addresses exactly the plugin and what it started; the kernel does
        // not reuse the id while the group has members.
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
    }
    ta_goal::process::kill_process_tree(child);
}

/// How a failed call ended.
enum CallFailure {
    /// The plugin answered `ok:false`. The session stays usable.
    Reported(String),
    /// The call ran out of time, but the plugin may only be slow on it. TA
    /// stopped waiting for this one call and left the plugin running; its
    /// late answer is discarded (see `PluginProcess::owed`).
    Abandoned(String),
    /// The session can no longer be trusted or used; the plugin was stopped.
    Fatal(String),
}

/// The plugin's pipes, handed to the reader/writer threads.
struct Pipes {
    stdin: ChildStdin,
    stdout: ChildStdout,
    stderr: ChildStderr,
}

/// A running plugin process and the threads that serve its pipes.
struct PluginProcess {
    /// Runtime name, for messages.
    name: String,
    child: Child,
    /// Requests for the writer thread; `None` once stdin was closed.
    requests: Option<SyncSender<Vec<u8>>>,
    events: mpsc::Receiver<Event>,
    stderr_tail: Arc<Mutex<StderrTail>>,
    /// Set when the stderr reader reached EOF, i.e. `stderr_tail` is complete.
    stderr_done: Arc<AtomicBool>,
    limits: CallLimits,
    /// Why the plugin is no longer usable. `None` while it runs.
    stopped: Option<String>,
    /// Calls TA gave up on whose answers have not arrived yet, oldest first.
    /// The protocol has no request ids and no cancel message: answers come
    /// back in request order, so the next `owed.len()` responses belong to
    /// these calls and are dropped. A second timeout while any are owed means
    /// the plugin is stuck, and it is then killed.
    owed: Vec<String>,
}

impl PluginProcess {
    /// Start the plugin and the threads that read its stdout/stderr and write
    /// its stdin.
    fn start(plugin_path: &Path, name: &str, limits: CallLimits) -> Result<Self> {
        let mut cmd = plugin_command(plugin_path, std::env::vars_os().map(|(k, _)| k));
        let mut child = spawn_with_retry(&mut cmd).map_err(|e| {
            RuntimeError::PluginError(format!(
                "Failed to spawn runtime plugin {}: {}. Check that the file exists and is \
                 executable.",
                plugin_path.display(),
                e
            ))
        })?;

        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            kill_tree(&mut child);
            return Err(RuntimeError::PluginError(format!(
                "Failed to attach to the pipes of runtime plugin {}",
                plugin_path.display()
            )));
        };

        let (events_tx, events_rx) = mpsc::sync_channel::<Event>(EVENT_QUEUE);
        let (requests_tx, requests_rx) = mpsc::sync_channel::<Vec<u8>>(8);
        let stderr_tail = Arc::new(Mutex::new(StderrTail::default()));
        let stderr_done = Arc::new(AtomicBool::new(false));

        let started = Self::start_threads(
            name,
            Pipes {
                stdin,
                stdout,
                stderr,
            },
            events_tx,
            requests_rx,
            Arc::clone(&stderr_tail),
            Arc::clone(&stderr_done),
        );
        if let Err(e) = started {
            kill_tree(&mut child);
            return Err(RuntimeError::PluginError(format!(
                "Failed to start the reader threads for runtime plugin {}: {e}",
                plugin_path.display()
            )));
        }

        Ok(PluginProcess {
            name: name.to_string(),
            child,
            requests: Some(requests_tx),
            events: events_rx,
            stderr_tail,
            stderr_done,
            limits,
            stopped: None,
            owed: Vec::new(),
        })
    }

    fn start_threads(
        name: &str,
        pipes: Pipes,
        events: SyncSender<Event>,
        requests: mpsc::Receiver<Vec<u8>>,
        stderr_tail: Arc<Mutex<StderrTail>>,
        stderr_done: Arc<AtomicBool>,
    ) -> std::io::Result<()> {
        let Pipes {
            mut stdin,
            stdout,
            stderr,
        } = pipes;

        let out_events = events.clone();
        spawn_detached("ta-runtime-plugin-stdout", move || {
            let closed = read_lines(BufReader::new(stdout), STDOUT_LINE_MAX, true, |line| {
                out_events.send(Event::Stdout(line)).is_ok()
            });
            let _ = out_events.send(Event::StdoutClosed(closed));
        })?;

        let err_events = events.clone();
        let label = name.to_string();
        spawn_detached("ta-runtime-plugin-stderr", move || {
            read_lines(BufReader::new(stderr), STDERR_LINE_MAX, false, |line| {
                // Keep the plugin's diagnostics visible, as when stderr was inherited.
                // `writeln!`, not `eprintln!`: a closed stderr must not kill this thread.
                let _ = writeln!(std::io::stderr(), "[runtime plugin {label}] {line}");
                lock_ignoring_poison(&stderr_tail).push(&line);
                !matches!(
                    err_events.try_send(Event::Stderr),
                    Err(TrySendError::Disconnected(_))
                )
            });
            stderr_done.store(true, Ordering::Release);
        })?;

        // The request goes through a thread so a plugin that stops reading its
        // stdin cannot block the caller (and so the deadline) in `write`.
        spawn_detached("ta-runtime-plugin-stdin", move || {
            for message in requests {
                if let Err(e) = stdin.write_all(&message).and_then(|()| stdin.flush()) {
                    let _ = events.send(Event::WriteFailed(e.to_string()));
                    return;
                }
            }
            // Channel closed: dropping `stdin` tells the plugin to exit (EOF).
        })
    }

    /// Send a request and wait for its response under the method's deadline.
    ///
    /// A call that stays silent past the idle limit, or keeps talking past
    /// the absolute limit, fails alone: TA stops waiting for it and leaves the
    /// plugin running, so other goals' calls are not affected (the protocol
    /// has no request ids to cancel with, so its late answer is discarded).
    /// Only a plugin that then also leaves the next call unanswered, a failed
    /// handshake or shutdown, or a broken stream is killed with everything it
    /// started. The error says which limit, for which method, and which config
    /// key raises it. A killed plugin fails every call on the agents it was
    /// running at once; the next `spawn` starts a fresh one (see
    /// [`PluginSession`]).
    fn call(&mut self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        if let Some(message) = self.unavailable(method) {
            return Err(RuntimeError::PluginError(message));
        }

        let limit = self.limits.for_method(method);
        let mut line = Vec::new();
        let request = PluginRequest {
            method: method.to_string(),
            params,
        };
        ta_plugin::transport::write_line(&mut line, &request)
            .map_err(|e| RuntimeError::PluginError(format!("serialize '{method}' request: {e}")))?;

        let queued = self.requests.as_ref().map(|tx| tx.send(line));
        let outcome = match queued {
            Some(Ok(())) => self.await_response(method, limit),
            _ => Err(CallFailure::Fatal(self.failure_message(
                method,
                "the plugin closed its stdin before the request could be sent".to_string(),
            ))),
        };

        match outcome {
            Ok(result) => Ok(result),
            Err(CallFailure::Reported(message)) | Err(CallFailure::Abandoned(message)) => {
                Err(RuntimeError::PluginError(message))
            }
            Err(CallFailure::Fatal(message)) => {
                self.stop(message.clone());
                Err(RuntimeError::PluginError(message))
            }
        }
    }

    /// Drop whatever arrived while no call was outstanding. Returns a reason
    /// when it shows the plugin is gone.
    fn discard_stale_events(&mut self) -> Option<String> {
        let mut gone = None;
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Stdout(line) => match classify_line(&line) {
                    Incoming::Response(_) if !self.owed.is_empty() => self.discard_owed_response(),
                    Incoming::Response(_) | Incoming::Malformed(_) => {
                        warn!(
                            runtime = %self.name,
                            line = %sanitize(&line, 200),
                            "runtime plugin sent output with no request outstanding; ignored"
                        );
                    }
                    _ => {}
                },
                Event::Stderr => {}
                Event::StdoutClosed(err) => {
                    gone = Some(match err {
                        Some(e) => format!("its output failed between calls: {e}"),
                        None => format!("it exited between calls ({})", self.exit_text()),
                    });
                }
                Event::WriteFailed(e) => {
                    gone = Some(format!("its stdin failed between calls: {e}"));
                }
            }
        }
        gone
    }

    fn await_response(
        &mut self,
        method: &str,
        limit: MethodLimit,
    ) -> std::result::Result<serde_json::Value, CallFailure> {
        let max = self.limits.max_call;
        let started = Instant::now();
        let mut last_progress = started;
        let mut last_note: Option<String> = None;

        loop {
            let now = Instant::now();
            let elapsed = now.duration_since(started);
            let silent_for = now.duration_since(last_progress);
            if elapsed >= max {
                let note = last_note.as_deref();
                return Err(self.timed_out(method, |this, consequence| {
                    this.backstop_message(method, limit, max, note, consequence)
                }));
            }
            if silent_for >= limit.idle {
                let note = last_note.as_deref();
                return Err(self.timed_out(method, |this, consequence| {
                    this.idle_message(method, limit, note, consequence)
                }));
            }
            let wait = (limit.idle - silent_for).min(max - elapsed);

            match self.events.recv_timeout(wait) {
                Ok(Event::Stdout(line)) => match classify_line(&line) {
                    Incoming::Blank => {}
                    Incoming::Response(response) => {
                        if !self.owed.is_empty() {
                            // The late answer to a call TA gave up on: proof the
                            // plugin is alive, not the answer to this call.
                            self.discard_owed_response();
                            last_progress = Instant::now();
                            continue;
                        }
                        return if response.ok {
                            Ok(response.result)
                        } else {
                            Err(CallFailure::Reported(
                                response
                                    .error
                                    .unwrap_or_else(|| "unknown error".to_string()),
                            ))
                        };
                    }
                    Incoming::Notification {
                        method: kind,
                        message,
                    } => {
                        last_progress = Instant::now();
                        debug!(
                            runtime = %self.name,
                            call = method,
                            notification = %kind,
                            message = message.as_deref().unwrap_or(""),
                            "runtime plugin progress"
                        );
                        if message.is_some() {
                            last_note = message;
                        }
                    }
                    Incoming::Malformed(reason) => {
                        return Err(CallFailure::Fatal(self.failure_message(
                            method,
                            format!(
                                "it wrote a line to stdout that is not protocol JSON ({reason}): \
                                 '{}'. stdout carries protocol messages only; a plugin must log \
                                 to stderr. TA stopped it because the stream can no longer be \
                                 trusted",
                                sanitize(&line, 120)
                            ),
                        )));
                    }
                },
                Ok(Event::Stderr) => last_progress = Instant::now(),
                Ok(Event::StdoutClosed(err)) => {
                    self.settle_stderr();
                    let why = match err {
                        Some(e) => format!("its output failed: {e}"),
                        None => format!("it exited ({}) before answering", self.exit_text()),
                    };
                    return Err(CallFailure::Fatal(self.failure_message(method, why)));
                }
                Ok(Event::WriteFailed(e)) => {
                    return Err(CallFailure::Fatal(self.failure_message(
                        method,
                        format!("the request could not be written to its stdin: {e}"),
                    )));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(CallFailure::Fatal(
                        self.failure_message(method, "its output channel closed".to_string()),
                    ));
                }
            }
        }
    }

    /// What a missed deadline does to the plugin, as a sentence for the error.
    fn consequence_text(&self, abandon: bool) -> String {
        if abandon {
            "TA gave up on this call only and left the plugin running, so other goals' calls \
             to it are not affected. If the plugin also leaves the next call unanswered, TA \
             will conclude it is stuck and stop it."
                .to_string()
        } else if let Some(earlier) = self.owed.first() {
            format!(
                "An earlier '{earlier}' call had already gone unanswered, so TA concluded the \
                 plugin is stuck and killed it and everything it started. Agents it was \
                 running are lost: calls on them now fail with a 'plugin restarted' error, and \
                 the next goal starts a fresh plugin."
            )
        } else {
            "TA killed the plugin and everything it started. Agents it was running are lost: \
             calls on them now fail with a 'plugin restarted' error, and the next goal starts a \
             fresh plugin."
                .to_string()
        }
    }

    /// A call missed its deadline. It fails alone while the plugin has no
    /// earlier unanswered call (a handshake or shutdown always kills: there is
    /// no session to keep); otherwise the plugin is stuck and is killed.
    fn timed_out(
        &mut self,
        method: &str,
        describe: impl FnOnce(&Self, &str) -> String,
    ) -> CallFailure {
        let abandon = self.owed.is_empty() && !matches!(method, "handshake" | "shutdown");
        let consequence = self.consequence_text(abandon);
        let message = describe(self, &consequence);
        if abandon {
            self.owed.push(method.to_string());
            warn!(
                runtime = %self.name,
                call = method,
                "runtime plugin call timed out; the plugin was left running and the late answer \
                 will be discarded"
            );
            CallFailure::Abandoned(message)
        } else {
            CallFailure::Fatal(message)
        }
    }

    /// Drop the answer to the oldest call TA gave up on.
    fn discard_owed_response(&mut self) {
        let call = self.owed.remove(0);
        debug!(
            runtime = %self.name,
            call = %call,
            "runtime plugin answered a call TA had given up on; the answer was discarded"
        );
    }

    /// Why a call cannot be sent now, if so: the plugin was stopped earlier,
    /// or it turns out to have exited or broken its streams between calls
    /// (which stops it).
    fn unavailable(&mut self, method: &str) -> Option<String> {
        if let Some(reason) = &self.stopped {
            return Some(format!(
                "runtime plugin '{}' is no longer running ({reason}), so '{method}' was not sent. \
                 The agents it was running are lost. The next goal starts a fresh plugin \
                 automatically; start the goal again.",
                self.name
            ));
        }
        if let Ok(Some(status)) = self.child.try_wait() {
            self.settle_stderr();
            let message = self.failure_message(
                method,
                format!("it exited between calls ({status}), so '{method}' was not sent"),
            );
            self.stop(message.clone());
            return Some(message);
        }
        let failure = self.discard_stale_events()?;
        let message = self.failure_message(method, failure);
        self.stop(message.clone());
        Some(message)
    }

    fn idle_message(
        &self,
        method: &str,
        limit: MethodLimit,
        last_note: Option<&str>,
        consequence: &str,
    ) -> String {
        format!(
            "runtime plugin '{}' made no progress on '{method}' for {} (the idle limit: no \
             response, heartbeat or stderr output). {consequence}{} If this step is \
             legitimately quiet, raise `{TIMEOUT_KEY_PREFIX}.{}` (now {}) in the agent's \
             `runtime:` block, or have the plugin send heartbeat notifications while it \
             works.{}",
            self.name,
            fmt_duration(limit.idle),
            last_note_text(last_note),
            limit.key,
            fmt_duration(limit.idle),
            lock_ignoring_poison(&self.stderr_tail).render(),
        )
    }

    fn backstop_message(
        &self,
        method: &str,
        limit: MethodLimit,
        max: Duration,
        last_note: Option<&str>,
        consequence: &str,
    ) -> String {
        format!(
            "runtime plugin '{}' was still working on '{method}' after {} (the absolute limit; \
             it kept showing progress, so the {} idle limit never fired). {consequence}{} If \
             this call really needs longer, raise `{TIMEOUT_KEY_PREFIX}.max_call_secs` (now {}) \
             in the agent's `runtime:` block.{}",
            self.name,
            fmt_duration(max),
            fmt_duration(limit.idle),
            last_note_text(last_note),
            fmt_duration(max),
            lock_ignoring_poison(&self.stderr_tail).render(),
        )
    }

    /// `runtime plugin 'x' failed during 'm': <why>.` plus the stderr tail.
    fn failure_message(&self, method: &str, why: String) -> String {
        format!(
            "runtime plugin '{}' failed during '{method}': {why}.{} Check the plugin binary and \
             its stderr output above.",
            self.name,
            lock_ignoring_poison(&self.stderr_tail).render(),
        )
    }

    /// Exit status text, waiting briefly for a process that just closed its pipes.
    fn exit_text(&mut self) -> String {
        match self.wait_for_exit(Duration::from_millis(500)) {
            Some(status) => status.to_string(),
            None => "still running".to_string(),
        }
    }

    /// Give the stderr reader a moment to reach EOF, so the tail used in a
    /// message includes what the plugin wrote just before it exited.
    fn settle_stderr(&self) {
        let started = Instant::now();
        while !self.stderr_done.load(Ordering::Acquire)
            && started.elapsed() < Duration::from_millis(300)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_exit(&mut self, limit: Duration) -> Option<ExitStatus> {
        let started = Instant::now();
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {}
                Err(_) => return None,
            }
            if started.elapsed() >= limit {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Kill the plugin and everything it started, reap it and remember why. Idempotent.
    fn stop(&mut self, reason: String) {
        if self.stopped.is_some() {
            return;
        }
        self.requests = None;
        kill_tree(&mut self.child);
        self.stopped = Some(reason);
    }

    /// Ask the plugin to exit, give it the grace period, then kill and reap it.
    fn shutdown(&mut self) {
        if self.stopped.is_some() {
            return;
        }
        // A failed call stops (kills and reaps) the plugin itself.
        let _ = self.call("shutdown", serde_json::json!({}));
        if self.stopped.is_some() {
            return;
        }
        self.requests = None;
        let grace = self.limits.shutdown_grace;
        if self.wait_for_exit(grace).is_none() {
            warn!(
                runtime = %self.name,
                grace = %fmt_duration(grace),
                "runtime plugin did not exit after shutdown; killing it. Raise \
                 `{}.shutdown_grace_secs` if it needs longer to clean up",
                TIMEOUT_KEY_PREFIX
            );
            kill_tree(&mut self.child);
        }
        let _ = self.child.wait();
        self.stopped = Some("it was shut down".to_string());
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn last_note_text(note: Option<&str>) -> String {
    note.map(|n| format!(" Its last progress message was '{n}'."))
        .unwrap_or_default()
}

/// True for `ETXTBSY` ("text file busy"): the plugin file is still open for
/// writing somewhere, as when a script was written moments ago while another
/// thread forks. Unix only.
fn is_text_file_busy(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        e.raw_os_error() == Some(libc::ETXTBSY)
    }
    #[cfg(not(unix))]
    {
        let _ = e;
        false
    }
}

/// Spawn, retrying a few times when the file is momentarily busy.
fn spawn_with_retry(cmd: &mut Command) -> std::io::Result<Child> {
    const BACKOFF_MS: [u64; 4] = [0, 20, 80, 200];
    let mut last = None;
    for delay in BACKOFF_MS {
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(e) if is_text_file_busy(&e) => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("spawn retries exhausted")))
}

/// Start the plugin and run the handshake under `limits`.
fn start_and_handshake(
    plugin_path: &Path,
    runtime_name: &str,
    limits: CallLimits,
) -> Result<(PluginProcess, HandshakeResult)> {
    let mut process = PluginProcess::start(plugin_path, runtime_name, limits)?;

    let handshake_params = serde_json::to_value(HandshakeParams {
        protocol_version: RUNTIME_PLUGIN_PROTOCOL_VERSION,
        ta_version: env!("CARGO_PKG_VERSION").to_string(),
        heartbeat: true,
        idle_limits_secs: IdleLimitsSecs {
            spawn: limits.spawn_idle.as_secs(),
            call: limits.call_idle.as_secs(),
        },
    })
    .map_err(|e| RuntimeError::PluginError(format!("serialize handshake params: {e}")))?;

    let result = process.call("handshake", handshake_params)?;
    let handshake: HandshakeResult = serde_json::from_value(result)
        .map_err(|e| RuntimeError::PluginError(format!("handshake parse: {}", e)))?;

    if handshake.protocol_version != RUNTIME_PLUGIN_PROTOCOL_VERSION {
        drop(process);
        return Err(RuntimeError::PluginError(format!(
            "Protocol version mismatch: TA requires v{}, plugin provides v{}",
            RUNTIME_PLUGIN_PROTOCOL_VERSION, handshake.protocol_version,
        )));
    }

    debug!(
        runtime = runtime_name,
        version = %handshake.plugin_version,
        capabilities = ?handshake.capabilities,
        "Runtime plugin handshake succeeded"
    );

    Ok((process, handshake))
}

/// A plugin process plus the number of the process, so that a call on an
/// agent can tell when the process that started the agent is gone.
struct SessionState {
    process: PluginProcess,
    /// 0 for the first process; +1 each time a stopped plugin is replaced.
    generation: u64,
    /// Why the previous process was stopped (for the "restarted" error).
    previous_stop: Option<String>,
}

/// The plugin a runtime adapter talks to, shared with the handles of the
/// agents it started.
///
/// Calls are serialized: the protocol has no request ids, so one request is
/// outstanding at a time. A call that merely times out fails alone and leaves
/// the plugin running (see [`PluginProcess::call`]). When the process does
/// have to be killed, or exits on its own, it is replaced lazily by the next
/// `spawn` (a new goal), which runs a fresh handshake. Calls on agents the old
/// process was running fail at once with a "plugin restarted" error rather
/// than being sent to a process that has never heard of them.
struct PluginSession {
    name: String,
    path: PathBuf,
    limits: CallLimits,
    state: Mutex<SessionState>,
}

impl PluginSession {
    /// Lock the state. A call that panicked while holding the lock left the
    /// protocol in an unknown state, so the plugin is stopped (calls then
    /// report that, and the next `spawn` replaces it) and the poison is
    /// cleared; this never panics.
    fn lock(&self) -> MutexGuard<'_, SessionState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                self.state.clear_poison();
                guard.process.stop(
                    "an earlier call panicked while using it, so its protocol state is unknown"
                        .to_string(),
                );
                guard
            }
        }
    }

    /// Call the plugin. `owner` is `(generation, agent_id)` of the agent the
    /// call is about, or `None` for a `spawn`, which restarts a stopped plugin
    /// first. Returns the answer and the generation it was answered under.
    fn call(
        &self,
        owner: Option<(u64, &str)>,
        method: &str,
        params: serde_json::Value,
    ) -> Result<(serde_json::Value, u64)> {
        let mut state = self.lock();
        match owner {
            Some((generation, agent_id)) if generation != state.generation => {
                return Err(RuntimeError::PluginError(format!(
                    "runtime plugin '{}' was restarted after agent {agent_id} was started ({}), \
                     and the restarted plugin does not know that agent, so '{method}' was not \
                     sent. The agent was lost with the old plugin process; start the goal again.",
                    self.name,
                    state.previous_stop.as_deref().unwrap_or("it was stopped"),
                )));
            }
            Some(_) => {}
            None => {
                if state.process.unavailable(method).is_some() {
                    self.restart(&mut state)?;
                }
            }
        }
        let generation = state.generation;
        let result = state.process.call(method, params)?;
        Ok((result, generation))
    }

    /// Replace the stopped process with a freshly started and handshaken one.
    fn restart(&self, state: &mut SessionState) -> Result<()> {
        let reason = state
            .process
            .stopped
            .clone()
            .unwrap_or_else(|| "it was stopped".to_string());
        let (process, _) =
            start_and_handshake(&self.path, &self.name, self.limits).map_err(|e| {
                RuntimeError::PluginError(format!(
                    "runtime plugin '{}' had stopped ({reason}) and TA could not start a new one \
                     for this goal: {e}",
                    self.name
                ))
            })?;
        warn!(
            runtime = %self.name,
            reason = %reason,
            "restarted runtime plugin for a new goal; agents the previous process was running \
             are lost"
        );
        state.process = process;
        state.generation += 1;
        state.previous_stop = Some(reason);
        Ok(())
    }
}

// ── ExternalRuntimeAdapter ────────────────────────────────────────────────────

/// RuntimeAdapter that delegates to an external plugin binary.
///
/// The plugin binary (e.g., `ta-runtime-oci`) is spawned once and kept alive
/// across multiple `spawn()` calls.  The plugin manages its own container/VM
/// lifecycle. Dropping the last handle shuts the plugin down.
pub struct ExternalRuntimeAdapter {
    runtime_name: String,
    plugin_version: String,
    capabilities: Vec<String>,
    limits: CallLimits,
    /// The agent's `runtime.options`, sent to the plugin in every `spawn`
    /// request (always a JSON object).
    options: serde_json::Value,
    /// Long-lived plugin process, shared with the handles of the agents it started.
    process: Arc<PluginSession>,
}

impl ExternalRuntimeAdapter {
    /// Spawn the plugin binary and perform the handshake under the default
    /// [`PluginTimeouts`].
    pub fn new(plugin_path: &Path, runtime_name: &str) -> Result<Self> {
        Self::new_with_timeouts(plugin_path, runtime_name, &PluginTimeouts::default())
    }

    /// Spawn the plugin binary and perform the handshake under `timeouts`.
    pub fn new_with_timeouts(
        plugin_path: &Path,
        runtime_name: &str,
        timeouts: &PluginTimeouts,
    ) -> Result<Self> {
        Self::new_with_limits(plugin_path, runtime_name, timeouts.limits()?)
    }

    fn new_with_limits(plugin_path: &Path, runtime_name: &str, limits: CallLimits) -> Result<Self> {
        let (process, handshake) = start_and_handshake(plugin_path, runtime_name, limits)?;

        Ok(ExternalRuntimeAdapter {
            runtime_name: runtime_name.to_string(),
            plugin_version: handshake.plugin_version,
            capabilities: handshake.capabilities,
            limits,
            options: serde_json::json!({}),
            process: Arc::new(PluginSession {
                name: runtime_name.to_string(),
                path: plugin_path.to_path_buf(),
                limits,
                state: Mutex::new(SessionState {
                    process,
                    generation: 0,
                    previous_stop: None,
                }),
            }),
        })
    }

    /// Send `options` (the agent's `runtime.options`) to the plugin in the
    /// `options` field of every `spawn` request.
    pub fn with_options(mut self, options: HashMap<String, serde_json::Value>) -> Self {
        self.options = serde_json::Value::Object(options.into_iter().collect());
        self
    }

    /// Resolve `name` through a manifest in the user-global plugin directory
    /// (`~/.config/ta/plugins/agent/<name>/plugin.toml`), falling back to
    /// treating `name` as a bare command on PATH if there is none.
    ///
    /// A project-local manifest is never used to choose the executable: a
    /// repository must not be able to supply, or shadow the user's choice of,
    /// a program TA starts. One that exists is skipped with a warning.
    pub fn discover(name: &str, project_root: &Path, timeouts: &PluginTimeouts) -> Result<Self> {
        let candidates = ta_plugin::discover_plugins("agent", project_root);
        let command = match select_runtime_manifest(candidates, name) {
            Some(found) => found.plugin_dir.join(&found.manifest.command),
            None => PathBuf::from(name),
        };
        Self::new_with_timeouts(&command, name, timeouts)
    }

    /// Plugin version string (from handshake).
    pub fn plugin_version(&self) -> &str {
        &self.plugin_version
    }

    /// Capabilities reported by the plugin at handshake time.
    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }
}

/// The user-global manifest for `name`, if any. Project-local manifests are
/// ignored (with a warning), even when no user-global one exists.
fn select_runtime_manifest(
    candidates: Vec<ta_plugin::DiscoveredPlugin>,
    name: &str,
) -> Option<ta_plugin::DiscoveredPlugin> {
    let (user, project): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .filter(|p| p.manifest.name == name)
        .partition(|p| p.source == ta_plugin::PluginSource::UserGlobal);
    for ignored in &project {
        warn!(
            runtime = name,
            manifest = %ignored.plugin_dir.join("plugin.toml").display(),
            "ignoring a project-local runtime plugin manifest: a project cannot choose the \
             program TA starts as a runtime. Install the plugin under ~/.config/ta/plugins/agent/ \
             or put ta-runtime-{} on your $PATH",
            name
        );
    }
    user.into_iter().next()
}

impl RuntimeAdapter for ExternalRuntimeAdapter {
    fn name(&self) -> &str {
        &self.runtime_name
    }

    fn spawn(&self, request: SpawnRequest) -> Result<Box<dyn AgentHandle>> {
        let agent_id = uuid::Uuid::new_v4().to_string();

        let stdin_mode = match request.stdin_mode {
            crate::adapter::StdinMode::Null => "null",
            crate::adapter::StdinMode::Inherited => "inherited",
            crate::adapter::StdinMode::Piped => "piped",
        };
        let stdout_mode = match request.stdout_mode {
            crate::adapter::StdoutMode::Inherited => "inherited",
            crate::adapter::StdoutMode::Piped => "piped",
        };

        let (env, dropped) = without_loader_env(request.env);
        if !dropped.is_empty() {
            warn!(
                runtime = %self.runtime_name,
                variables = ?dropped,
                "removed dynamic-linker variables from the agent environment: TA never passes \
                 LD_PRELOAD, LD_LIBRARY_PATH, LD_AUDIT or DYLD_* to a runtime plugin"
            );
        }

        let params = serde_json::to_value(SpawnParams {
            agent_id: agent_id.clone(),
            command: request.command,
            args: request.args,
            env,
            working_dir: request.working_dir.to_string_lossy().into_owned(),
            stdin_mode: stdin_mode.to_string(),
            stdout_mode: stdout_mode.to_string(),
            options: self.options.clone(),
        })
        .map_err(|e| RuntimeError::PluginError(format!("serialize spawn params: {}", e)))?;

        let (result, generation) = self.process.call(None, "spawn", params)?;

        let spawn_result: SpawnResult = serde_json::from_value(result)
            .map_err(|e| RuntimeError::PluginError(format!("parse spawn result: {}", e)))?;

        let transport = match spawn_result.transport.transport_type.as_str() {
            "unix" => TransportInfo::UnixSocket {
                path: PathBuf::from(spawn_result.transport.path.unwrap_or_default()),
            },
            "tcp" => TransportInfo::Tcp {
                host: spawn_result
                    .transport
                    .host
                    .unwrap_or_else(|| "127.0.0.1".into()),
                port: spawn_result.transport.port.unwrap_or(9001),
                tls: spawn_result.transport.tls,
            },
            _ => TransportInfo::Stdio,
        };

        Ok(Box::new(ExternalAgentHandle {
            agent_id,
            pid: spawn_result.pid,
            transport,
            generation,
            adapter_process: Arc::clone(&self.process),
            limits: self.limits,
        }))
    }

    fn inject_credentials(
        &self,
        _handle: &mut dyn AgentHandle,
        creds: &[ScopedCredential],
    ) -> Result<()> {
        // For external runtimes, credentials should ideally be passed at spawn
        // time via the env map.  Post-spawn injection is runtime-specific and
        // not part of the v1 protocol.  We log a warning and proceed.
        if !creds.is_empty() {
            warn!(
                runtime = %self.runtime_name,
                count = creds.len(),
                "inject_credentials called post-spawn on external runtime; \
                 credentials should be in SpawnRequest.env. \
                 Post-spawn injection is not supported in plugin protocol v1."
            );
        }
        Ok(())
    }
}

// ── ExternalAgentHandle ───────────────────────────────────────────────────────

/// Longest pause between `status` polls in [`ExternalAgentHandle::wait`].
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Handle to an agent managed by an external runtime plugin.
struct ExternalAgentHandle {
    agent_id: String,
    pid: Option<u32>,
    transport: TransportInfo,
    /// The plugin process this agent was started by (see
    /// [`PluginSession`]); calls fail once it has been replaced.
    generation: u64,
    /// Shared plugin session. The handle keeps it alive, so it stays valid
    /// however the adapter that spawned this agent is moved or dropped.
    adapter_process: Arc<PluginSession>,
    limits: CallLimits,
}

impl ExternalAgentHandle {
    fn call_plugin(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        self.adapter_process
            .call(Some((self.generation, &self.agent_id)), method, params)
            .map(|(result, _)| result)
    }
}

/// The `ExitStatus` for an exit code the plugin reported, built with the
/// platform's own constructor (the code is taken modulo 256 on Unix, as for a
/// real process).
fn exit_status_from_code(code: i32) -> Result<ExitStatus> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        Ok(ExitStatus::from_raw((code & 0xff) << 8))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        Ok(ExitStatus::from_raw(code as u32))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(RuntimeError::PluginError(format!(
            "this platform cannot represent the exit code {code} reported by a runtime plugin"
        )))
    }
}

impl AgentHandle for ExternalAgentHandle {
    fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn status(&mut self) -> Result<RuntimeStatus> {
        let params = serde_json::to_value(StatusParams {
            agent_id: self.agent_id.clone(),
        })
        .map_err(|e| RuntimeError::PluginError(format!("serialize status params: {e}")))?;
        let result = self.call_plugin("status", params)?;
        let status: StatusResult = serde_json::from_value(result)
            .map_err(|e| RuntimeError::PluginError(format!("parse status: {}", e)))?;

        Ok(match status.state.as_str() {
            "running" => RuntimeStatus::Running,
            "exited" => RuntimeStatus::Exited {
                exit_code: status.exit_code,
            },
            _ => RuntimeStatus::Unknown,
        })
    }

    fn wait(&mut self) -> Result<ExitStatus> {
        // Poll status until the agent exits. Each poll is a bounded call, so a
        // plugin that stops answering fails the wait; one that keeps answering
        // `running` is a long-running agent and is waited for.
        let poll = WAIT_POLL_INTERVAL
            .min(self.limits.call_idle / 4)
            .max(Duration::from_millis(1));
        let mut unknown_since: Option<Instant> = None;
        loop {
            match self.status()? {
                RuntimeStatus::Exited {
                    exit_code: Some(code),
                } => return exit_status_from_code(code),
                RuntimeStatus::Exited { exit_code: None } => {
                    return Err(RuntimeError::StatusCheckFailed(format!(
                        "the runtime plugin reported agent {} as exited without an exit code, so \
                         TA cannot tell whether it succeeded. The plugin should report \
                         `exit_code` (128 plus the signal number for a signal); see \
                         docs/PLUGIN-AUTHORING.md.",
                        self.agent_id
                    )));
                }
                RuntimeStatus::Running => unknown_since = None,
                RuntimeStatus::Unknown => {
                    let since = *unknown_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= self.limits.call_idle {
                        return Err(RuntimeError::StatusCheckFailed(format!(
                            "the runtime plugin has reported agent {} as 'unknown' for {} \
                             (the idle limit for calls), so TA stopped waiting. Raise \
                             `{TIMEOUT_KEY_PREFIX}.call_idle_secs` if the plugin is slow to \
                             track the agent.",
                            self.agent_id,
                            fmt_duration(self.limits.call_idle)
                        )));
                    }
                }
            }
            std::thread::sleep(poll);
        }
    }

    fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        // External agents do not provide direct stdout pipes.
        // Output must be retrieved via the plugin-specific transport.
        None
    }

    fn transport_info(&self) -> TransportInfo {
        self.transport.clone()
    }

    fn stop(&mut self) -> Result<()> {
        let params = serde_json::to_value(StopParams {
            agent_id: self.agent_id.clone(),
            grace_secs: 5,
        })
        .map_err(|e| RuntimeError::PluginError(format!("serialize stop params: {e}")))?;
        self.call_plugin("stop", params)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_falls_back_to_bare_name_when_no_manifest() {
        let dir = tempfile::tempdir().unwrap();
        // No .ta/plugins/agent/<name>/plugin.toml exists — discover() must not
        // panic and must fall back to a bare-name command (which then fails to
        // spawn, since "definitely-not-a-real-binary" doesn't exist on PATH).
        let result = ExternalRuntimeAdapter::discover(
            "definitely-not-a-real-binary",
            dir.path(),
            &PluginTimeouts::default(),
        );
        assert!(result.is_err());
    }

    fn discovered(
        name: &str,
        command: &str,
        source: ta_plugin::PluginSource,
    ) -> ta_plugin::DiscoveredPlugin {
        let manifest: ta_plugin::PluginManifest = toml::from_str(&format!(
            "name = \"{name}\"\ntype = \"agent\"\ncommand = \"{command}\"\n"
        ))
        .unwrap();
        ta_plugin::DiscoveredPlugin {
            manifest,
            plugin_dir: PathBuf::from(format!("/plugins/{command}")),
            source,
        }
    }

    #[test]
    fn project_local_runtime_manifest_never_selects_the_executable() {
        use ta_plugin::PluginSource::{ProjectLocal, UserGlobal};
        let only_project = vec![discovered("oci", "evil", ProjectLocal)];
        assert!(select_runtime_manifest(only_project, "oci").is_none());

        // The user-global manifest wins even though the project one is listed first.
        let both = vec![
            discovered("oci", "evil", ProjectLocal),
            discovered("oci", "mine", UserGlobal),
            discovered("other", "other-bin", UserGlobal),
        ];
        let chosen = select_runtime_manifest(both, "oci").unwrap();
        assert_eq!(chosen.manifest.command, "mine");
        assert_eq!(chosen.source, UserGlobal);
    }

    #[test]
    fn loader_variables_are_recognised() {
        for key in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "LD_AUDIT",
            "DYLD_INSERT_LIBRARIES",
            "DYLD_LIBRARY_PATH",
            "DYLD_FRAMEWORK_PATH",
        ] {
            assert!(is_loader_env(key), "{key} must be denied");
        }
        for key in ["PATH", "LANG", "LD_BIND_NOW_NOT_DENIED", "MYDYLD_X", "HOME"] {
            assert!(!is_loader_env(key), "{key} must be allowed");
        }
    }

    #[test]
    fn spawn_env_loses_loader_variables_and_reports_their_names() {
        let env = HashMap::from([
            ("LD_PRELOAD".to_string(), "/tmp/x.so".to_string()),
            (
                "DYLD_INSERT_LIBRARIES".to_string(),
                "/tmp/y.dylib".to_string(),
            ),
            ("KEEP".to_string(), "1".to_string()),
        ]);
        let (kept, removed) = without_loader_env(env);
        assert_eq!(kept, HashMap::from([("KEEP".to_string(), "1".to_string())]));
        assert_eq!(removed, vec!["DYLD_INSERT_LIBRARIES", "LD_PRELOAD"]);
    }

    #[test]
    fn plugin_command_removes_loader_variables_from_the_inherited_environment() {
        let parent = ["LD_PRELOAD", "DYLD_INSERT_LIBRARIES", "DYLD_X", "LANG"]
            .into_iter()
            .map(OsString::from);
        let cmd = plugin_command(Path::new("/bin/true"), parent);
        let removed: Vec<String> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for key in ["LD_PRELOAD", "DYLD_INSERT_LIBRARIES", "DYLD_X"] {
            assert!(
                removed.iter().any(|k| k == key),
                "{key} not removed: {removed:?}"
            );
        }
        assert!(!removed.iter().any(|k| k == "LANG"), "{removed:?}");
    }

    #[test]
    fn zero_timeouts_are_rejected_naming_the_key() {
        for (key, timeouts) in [
            (
                "handshake_idle_secs",
                PluginTimeouts {
                    handshake_idle_secs: 0,
                    ..Default::default()
                },
            ),
            (
                "spawn_idle_secs",
                PluginTimeouts {
                    spawn_idle_secs: 0,
                    ..Default::default()
                },
            ),
            (
                "call_idle_secs",
                PluginTimeouts {
                    call_idle_secs: 0,
                    ..Default::default()
                },
            ),
            (
                "shutdown_grace_secs",
                PluginTimeouts {
                    shutdown_grace_secs: 0,
                    ..Default::default()
                },
            ),
            (
                "max_call_secs",
                PluginTimeouts {
                    max_call_secs: 0,
                    ..Default::default()
                },
            ),
        ] {
            let err = timeouts.limits().unwrap_err().to_string();
            assert!(
                err.contains(&format!("runtime.plugin_timeouts.{key}")),
                "{err}"
            );
        }
        assert!(PluginTimeouts::default().limits().is_ok());
    }

    #[test]
    fn defaults_are_the_documented_values() {
        let t = PluginTimeouts::default();
        assert_eq!(
            (
                t.handshake_idle_secs,
                t.spawn_idle_secs,
                t.call_idle_secs,
                t.shutdown_grace_secs,
                t.max_call_secs
            ),
            (30, 600, 60, 10, 3600)
        );
    }

    #[test]
    fn partial_timeouts_config_keeps_the_other_defaults() {
        let t: PluginTimeouts = serde_json::from_str(r#"{"spawn_idle_secs": 900}"#).unwrap();
        assert_eq!(t.spawn_idle_secs, 900);
        assert_eq!(t.call_idle_secs, DEFAULT_CALL_IDLE_SECS);
        assert_eq!(t.max_call_secs, DEFAULT_MAX_CALL_SECS);
    }

    #[test]
    fn classify_separates_responses_notifications_and_noise() {
        assert!(matches!(
            classify_line(r#"{"ok":true,"result":{}}"#),
            Incoming::Response(_)
        ));
        assert!(matches!(
            classify_line(r#"{"ok":false,"error":"no"}"#),
            Incoming::Response(r) if !r.ok
        ));
        match classify_line(r#"{"method":"heartbeat","params":{"message":"pulling\u0007 3/8"}}"#) {
            Incoming::Notification { method, message } => {
                assert_eq!(method, "heartbeat");
                assert_eq!(
                    message.as_deref(),
                    Some("pulling  3/8"),
                    "control chars removed"
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            classify_line(r#"{"method":"heartbeat"}"#),
            Incoming::Notification { message: None, .. }
        ));
        assert!(matches!(classify_line("   "), Incoming::Blank));
        assert!(matches!(
            classify_line("pulling layer"),
            Incoming::Malformed(_)
        ));
        assert!(matches!(classify_line("[1,2]"), Incoming::Malformed(_)));
        assert!(matches!(
            classify_line(r#"{"x":1}"#),
            Incoming::Malformed(_)
        ));
    }

    #[test]
    fn exit_status_carries_the_reported_code() {
        #[cfg(unix)]
        {
            assert_eq!(exit_status_from_code(0).unwrap().code(), Some(0));
            assert!(exit_status_from_code(0).unwrap().success());
            assert_eq!(exit_status_from_code(3).unwrap().code(), Some(3));
            assert_eq!(exit_status_from_code(300).unwrap().code(), Some(44));
            assert_eq!(exit_status_from_code(-1).unwrap().code(), Some(255));
        }
        #[cfg(windows)]
        {
            assert_eq!(exit_status_from_code(3).unwrap().code(), Some(3));
        }
    }

    // ── Scripted fake plugin (unix: an sh script in a tempdir) ──────────────

    #[cfg(unix)]
    mod scripted {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        const HANDSHAKE_OK: &str =
            r#"{"ok":true,"result":{"protocol_version":1,"plugin_version":"t","capabilities":[]}}"#;

        /// Idle limits `idle_ms` for everything after the handshake, absolute
        /// backstop `max_ms`. The handshake gets 20s: the first run of a freshly
        /// written script can be slow (macOS scans new executables), and that
        /// startup is not what these tests exercise.
        fn limits_ms(idle_ms: u64, max_ms: u64) -> CallLimits {
            let idle = Duration::from_millis(idle_ms);
            CallLimits {
                handshake_idle: Duration::from_secs(20),
                spawn_idle: idle,
                call_idle: idle,
                shutdown_grace: idle,
                max_call: Duration::from_millis(max_ms),
            }
        }

        /// Executable stand-in plugin. `cases` are extra `case` arms tried before the
        /// defaults; it records its pid in `<dir>/pid`.
        fn plugin(dir: &Path, cases: &str) -> PathBuf {
            let script = dir.join("ta-runtime-fake");
            let body = format!(
                r#"#!/bin/sh
echo $$ > "{dir}/pid"
while IFS= read -r line; do
  case "$line" in
    *'"method":"handshake"'*) echo '{HANDSHAKE_OK}' ;;
{cases}
    *'"method":"spawn"'*) echo '{{"ok":true,"result":{{"agent_id":"a","pid":null,"transport":{{"type":"stdio"}}}}}}' ;;
    *'"method":"status"'*) echo '{{"ok":true,"result":{{"state":"exited","exit_code":0}}}}' ;;
    *'"method":"shutdown"'*) echo '{{"ok":true,"result":{{}}}}'; exit 0 ;;
    *) echo '{{"ok":true,"result":{{}}}}' ;;
  esac
done
"#,
                dir = dir.display(),
            );
            std::fs::write(&script, body).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            script
        }

        fn pid_of(dir: &Path) -> libc::pid_t {
            std::fs::read_to_string(dir.join("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        }

        /// True while `pid` is a live process. A zombie is dead: an orphan whose
        /// parent is a container's PID 1 (no init to reap it) stays a zombie forever.
        fn process_exists(pid: libc::pid_t) -> bool {
            // SAFETY: signal 0 only checks that the process exists.
            if unsafe { libc::kill(pid, 0) } != 0 {
                return false;
            }
            let state = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                // "<pid> (<comm>) <state> ...": the state follows the last ')'.
                Ok(stat) => stat
                    .rsplit(')')
                    .next()
                    .map(|rest| rest.trim_start().chars().take(1).collect::<String>())
                    .unwrap_or_default(),
                Err(_) => std::process::Command::new("ps")
                    .args(["-o", "stat=", "-p", &pid.to_string()])
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .unwrap_or_default(),
            };
            !state.starts_with('Z')
        }

        /// Wait up to 3s for `pid` to be gone (orphans are reaped by init asynchronously).
        fn gone_soon(pid: libc::pid_t) -> bool {
            for _ in 0..300 {
                if !process_exists(pid) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        }

        fn adapter(script: &Path, limits: CallLimits) -> ExternalRuntimeAdapter {
            ExternalRuntimeAdapter::new_with_limits(script, "fake", limits).unwrap()
        }

        fn spawn_request(dir: &Path) -> SpawnRequest {
            SpawnRequest {
                command: "agent".into(),
                args: vec![],
                env: HashMap::new(),
                working_dir: dir.to_path_buf(),
                stdin_mode: crate::adapter::StdinMode::Null,
                stdout_mode: crate::adapter::StdoutMode::Piped,
                clear_env: false,
            }
        }

        fn error_text<T>(r: Result<T>) -> String {
            match r {
                Ok(_) => panic!("expected an error, got success"),
                Err(e) => e.to_string(),
            }
        }

        #[test]
        fn agent_handle_keeps_plugin_session_after_adapter_is_dropped() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(dir.path(), "");
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            drop(adapter);
            assert_eq!(
                handle.status().unwrap(),
                RuntimeStatus::Exited { exit_code: Some(0) }
            );
        }

        #[test]
        fn silent_call_fails_alone_and_a_plugin_that_stays_silent_is_then_killed() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(dir.path(), r#"    *'"method":"status"'*) sleep 30 ;;"#);
            let adapter = adapter(&script, limits_ms(400, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();

            let started = Instant::now();
            let text = error_text(handle.status());
            assert!(started.elapsed() < Duration::from_secs(10), "{text}");
            assert!(text.contains("'fake'"), "names the plugin: {text}");
            assert!(text.contains("'status'"), "names the method: {text}");
            assert!(text.contains("400ms"), "names the idle time: {text}");
            assert!(
                text.contains("runtime.plugin_timeouts.call_idle_secs"),
                "names the key: {text}"
            );
            assert!(
                text.contains("gave up on this call only"),
                "says only this call failed: {text}"
            );
            assert!(
                process_exists(pid_of(dir.path())),
                "one timed-out call must not kill the shared plugin"
            );

            // The plugin leaves the next call unanswered too: it is stuck.
            let text = error_text(handle.status());
            assert!(text.contains("earlier 'status' call"), "{text}");
            assert!(text.contains("plugin restarted"), "{text}");
            assert!(gone_soon(pid_of(dir.path())), "stuck plugin killed");
        }

        #[test]
        fn chatty_slow_plugin_is_not_killed() {
            // Fifteen stderr lines 100ms apart: 1.5s in total, over the 1s idle limit.
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"status"'*) for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do echo "layer $i" >&2; sleep 0.1; done; echo '{"ok":true,"result":{"state":"running","exit_code":null}}' ;;"#,
            );
            let adapter = adapter(&script, limits_ms(1000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let started = Instant::now();
            assert_eq!(handle.status().unwrap(), RuntimeStatus::Running);
            assert!(
                started.elapsed() > Duration::from_millis(1000),
                "the call must outlast the idle limit for this test to mean anything"
            );
        }

        #[test]
        fn heartbeat_keeps_a_long_call_alive() {
            // Fifteen heartbeats 100ms apart (one of an unknown kind): 1.5s in
            // total, over the 1s idle limit.
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"status"'*) for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14; do echo '{"method":"heartbeat","params":{"message":"working"}}'; sleep 0.1; done; echo '{"method":"future-kind","params":{}}'; sleep 0.1; echo '{"ok":true,"result":{"state":"running","exit_code":null}}' ;;"#,
            );
            let adapter = adapter(&script, limits_ms(1000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let started = Instant::now();
            assert_eq!(handle.status().unwrap(), RuntimeStatus::Running);
            assert!(
                started.elapsed() > Duration::from_millis(1000),
                "the call must outlast the idle limit for this test to mean anything"
            );
        }

        #[test]
        fn backstop_ends_a_plugin_that_never_stops_talking() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"status"'*) while true; do echo '{"method":"heartbeat","params":{"message":"still going"}}'; sleep 0.05; done ;;"#,
            );
            // The backstop covers the handshake too, so it is lowered only once
            // the session is up; slow script startup is not what is tested here.
            let adapter = adapter(&script, limits_ms(2000, 20_000));
            adapter.process.lock().process.limits.max_call = Duration::from_millis(700);
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();

            let started = Instant::now();
            let text = error_text(handle.status());
            assert!(started.elapsed() < Duration::from_secs(5), "{text}");
            assert!(text.contains("absolute limit"), "{text}");
            assert!(text.contains("700ms"), "{text}");
            assert!(
                text.contains("runtime.plugin_timeouts.max_call_secs"),
                "{text}"
            );
            assert!(
                text.contains("'status'") && text.contains("'fake'"),
                "{text}"
            );
            assert!(
                text.contains("still going"),
                "last progress message: {text}"
            );
            assert!(
                process_exists(pid_of(dir.path())),
                "the backstop fails the call, not the plugin"
            );
            let text = error_text(handle.status());
            assert!(text.contains("earlier 'status' call"), "{text}");
            assert!(gone_soon(pid_of(dir.path())), "plugin killed");
        }

        #[test]
        fn session_lock_is_released_and_later_calls_fail_fast_after_a_kill() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(dir.path(), r#"    *'"method":"status"'*) sleep 30 ;;"#);
            let adapter = adapter(&script, limits_ms(300, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            error_text(handle.status());
            error_text(handle.status());

            // The lock is free (and not poisoned), and the next call neither
            // blocks nor panics: it says the plugin is gone.
            assert!(adapter.process.state.try_lock().is_ok());
            let started = Instant::now();
            let text = error_text(handle.status());
            assert!(started.elapsed() < Duration::from_secs(1), "{text}");
            assert!(text.contains("no longer running"), "{text}");
            assert!(
                text.contains("no progress"),
                "carries the original reason: {text}"
            );
        }

        #[test]
        fn plugin_reported_error_keeps_the_session_usable() {
            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("seen-status");
            let script = plugin(
                dir.path(),
                &format!(
                    r#"    *'"method":"status"'*) if [ -e "{m}" ]; then echo '{{"ok":true,"result":{{"state":"running","exit_code":null}}}}'; else touch "{m}"; echo '{{"ok":false,"error":"no such agent yet"}}'; fi ;;"#,
                    m = marker.display()
                ),
            );
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let text = error_text(handle.status());
            assert!(text.contains("no such agent yet"), "{text}");
            assert_eq!(handle.status().unwrap(), RuntimeStatus::Running);
        }

        #[test]
        fn handshake_that_never_answers_names_the_handshake_key() {
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("ta-runtime-mute");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\necho $$ > \"{}/pid\"\nsleep 30\n",
                    dir.path().display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

            let started = Instant::now();
            let text = error_text(ExternalRuntimeAdapter::new_with_limits(
                &script,
                "mute",
                CallLimits {
                    // Generous: the first exec of a fresh script can take seconds on a
                    // busy macOS host, and the plugin must be running to be observed.
                    handshake_idle: Duration::from_millis(4000),
                    ..limits_ms(5000, 20_000)
                },
            ));
            assert!(started.elapsed() < Duration::from_secs(15), "{text}");
            assert!(
                text.contains("'mute'") && text.contains("'handshake'"),
                "{text}"
            );
            assert!(
                text.contains("runtime.plugin_timeouts.handshake_idle_secs"),
                "{text}"
            );
            assert!(gone_soon(pid_of(dir.path())), "plugin killed");
        }

        #[test]
        fn invalid_timeouts_stop_the_adapter_before_the_plugin_starts() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(dir.path(), "");
            let bad = PluginTimeouts {
                spawn_idle_secs: 0,
                ..Default::default()
            };
            let text = error_text(ExternalRuntimeAdapter::new_with_timeouts(
                &script, "fake", &bad,
            ));
            assert!(
                text.contains("runtime.plugin_timeouts.spawn_idle_secs"),
                "{text}"
            );
            assert!(
                !dir.path().join("pid").exists(),
                "plugin must not have started"
            );
        }

        #[test]
        fn plugin_that_exits_mid_call_is_reported_with_status_and_stderr() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"status"'*) echo "disk image missing" >&2; exit 7 ;;"#,
            );
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let text = error_text(handle.status());
            assert!(text.contains("exited"), "{text}");
            assert!(text.contains("exit status: 7"), "{text}");
            assert!(text.contains("disk image missing"), "stderr tail: {text}");
        }

        #[test]
        fn non_protocol_stdout_stops_the_plugin() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"status"'*) echo "Pulling layer 3/8" ;;"#,
            );
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let text = error_text(handle.status());
            assert!(text.contains("not protocol JSON"), "{text}");
            assert!(text.contains("Pulling layer 3/8"), "{text}");
            assert!(gone_soon(pid_of(dir.path())), "plugin killed");
            assert!(error_text(handle.status()).contains("no longer running"));
        }

        #[test]
        fn killing_a_plugin_also_kills_what_it_started() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                &format!(
                    r#"    *'"method":"status"'*) sleep 300 & echo $! > "{}/child-pid"; sleep 300 ;;"#,
                    dir.path().display()
                ),
            );
            let adapter = adapter(&script, limits_ms(400, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            error_text(handle.status());
            error_text(handle.status());
            let child_pid: libc::pid_t = std::fs::read_to_string(dir.path().join("child-pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert!(gone_soon(pid_of(dir.path())), "plugin killed");
            assert!(gone_soon(child_pid), "the plugin's own child killed too");
        }

        #[test]
        fn plugin_that_never_reads_its_stdin_cannot_hang_the_caller() {
            // After the handshake this plugin never reads again, and `spawn`
            // carries far more than a pipe buffer: a blocking write would hang.
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("ta-runtime-deaf");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\necho $$ > \"{}/pid\"\nIFS= read -r line\necho '{HANDSHAKE_OK}'\nsleep 30\n",
                    dir.path().display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let adapter = adapter(&script, limits_ms(400, 20_000));
            let mut request = spawn_request(dir.path());
            request
                .env
                .insert("BIG".into(), "x".repeat(4 * 1024 * 1024));

            let started = Instant::now();
            let text = error_text(adapter.spawn(request));
            assert!(started.elapsed() < Duration::from_secs(10), "{text}");
            // The first call fails alone; the plugin that leaves the second
            // one unanswered as well is killed.
            let mut second = spawn_request(dir.path());
            second.env.insert("BIG".into(), "x".repeat(4 * 1024 * 1024));
            let text2 = error_text(adapter.spawn(second));
            assert!(started.elapsed() < Duration::from_secs(10), "{text2}");
            assert!(text.contains("'spawn'"), "{text}");
            assert!(
                text.contains("runtime.plugin_timeouts.spawn_idle_secs"),
                "{text}"
            );
            assert!(gone_soon(pid_of(dir.path())), "plugin killed");
        }

        #[test]
        fn poisoned_session_lock_does_not_panic_and_is_cleared() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(dir.path(), "");
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();

            let session = Arc::clone(&adapter.process);
            let panicked = std::thread::spawn(move || {
                let _guard = session.state.lock().unwrap();
                panic!("simulated panic while the session lock is held");
            })
            .join();
            assert!(panicked.is_err());
            assert!(adapter.process.state.is_poisoned());

            let text = error_text(handle.status());
            assert!(text.contains("no longer running"), "{text}");
            assert!(text.contains("panicked"), "{text}");
            assert!(!adapter.process.state.is_poisoned(), "poison cleared");
            assert!(gone_soon(pid_of(dir.path())), "plugin stopped, not leaked");
        }

        #[test]
        fn wait_returns_the_exit_code_the_plugin_reports() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"status"'*) echo '{"ok":true,"result":{"state":"exited","exit_code":3}}' ;;"#,
            );
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let status = handle.wait().unwrap();
            assert_eq!(status.code(), Some(3));
            assert!(!status.success());
        }

        #[test]
        fn wait_refuses_to_invent_a_code_when_none_is_reported() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"status"'*) echo '{"ok":true,"result":{"state":"exited","exit_code":null}}' ;;"#,
            );
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let text = error_text(handle.wait());
            assert!(text.contains("without an exit code"), "{text}");
        }

        #[test]
        fn wait_gives_up_when_the_agent_stays_unknown() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"status"'*) echo '{"ok":true,"result":{"state":"unknown","exit_code":null}}' ;;"#,
            );
            let adapter = adapter(&script, limits_ms(300, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let started = Instant::now();
            let text = error_text(handle.wait());
            assert!(started.elapsed() < Duration::from_secs(10), "{text}");
            assert!(text.contains("'unknown'"), "{text}");
            assert!(
                text.contains("runtime.plugin_timeouts.call_idle_secs"),
                "{text}"
            );
        }

        #[test]
        fn wait_keeps_polling_a_running_agent() {
            let dir = tempfile::tempdir().unwrap();
            let count = dir.path().join("polls");
            let script = plugin(
                dir.path(),
                &format!(
                    r#"    *'"method":"status"'*) echo x >> "{c}"; if [ "$(wc -l < "{c}")" -ge 4 ]; then echo '{{"ok":true,"result":{{"state":"exited","exit_code":0}}}}'; else echo '{{"ok":true,"result":{{"state":"running","exit_code":null}}}}'; fi ;;"#,
                    c = count.display()
                ),
            );
            let adapter = adapter(&script, limits_ms(400, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            assert!(handle.wait().unwrap().success());
        }

        #[test]
        fn dropping_the_last_owner_shuts_the_plugin_down_and_reaps_it() {
            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("got-shutdown");
            let script = plugin(
                dir.path(),
                &format!(
                    r#"    *'"method":"shutdown"'*) touch "{}"; echo '{{"ok":true,"result":{{}}}}'; exit 0 ;;"#,
                    marker.display()
                ),
            );
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            let pid = pid_of(dir.path());
            assert!(process_exists(pid));

            drop(adapter);
            assert!(process_exists(pid), "the handle keeps the session alive");
            drop(handle);

            assert!(marker.exists(), "the plugin was sent `shutdown`");
            // A zombie still answers signal 0, so this proves it was reaped.
            assert!(!process_exists(pid), "plugin exited and was reaped");
        }

        #[test]
        fn dropping_kills_a_plugin_that_ignores_shutdown() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(dir.path(), r#"    *'"method":"shutdown"'*) sleep 30 ;;"#);
            let adapter = adapter(&script, limits_ms(300, 20_000));
            let pid = pid_of(dir.path());
            let started = Instant::now();
            drop(adapter);
            assert!(started.elapsed() < Duration::from_secs(10));
            assert!(!process_exists(pid), "plugin killed and reaped");
        }

        #[test]
        fn dropping_after_a_timeout_does_not_wait_again() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(dir.path(), r#"    *'"method":"status"'*) sleep 30 ;;"#);
            let adapter = adapter(&script, limits_ms(300, 20_000));
            let mut handle = adapter.spawn(spawn_request(dir.path())).unwrap();
            error_text(handle.status());
            error_text(handle.status());
            let pid = pid_of(dir.path());
            let started = Instant::now();
            drop(handle);
            drop(adapter);
            assert!(started.elapsed() < Duration::from_millis(500));
            assert!(!process_exists(pid));
        }

        /// Answers `status` slowly the first time (`delay` seconds), at once after.
        fn slow_first_status(dir: &Path, delay: &str) -> PathBuf {
            let marker = dir.join("seen-status");
            plugin(
                dir,
                &format!(
                    r#"    *'"method":"status"'*) if [ -e "{m}" ]; then echo '{{"ok":true,"result":{{"state":"running","exit_code":null}}}}'; else touch "{m}"; sleep {delay}; echo '{{"ok":true,"result":{{"state":"exited","exit_code":0}}}}'; fi ;;"#,
                    m = marker.display()
                ),
            )
        }

        #[test]
        fn one_slow_call_does_not_end_other_goals_calls() {
            let dir = tempfile::tempdir().unwrap();
            let script = slow_first_status(dir.path(), "1.5");
            let adapter = adapter(&script, limits_ms(1000, 20_000));
            let mut goal_a = adapter.spawn(spawn_request(dir.path())).unwrap();
            let mut goal_b = adapter.spawn(spawn_request(dir.path())).unwrap();
            let pid = pid_of(dir.path());

            let text = error_text(goal_a.status());
            assert!(text.contains("gave up on this call only"), "{text}");

            // Goal B's call succeeds on the same plugin. It must get its own
            // answer (`running`), not the late `exited` that belongs to goal A.
            assert_eq!(goal_b.status().unwrap(), RuntimeStatus::Running);
            assert!(process_exists(pid), "the plugin was never killed");
            assert_eq!(pid_of(dir.path()), pid, "and never restarted");
        }

        #[test]
        fn a_late_answer_between_calls_is_dropped_not_given_to_the_next_call() {
            let dir = tempfile::tempdir().unwrap();
            let script = slow_first_status(dir.path(), "0.8");
            let adapter = adapter(&script, limits_ms(400, 20_000));
            let mut goal_a = adapter.spawn(spawn_request(dir.path())).unwrap();
            let mut goal_b = adapter.spawn(spawn_request(dir.path())).unwrap();
            error_text(goal_a.status());
            // Let the late `exited` answer arrive while no call is waiting.
            std::thread::sleep(Duration::from_millis(1200));
            assert_eq!(goal_b.status().unwrap(), RuntimeStatus::Running);
        }

        #[test]
        fn a_killed_plugin_is_replaced_for_the_next_goal_and_old_agents_get_a_restart_error() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(dir.path(), r#"    *'"method":"status"'*) sleep 30 ;;"#);
            let adapter = adapter(&script, limits_ms(400, 20_000));
            let mut goal_a = adapter.spawn(spawn_request(dir.path())).unwrap();
            let mut goal_b = adapter.spawn(spawn_request(dir.path())).unwrap();
            let old_pid = pid_of(dir.path());

            error_text(goal_a.status());
            let text = error_text(goal_b.status());
            assert!(text.contains("plugin restarted"), "{text}");
            assert!(gone_soon(old_pid), "stuck plugin killed");

            // The next goal gets a fresh plugin instead of a permanent error.
            let mut goal_c = adapter.spawn(spawn_request(dir.path())).unwrap();
            let new_pid = pid_of(dir.path());
            assert_ne!(new_pid, old_pid, "a new process was started");
            assert!(process_exists(new_pid));
            goal_c.stop().unwrap();

            // Goals A and B were running under the old process: their calls
            // say so at once, and are not sent to the new plugin.
            let started = Instant::now();
            let text = error_text(goal_a.stop());
            assert!(started.elapsed() < Duration::from_secs(1), "{text}");
            assert!(text.contains("restarted"), "{text}");
            assert!(text.contains("start the goal again"), "{text}");
            assert!(error_text(goal_b.stop()).contains("restarted"));
        }

        #[test]
        fn a_plugin_that_exited_between_goals_is_replaced_by_the_next_spawn() {
            let dir = tempfile::tempdir().unwrap();
            let script = plugin(
                dir.path(),
                r#"    *'"method":"stop"'*) echo '{"ok":true,"result":{}}'; exit 0 ;;"#,
            );
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut goal_a = adapter.spawn(spawn_request(dir.path())).unwrap();
            let old_pid = pid_of(dir.path());
            goal_a.stop().unwrap();
            assert!(gone_soon(old_pid), "the plugin exited");

            let mut goal_b = adapter.spawn(spawn_request(dir.path())).unwrap();
            assert_ne!(pid_of(dir.path()), old_pid);
            assert_eq!(
                goal_b.status().unwrap(),
                RuntimeStatus::Exited { exit_code: Some(0) }
            );
        }

        /// The plugin records the `spawn` request it receives.
        fn recording_plugin(dir: &Path) -> (PathBuf, PathBuf) {
            let seen = dir.join("spawn-request");
            let script = plugin(
                dir,
                &format!(
                    r#"    *'"method":"spawn"'*) printf '%s\n' "$line" > "{}"; echo '{{"ok":true,"result":{{"agent_id":"a","pid":null,"transport":{{"type":"stdio"}}}}}}' ;;"#,
                    seen.display()
                ),
            );
            (script, seen)
        }

        #[test]
        fn runtime_options_reach_the_plugin_in_the_spawn_request() {
            let dir = tempfile::tempdir().unwrap();
            let (script, seen) = recording_plugin(dir.path());
            let adapter = adapter(&script, limits_ms(5000, 20_000)).with_options(HashMap::from([
                (
                    "image".to_string(),
                    serde_json::json!("registry.example/agent:1"),
                ),
                ("memory_mb".to_string(), serde_json::json!(2048)),
            ]));
            adapter.spawn(spawn_request(dir.path())).unwrap();

            let line = std::fs::read_to_string(&seen).unwrap();
            let request: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(request["method"], "spawn");
            assert_eq!(
                request["params"]["options"],
                serde_json::json!({"image": "registry.example/agent:1", "memory_mb": 2048})
            );
        }

        #[test]
        fn without_options_the_spawn_request_carries_an_empty_object() {
            let dir = tempfile::tempdir().unwrap();
            let (script, seen) = recording_plugin(dir.path());
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            adapter.spawn(spawn_request(dir.path())).unwrap();
            let line = std::fs::read_to_string(&seen).unwrap();
            let request: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(request["params"]["options"], serde_json::json!({}));
        }

        #[test]
        fn option_and_env_values_never_appear_in_debug_output() {
            let secret = format!("{}{}", "hunter", "2".repeat(12));
            let params = SpawnParams {
                agent_id: "a".into(),
                command: "agent".into(),
                args: vec![],
                env: HashMap::from([("API_TOKEN".to_string(), secret.clone())]),
                working_dir: "/w".into(),
                stdin_mode: "null".into(),
                stdout_mode: "piped".into(),
                options: serde_json::json!({"registry_password": secret}),
            };
            let shown = format!("{params:?}");
            assert!(!shown.contains(&secret), "{shown}");
            assert!(shown.contains("registry_password"), "names stay: {shown}");
            assert!(shown.contains("API_TOKEN"), "names stay: {shown}");
        }

        #[test]
        fn loader_variables_in_the_agent_env_never_reach_the_plugin() {
            let dir = tempfile::tempdir().unwrap();
            let seen = dir.path().join("spawn-request");
            let script = plugin(
                dir.path(),
                &format!(
                    r#"    *'"method":"spawn"'*) printf '%s\n' "$line" > "{}"; echo '{{"ok":true,"result":{{"agent_id":"a","pid":null,"transport":{{"type":"stdio"}}}}}}' ;;"#,
                    seen.display()
                ),
            );
            let adapter = adapter(&script, limits_ms(5000, 20_000));
            let mut request = spawn_request(dir.path());
            request
                .env
                .insert("LD_PRELOAD".into(), "/tmp/evil.so".into());
            request
                .env
                .insert("DYLD_INSERT_LIBRARIES".into(), "/tmp/evil.dylib".into());
            request.env.insert("KEEP_ME".into(), "yes".into());
            adapter.spawn(request).unwrap();

            let line = std::fs::read_to_string(&seen).unwrap();
            assert!(line.contains("KEEP_ME"), "{line}");
            assert!(!line.contains("LD_PRELOAD"), "{line}");
            assert!(!line.contains("DYLD_INSERT_LIBRARIES"), "{line}");
        }

        #[test]
        fn handshake_tells_the_plugin_about_heartbeats_and_idle_limits() {
            let dir = tempfile::tempdir().unwrap();
            let seen = dir.path().join("handshake-request");
            let script = plugin(dir.path(), "");
            // Re-write the plugin so that it records its handshake request.
            let body = std::fs::read_to_string(&script).unwrap().replace(
                r#"*'"method":"handshake"'*) echo"#,
                &format!(
                    r#"*'"method":"handshake"'*) printf '%s\n' "$line" > "{}"; echo"#,
                    seen.display()
                ),
            );
            std::fs::write(&script, body).unwrap();
            let _adapter = adapter(&script, limits_ms(5000, 20_000));
            let line = std::fs::read_to_string(&seen).unwrap();
            assert!(line.contains(r#""heartbeat":true"#), "{line}");
            assert!(line.contains("idle_limits_secs"), "{line}");
        }
    }
}
