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
// ## Session model
//
// Unlike VCS plugins (which are per-call), runtime plugins are LONG-LIVED:
//
//   1. TA spawns the plugin binary: `ta-runtime-oci --session <id>`
//   2. TA sends `handshake` to negotiate protocol version.
//   3. TA sends `spawn` to start the agent.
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

use std::collections::HashMap;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::adapter::{
    AgentHandle, Result, RuntimeAdapter, RuntimeError, RuntimeStatus, SpawnRequest, TransportInfo,
};
use crate::credential::ScopedCredential;

/// Protocol version implemented by this TA build.
pub const RUNTIME_PLUGIN_PROTOCOL_VERSION: u32 = 1;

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

// ── Handshake ─────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct HandshakeParams {
    protocol_version: u32,
    ta_version: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct HandshakeResult {
    protocol_version: u32,
    plugin_version: String,
    capabilities: Vec<String>,
}

// ── Spawn ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct SpawnParams {
    agent_id: String,
    command: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    working_dir: String,
    stdin_mode: String,  // "null" | "inherited" | "piped"
    stdout_mode: String, // "inherited" | "piped"
    options: serde_json::Value,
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

// ── Shutdown ─────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
#[allow(dead_code)]
struct ShutdownParams {}

// ── Plugin process management ─────────────────────────────────────────────────

/// A running plugin process with its stdin/stdout pipes.
struct PluginProcess {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout_reader: BufReader<std::process::ChildStdout>,
}

impl PluginProcess {
    /// Send a request and read back one response line.
    ///
    /// Line framing delegates to the shared `ta_plugin::transport` crate
    /// (also used by VCS/messaging/social plugins) — this is a long-lived
    /// process (spawn once, many calls), so it keeps its own `Child`/
    /// `stdin`/`stdout_reader` rather than using `call_json`'s per-call spawn.
    fn call(&mut self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        let req = PluginRequest {
            method: method.to_string(),
            params,
        };
        ta_plugin::transport::write_line(&mut self.stdin, &req)
            .map_err(|e| RuntimeError::PluginError(e.to_string()))?;

        let resp: PluginResponse = ta_plugin::transport::read_line(&mut self.stdout_reader)
            .map_err(|e| RuntimeError::PluginError(e.to_string()))?;

        if resp.ok {
            Ok(resp.result)
        } else {
            Err(RuntimeError::PluginError(
                resp.error.unwrap_or_else(|| "unknown error".to_string()),
            ))
        }
    }

    /// Send `shutdown` and wait for the plugin to exit.
    fn shutdown(mut self) {
        let _ = self.call("shutdown", serde_json::json!({}));
        let _ = self.child.wait();
    }
}

// ── ExternalRuntimeAdapter ────────────────────────────────────────────────────

/// RuntimeAdapter that delegates to an external plugin binary.
///
/// The plugin binary (e.g., `ta-runtime-oci`) is spawned once and kept alive
/// across multiple `spawn()` calls.  The plugin manages its own container/VM
/// lifecycle.
pub struct ExternalRuntimeAdapter {
    runtime_name: String,
    #[allow(dead_code)]
    plugin_path: PathBuf,
    plugin_version: String,
    capabilities: Vec<String>,
    /// Long-lived plugin process, shared with the handles of the agents it started.
    process: Arc<Mutex<PluginProcess>>,
}

impl ExternalRuntimeAdapter {
    /// Spawn the plugin binary and perform the handshake.
    pub fn new(plugin_path: &Path, runtime_name: &str) -> Result<Self> {
        let mut child = Command::new(plugin_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| {
                RuntimeError::PluginError(format!(
                    "Failed to spawn runtime plugin {}: {}",
                    plugin_path.display(),
                    e
                ))
            })?;

        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stdout_reader = BufReader::new(stdout);

        let mut proc = PluginProcess {
            child,
            stdin,
            stdout_reader,
        };

        // Perform handshake.
        let handshake_params = serde_json::to_value(HandshakeParams {
            protocol_version: RUNTIME_PLUGIN_PROTOCOL_VERSION,
            ta_version: env!("CARGO_PKG_VERSION").to_string(),
        })
        .unwrap();

        let result = proc.call("handshake", handshake_params)?;
        let handshake: HandshakeResult = serde_json::from_value(result)
            .map_err(|e| RuntimeError::PluginError(format!("handshake parse: {}", e)))?;

        if handshake.protocol_version != RUNTIME_PLUGIN_PROTOCOL_VERSION {
            proc.shutdown();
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

        Ok(ExternalRuntimeAdapter {
            runtime_name: runtime_name.to_string(),
            plugin_path: plugin_path.to_path_buf(),
            plugin_version: handshake.plugin_version,
            capabilities: handshake.capabilities,
            process: Arc::new(Mutex::new(proc)),
        })
    }

    /// Resolve `name` via `.ta/plugins/agent/<name>/plugin.toml` discovery
    /// (project-local then user-global), falling back to treating `name`
    /// as a bare command on PATH if no manifest is found.
    pub fn discover(name: &str, project_root: &Path) -> Result<Self> {
        let command = match ta_plugin::find_plugin("agent", name, project_root) {
            Some(found) => found.plugin_dir.join(&found.manifest.command),
            None => PathBuf::from(name),
        };
        Self::new(&command, name)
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

        let params = serde_json::to_value(SpawnParams {
            agent_id: agent_id.clone(),
            command: request.command,
            args: request.args,
            env: request.env,
            working_dir: request.working_dir.to_string_lossy().into_owned(),
            stdin_mode: stdin_mode.to_string(),
            stdout_mode: stdout_mode.to_string(),
            options: serde_json::json!({}),
        })
        .map_err(|e| RuntimeError::PluginError(format!("serialize spawn params: {}", e)))?;

        let result = self.process.lock().unwrap().call("spawn", params)?;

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
            adapter_process: Arc::clone(&self.process),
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

/// Handle to an agent managed by an external runtime plugin.
struct ExternalAgentHandle {
    agent_id: String,
    pid: Option<u32>,
    transport: TransportInfo,
    /// Shared plugin session. The handle keeps it alive, so it stays valid
    /// however the adapter that spawned this agent is moved or dropped.
    adapter_process: Arc<Mutex<PluginProcess>>,
}

impl ExternalAgentHandle {
    fn call_plugin(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        self.adapter_process.lock().unwrap().call(method, params)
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
        .unwrap();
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
        // Poll status until the agent exits.
        loop {
            match self.status()? {
                RuntimeStatus::Exited { .. } => {
                    // Return a synthetic ExitStatus representing success (0).
                    // Callers should use status() for the exit code.
                    // We can't construct a real ExitStatus from scratch on all platforms,
                    // so we run a trivial process to get one with the right code.
                    let code = match self.status()? {
                        RuntimeStatus::Exited { exit_code: Some(c) } => c,
                        _ => 0,
                    };
                    let exit = std::process::Command::new("sh")
                        .args(["-c", &format!("exit {}", code)])
                        .status()
                        .map_err(RuntimeError::Io)?;
                    return Ok(exit);
                }
                _ => std::thread::sleep(Duration::from_millis(500)),
            }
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
        .unwrap();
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
        let result = ExternalRuntimeAdapter::discover("definitely-not-a-real-binary", dir.path());
        assert!(result.is_err());
    }

    /// Writes an executable stand-in plugin that answers every request line.
    #[cfg(unix)]
    fn fake_plugin(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("ta-runtime-fake");
        let body = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"handshake"'*) echo '{"ok":true,"result":{"protocol_version":1,"plugin_version":"t","capabilities":[]}}' ;;
    *'"spawn"'*) echo '{"ok":true,"result":{"agent_id":"a","pid":null,"transport":{"type":"stdio"}}}' ;;
    *'"status"'*) echo '{"ok":true,"result":{"state":"exited","exit_code":0}}' ;;
    *) echo '{"ok":true,"result":{}}' ;;
  esac
done
"#;
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[cfg(unix)]
    #[test]
    fn agent_handle_keeps_plugin_session_after_adapter_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake_plugin(dir.path());
        let adapter = ExternalRuntimeAdapter::new(&script, "fake").unwrap();
        let mut handle = adapter
            .spawn(SpawnRequest {
                command: "agent".into(),
                args: vec![],
                env: HashMap::new(),
                working_dir: dir.path().to_path_buf(),
                stdin_mode: crate::adapter::StdinMode::Null,
                stdout_mode: crate::adapter::StdoutMode::Piped,
                clear_env: false,
            })
            .unwrap();
        drop(adapter);
        assert_eq!(
            handle.status().unwrap(),
            RuntimeStatus::Exited { exit_code: Some(0) }
        );
    }
}
