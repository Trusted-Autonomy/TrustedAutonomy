// config.rs — Runtime configuration and selection.
//
// `RuntimeConfig` is embedded in agent YAML (e.g., `agents/claude.yaml`) and
// workflow TOML files to declare which runtime backend to use.
//
// The `RuntimeRegistry` maps runtime names (e.g., "process", "oci", "vm")
// to `RuntimeAdapter` implementations.  The built-in "process" backend is
// always available.  External runtimes (OCI, VM) are provided by SecureTA
// or other plugins and registered via `RuntimeRegistry::register()`.
//
// ## Config example (agent YAML)
//
//   runtime = "process"   # default; bare child process
//
//   [runtime_options]     # optional, passed to the adapter
//   image = "ghcr.io/secureta/agent:latest"   # for OCI
//
// ## Plugin loading
//
// If a requested runtime is not built-in, the registry looks for a binary
// named `ta-runtime-<name>` in directories added with
// `RuntimeRegistry::add_plugin_dir`, then in the directories on `$PATH`. The
// `ta` CLI adds none, so only `$PATH` is searched: a project directory is
// never searched for an executable to launch.
//
// The binary speaks the JSON-over-stdio runtime plugin protocol (see
// `plugin.rs`).  An `ExternalRuntimeAdapter` wraps it as a `RuntimeAdapter`.
// Calls to a plugin have progress-based deadlines set by `plugin_timeouts` in
// the same `runtime:` block (see `plugin::PluginTimeouts`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::adapter::{RuntimeAdapter, RuntimeError};
use crate::bare_process::BareProcessRuntime;
use crate::plugin::{ExternalRuntimeAdapter, PluginTimeouts};

// ── Config ────────────────────────────────────────────────────────────────────

/// Runtime selection embedded in agent/workflow configuration.
///
/// Deserialised from agent YAML or daemon.toml `[agents.<id>.runtime]` blocks.
#[derive(Clone, Serialize, Deserialize)]
pub struct RuntimeConfig {
    /// Which runtime backend to use.
    ///
    /// Accepted values: "process" (default), "oci", "vm", or any name
    /// for which a `ta-runtime-<name>` plugin binary exists.
    #[serde(default = "default_runtime_name")]
    pub name: String,

    /// Optional backend-specific options forwarded to the runtime plugin in
    /// the `options` field of its `spawn` request (see `plugin.rs`). The
    /// built-in `process` runtime ignores them.
    ///
    /// For OCI: `image`, `registry`, `pull_policy`, `mounts`…
    /// For VM:  `machine_type`, `vcpus`, `memory_mb`…
    ///
    /// Values may carry secrets (a registry password, a token), so `Debug`
    /// and [`RuntimeConfig::redacted`] show the option names only, never the
    /// values. Anything that logs or audits a config must use one of those.
    #[serde(default)]
    pub options: HashMap<String, serde_json::Value>,

    /// Deadlines for calls to an external runtime plugin (ignored by the
    /// built-in `process` runtime). Every key is optional.
    ///
    /// ```yaml
    /// runtime:
    ///   name: oci
    ///   plugin_timeouts:
    ///     spawn_idle_secs: 900
    /// ```
    #[serde(default)]
    pub plugin_timeouts: PluginTimeouts,
}

fn default_runtime_name() -> String {
    "process".to_string()
}

/// What replaces an option value in `Debug` output and audit records.
pub const REDACTED_OPTION_VALUE: &str = "[redacted]";

impl RuntimeConfig {
    /// Convenience constructor for the default bare-process runtime.
    pub fn bare_process() -> Self {
        RuntimeConfig {
            name: "process".to_string(),
            options: HashMap::new(),
            plugin_timeouts: PluginTimeouts::default(),
        }
    }

    /// This config as JSON that is safe to log or put in an audit record:
    /// every option value is replaced by [`REDACTED_OPTION_VALUE`], the option
    /// names stay.
    pub fn redacted(&self) -> serde_json::Value {
        let mut keys: Vec<&String> = self.options.keys().collect();
        keys.sort();
        let options: serde_json::Map<String, serde_json::Value> = keys
            .into_iter()
            .map(|k| {
                (
                    k.clone(),
                    serde_json::Value::String(REDACTED_OPTION_VALUE.to_string()),
                )
            })
            .collect();
        serde_json::json!({
            "name": self.name,
            "options": options,
            "plugin_timeouts": self.plugin_timeouts,
        })
    }
}

impl std::fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut keys: Vec<&String> = self.options.keys().collect();
        keys.sort();
        let options: std::collections::BTreeMap<&String, &str> = keys
            .into_iter()
            .map(|k| (k, REDACTED_OPTION_VALUE))
            .collect();
        f.debug_struct("RuntimeConfig")
            .field("name", &self.name)
            .field("options", &options)
            .field("plugin_timeouts", &self.plugin_timeouts)
            .finish()
    }
}

// ── Registry ─────────────────────────────────────────────────────────────────

/// Registry of available `RuntimeAdapter` implementations.
///
/// Always contains the built-in `BareProcessRuntime` under the name
/// `"process"`.  Call `register()` to add more (e.g., from SecureTA
/// plugins at daemon startup).
///
/// `resolve()` first checks registered adapters, then falls back to
/// plugin discovery on `$PATH` and well-known plugin directories.
pub struct RuntimeRegistry {
    adapters: HashMap<String, Arc<dyn RuntimeAdapter>>,
    /// Plugin search paths.  Appended in priority order.
    plugin_dirs: Vec<PathBuf>,
    /// Deadlines for the plugins started by `resolve()`.
    plugin_timeouts: PluginTimeouts,
    /// `runtime.options`, sent to every plugin this registry starts.
    options: HashMap<String, serde_json::Value>,
}

impl RuntimeRegistry {
    /// Create a registry pre-populated with the built-in `BareProcessRuntime`.
    pub fn new() -> Self {
        let mut reg = RuntimeRegistry {
            adapters: HashMap::new(),
            plugin_dirs: Vec::new(),
            plugin_timeouts: PluginTimeouts::default(),
            options: HashMap::new(),
        };
        reg.register(Arc::new(BareProcessRuntime::new()));
        reg
    }

    /// Register a custom `RuntimeAdapter` under its `name()`.
    pub fn register(&mut self, adapter: Arc<dyn RuntimeAdapter>) {
        self.adapters.insert(adapter.name().to_string(), adapter);
    }

    /// Add a directory to search for runtime plugin binaries.
    pub fn add_plugin_dir(&mut self, dir: impl Into<PathBuf>) {
        self.plugin_dirs.push(dir.into());
    }

    /// Deadlines applied to every plugin this registry starts (from the
    /// agent's `runtime.plugin_timeouts`).
    pub fn with_plugin_timeouts(mut self, timeouts: PluginTimeouts) -> Self {
        self.plugin_timeouts = timeouts;
        self
    }

    /// The agent's `runtime.options`, sent to every plugin this registry
    /// starts in the `options` field of its `spawn` request.
    pub fn with_options(mut self, options: HashMap<String, serde_json::Value>) -> Self {
        self.options = options;
        self
    }

    /// Resolve a runtime by name.
    ///
    /// Lookup order:
    /// 1. Built-in or previously registered adapters.
    /// 2. Plugin binary `ta-runtime-<name>` in plugin directories.
    /// 3. Plugin binary `ta-runtime-<name>` on `$PATH`.
    ///
    /// Returns `Err(RuntimeError::NotAvailable)` if no matching runtime
    /// can be found.
    pub fn resolve(&self, name: &str) -> Result<Arc<dyn RuntimeAdapter>, RuntimeError> {
        // 1. Built-in / registered.
        if let Some(adapter) = self.adapters.get(name) {
            return Ok(adapter.clone());
        }

        // 2 & 3. Try to discover a plugin binary.
        let binary_name = format!("ta-runtime-{}", name);
        debug!(runtime = name, binary = %binary_name, "Searching for runtime plugin binary");

        // Plugin directories first (in order), then $PATH. A plugin that is
        // found but fails to start is reported with its own error (a handshake
        // timeout names the config key to raise), not as "not found"; later
        // candidates are still tried.
        let mut first_failure: Option<RuntimeError> = None;
        let mut note_failure = |location: &str, path: &std::path::Path, e: RuntimeError| {
            warn!(
                runtime = name,
                path = %path.display(),
                "Runtime plugin found {location} but did not start: {e}"
            );
            first_failure.get_or_insert(RuntimeError::PluginError(format!(
                "runtime plugin '{name}' ({}) found {location} did not start: {e}",
                path.display()
            )));
        };

        for dir in &self.plugin_dirs {
            let candidate = dir.join(&binary_name);
            if candidate.exists() {
                debug!(path = %candidate.display(), "Found runtime plugin in plugin dir");
                match ExternalRuntimeAdapter::new_with_timeouts(
                    &candidate,
                    name,
                    &self.plugin_timeouts,
                ) {
                    Ok(adapter) => return Ok(Arc::new(adapter.with_options(self.options.clone()))),
                    Err(e) => note_failure("in a plugin directory", &candidate, e),
                }
            }
        }

        // $PATH search.
        if let Ok(path) = which::which(&binary_name) {
            debug!(path = %path.display(), "Found runtime plugin on $PATH");
            match ExternalRuntimeAdapter::new_with_timeouts(&path, name, &self.plugin_timeouts) {
                Ok(adapter) => return Ok(Arc::new(adapter.with_options(self.options.clone()))),
                Err(e) => note_failure("on $PATH", &path, e),
            }
        }

        if let Some(failure) = first_failure {
            return Err(failure);
        }

        Err(RuntimeError::NotAvailable(format!(
            "No runtime adapter found for '{}'. \
             Built-in adapters: {}. \
             To add a plugin, put an executable named ta-runtime-{} on your $PATH.",
            name,
            self.adapters.keys().cloned().collect::<Vec<_>>().join(", "),
            name,
        )))
    }

    /// List the names of all registered (built-in) adapters.
    pub fn registered_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self.adapters.keys().cloned().collect();
        names.sort();
        names
    }
}

impl Default for RuntimeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self::bare_process()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_registry_has_process() {
        let reg = RuntimeRegistry::new();
        let adapter = reg
            .resolve("process")
            .expect("process runtime must always exist");
        assert_eq!(adapter.name(), "process");
    }

    #[test]
    fn resolve_unknown_returns_error() {
        let reg = RuntimeRegistry::new();
        match reg.resolve("oci") {
            Ok(_) => panic!("expected error for unknown runtime"),
            Err(RuntimeError::NotAvailable(msg)) => {
                assert!(
                    msg.contains("oci"),
                    "Error should mention the requested runtime"
                );
                assert!(
                    msg.contains("process"),
                    "Error should list available runtimes"
                );
            }
            Err(other) => panic!("unexpected error: {}", other),
        }
    }

    #[test]
    fn unknown_runtime_hint_names_only_searched_locations() {
        // The registry only searches directories added with `add_plugin_dir`
        // and `$PATH`; the hint must not send users to a directory that is
        // never searched.
        let reg = RuntimeRegistry::new();
        let Err(RuntimeError::NotAvailable(msg)) = reg.resolve("oci") else {
            panic!("expected NotAvailable for an unknown runtime");
        };
        assert!(msg.contains("$PATH"), "{msg}");
        assert!(!msg.contains(".ta/plugins/runtimes"), "{msg}");
    }

    #[test]
    fn register_and_resolve_custom() {
        struct MockRuntime;
        impl RuntimeAdapter for MockRuntime {
            fn name(&self) -> &str {
                "mock"
            }
            fn spawn(
                &self,
                _: crate::adapter::SpawnRequest,
            ) -> crate::adapter::Result<Box<dyn crate::adapter::AgentHandle>> {
                Err(RuntimeError::NotAvailable("mock".into()))
            }
            fn inject_credentials(
                &self,
                _: &mut dyn crate::adapter::AgentHandle,
                _: &[crate::credential::ScopedCredential],
            ) -> crate::adapter::Result<()> {
                Ok(())
            }
        }

        let mut reg = RuntimeRegistry::new();
        reg.register(Arc::new(MockRuntime));
        let adapter = reg.resolve("mock").expect("mock should be registered");
        assert_eq!(adapter.name(), "mock");
    }

    #[test]
    fn registered_names_sorted() {
        let mut reg = RuntimeRegistry::new();

        struct FakeRuntime {
            n: &'static str,
        }
        impl RuntimeAdapter for FakeRuntime {
            fn name(&self) -> &str {
                self.n
            }
            fn spawn(
                &self,
                _: crate::adapter::SpawnRequest,
            ) -> crate::adapter::Result<Box<dyn crate::adapter::AgentHandle>> {
                Err(RuntimeError::NotAvailable("fake".into()))
            }
            fn inject_credentials(
                &self,
                _: &mut dyn crate::adapter::AgentHandle,
                _: &[crate::credential::ScopedCredential],
            ) -> crate::adapter::Result<()> {
                Ok(())
            }
        }

        reg.register(Arc::new(FakeRuntime { n: "zzz" }));
        reg.register(Arc::new(FakeRuntime { n: "aaa" }));
        let names = reg.registered_names();
        assert_eq!(names, vec!["aaa", "process", "zzz"]);
    }

    #[test]
    fn runtime_config_default_is_process() {
        let cfg: RuntimeConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.name, "process");
        assert_eq!(cfg.plugin_timeouts, PluginTimeouts::default());
    }

    #[test]
    fn runtime_config_bare_process_helper() {
        let cfg = RuntimeConfig::bare_process();
        assert_eq!(cfg.name, "process");
        assert!(cfg.options.is_empty());
        assert_eq!(cfg.plugin_timeouts, PluginTimeouts::default());
    }

    #[test]
    fn runtime_config_reads_plugin_timeouts_from_yaml_and_keeps_other_defaults() {
        let cfg: RuntimeConfig = serde_yaml::from_str(
            "name: oci\nplugin_timeouts:\n  spawn_idle_secs: 900\n  max_call_secs: 7200\n",
        )
        .unwrap();
        assert_eq!(cfg.name, "oci");
        assert_eq!(cfg.plugin_timeouts.spawn_idle_secs, 900);
        assert_eq!(cfg.plugin_timeouts.max_call_secs, 7200);
        assert_eq!(
            cfg.plugin_timeouts.call_idle_secs,
            PluginTimeouts::default().call_idle_secs
        );
        assert_eq!(
            cfg.plugin_timeouts.handshake_idle_secs,
            PluginTimeouts::default().handshake_idle_secs
        );
    }

    #[test]
    fn debug_and_redacted_show_option_names_but_never_values() {
        let secret = format!("{}{}", "s3cret-", "9".repeat(10));
        let cfg = RuntimeConfig {
            name: "oci".into(),
            options: HashMap::from([
                ("registry_password".to_string(), serde_json::json!(secret)),
                (
                    "auth".to_string(),
                    serde_json::json!({"token": secret.clone()}),
                ),
            ]),
            plugin_timeouts: PluginTimeouts::default(),
        };
        let debug = format!("{cfg:?}");
        assert!(!debug.contains(&secret), "{debug}");
        assert!(
            debug.contains("registry_password") && debug.contains("auth"),
            "{debug}"
        );
        // A struct that embeds the config inherits the redaction.
        let nested = format!("{:?}", Some(&cfg));
        assert!(!nested.contains(&secret), "{nested}");

        let audit = cfg.redacted().to_string();
        assert!(!audit.contains(&secret), "{audit}");
        assert!(audit.contains("registry_password"), "{audit}");
        assert_eq!(cfg.redacted()["options"]["auth"], REDACTED_OPTION_VALUE);
        // Redaction is for logs: the real config still round-trips.
        let round: RuntimeConfig =
            serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(
            round.options["registry_password"],
            serde_json::json!(secret)
        );
    }

    #[cfg(unix)]
    mod plugin_failures {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        fn script(dir: &std::path::Path, name: &str, body: &str) {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        #[test]
        fn registry_forwards_runtime_options_to_the_plugin_spawn_request() {
            let dir = tempfile::tempdir().unwrap();
            let seen = dir.path().join("spawn-request");
            script(
                dir.path(),
                "ta-runtime-opt",
                &format!(
                    r#"while IFS= read -r line; do
  case "$line" in
    *'"method":"handshake"'*) echo '{{"ok":true,"result":{{"protocol_version":1,"plugin_version":"t","capabilities":[]}}}}' ;;
    *'"method":"spawn"'*) printf '%s\n' "$line" > "{}"; echo '{{"ok":true,"result":{{"agent_id":"a","pid":null,"transport":{{"type":"stdio"}}}}}}' ;;
    *'"method":"shutdown"'*) echo '{{"ok":true,"result":{{}}}}'; exit 0 ;;
    *) echo '{{"ok":true,"result":{{}}}}' ;;
  esac
done"#,
                    seen.display()
                ),
            );
            let mut reg = RuntimeRegistry::new().with_options(HashMap::from([(
                "image".to_string(),
                serde_json::json!("registry.example/agent:2"),
            )]));
            reg.add_plugin_dir(dir.path());
            let runtime = reg.resolve("opt").expect("plugin resolves");
            runtime
                .spawn(crate::adapter::SpawnRequest {
                    command: "agent".into(),
                    args: vec![],
                    env: HashMap::new(),
                    working_dir: dir.path().to_path_buf(),
                    stdin_mode: crate::adapter::StdinMode::Null,
                    stdout_mode: crate::adapter::StdoutMode::Piped,
                    clear_env: false,
                })
                .expect("spawn succeeds");
            let line = std::fs::read_to_string(&seen).unwrap();
            let request: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(
                request["params"]["options"],
                serde_json::json!({"image": "registry.example/agent:2"})
            );
        }

        #[test]
        fn resolve_reports_why_a_found_plugin_failed_instead_of_not_available() {
            let dir = tempfile::tempdir().unwrap();
            // Found, but never answers the handshake.
            script(dir.path(), "ta-runtime-mute", "sleep 30");
            let mut reg = RuntimeRegistry::new().with_plugin_timeouts(PluginTimeouts {
                handshake_idle_secs: 1,
                ..PluginTimeouts::default()
            });
            reg.add_plugin_dir(dir.path());

            let Err(err) = reg.resolve("mute") else {
                panic!("a plugin that never answers must not resolve");
            };
            let RuntimeError::PluginError(msg) = err else {
                panic!("expected the plugin's own failure, got: {err}");
            };
            assert!(msg.contains("'mute'"), "{msg}");
            assert!(msg.contains("ta-runtime-mute"), "names the binary: {msg}");
            assert!(
                msg.contains("runtime.plugin_timeouts.handshake_idle_secs"),
                "names the key to change: {msg}"
            );
        }

        #[test]
        fn resolve_rejects_invalid_plugin_timeouts_with_the_key_name() {
            let dir = tempfile::tempdir().unwrap();
            script(dir.path(), "ta-runtime-any", "sleep 30");
            let mut reg = RuntimeRegistry::new().with_plugin_timeouts(PluginTimeouts {
                call_idle_secs: 0,
                ..PluginTimeouts::default()
            });
            reg.add_plugin_dir(dir.path());
            let Err(RuntimeError::PluginError(msg)) = reg.resolve("any") else {
                panic!("zero timeouts must be rejected");
            };
            assert!(
                msg.contains("runtime.plugin_timeouts.call_idle_secs"),
                "{msg}"
            );
        }
    }
}
