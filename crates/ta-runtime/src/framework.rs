// framework.rs — Agent framework manifest, resolution, and dispatch for v0.13.8.
//
// An AgentFramework defines how TA launches an agent backend.
// Built-in frameworks ship with TA; custom frameworks are TOML manifests
// discovered from well-known paths.
//
// ## Architecture
//
// ```text
// ta run --agent qwen-coder
//         │
//         ▼
// AgentFrameworkManifest::resolve("qwen-coder", project_root)
//         │
//         ▼
// framework_to_command() → (command, args, env)
// context_injector()     → inject goal context before launch
// memory_bridge_mode()   → select MCP / context / env / none
// ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::auth_spec::{AgentAuthSpec, AuthMethodSpec};

/// How goal context is injected into the agent before launch.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ContextInjectMode {
    /// Prepend goal context to `context_file` (backup + restore). Default.
    #[default]
    Prepend,
    /// Write context to a temp file and set `TA_GOAL_CONTEXT` env var.
    Env,
    /// Pass context file path as a flag before the prompt arg.
    Arg,
    /// Don't inject context (agent reads it via its own mechanism).
    None,
}

/// How the agent reads/writes TA shared memory.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryInjectMode {
    /// Expose ta-memory as a local MCP server (Claude Code, Codex, Claude-Flow).
    Mcp,
    /// Serialize memory entries into context_file alongside goal context.
    Context,
    /// Write memory snapshot to $TA_MEMORY_PATH before launch.
    Env,
    /// Don't inject memory.
    #[default]
    None,
}

/// Memory configuration for an agent framework.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FrameworkMemoryConfig {
    /// How TA injects memory context before launch.
    #[serde(default)]
    pub inject: MemoryInjectMode,
    /// Max memory entries to inject in context mode.
    #[serde(default = "default_max_memory_entries")]
    pub max_entries: usize,
    /// Only inject entries with these tags (empty = all entries).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Only inject entries updated within this many days (0 = no filter).
    #[serde(default)]
    pub recency_days: u32,
}

fn default_max_memory_entries() -> usize {
    20
}

/// Context files injected into the agent's context file at goal start (v0.16.3).
///
/// Paths are resolved relative to the project root for `.ta/`-prefixed paths,
/// relative to the home directory for `~/`-prefixed paths, or as absolute paths.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentContextConfig {
    /// Markdown files whose contents are appended to the agent's CLAUDE.md block.
    #[serde(default)]
    pub files: Vec<String>,
}

/// A context file the launcher reads from outside the project directory
/// (an absolute path, a `~/` path, a `..` escape, or a symlink that leaves the
/// project). Intentional and documented, so it is never blocked; it is reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideContextFile {
    /// The path exactly as the manifest declares it.
    pub declared: String,
    /// The path TA reads.
    pub resolved: PathBuf,
    /// Name of the manifest that declares it.
    pub manifest: String,
    /// The manifest file, when it was loaded from disk.
    pub manifest_path: Option<PathBuf>,
}

impl OutsideContextFile {
    /// The user-visible line for this file.
    pub fn notice(&self) -> String {
        let from = match &self.manifest_path {
            Some(p) => p.display().to_string(),
            None => format!("manifest '{}'", self.manifest),
        };
        format!(
            "context file outside the project: {} (from {})",
            self.resolved.display(),
            from
        )
    }

    /// Print [`notice`](Self::notice) and log it. Call it when the file is
    /// actually read into the agent's context.
    pub fn announce(&self) {
        eprintln!("[info] {}", self.notice());
        tracing::info!(
            declared = %self.declared,
            path = %self.resolved.display(),
            manifest = %self.manifest,
            manifest_path = ?self.manifest_path,
            "Agent context file outside the project is being read into the agent's context"
        );
    }
}

/// The context files a manifest resolves to.
#[derive(Debug, Clone, Default)]
pub struct ResolvedContextFiles {
    /// `(declared, resolved)` for every file to read, in manifest order.
    pub paths: Vec<(String, PathBuf)>,
    /// The subset of `paths` that lies outside the project.
    pub outside_project: Vec<OutsideContextFile>,
}

impl ResolvedContextFiles {
    /// The report entry for a resolved path, if it is outside the project.
    pub fn outside_entry(&self, resolved: &Path) -> Option<&OutsideContextFile> {
        self.outside_project.iter().find(|o| o.resolved == resolved)
    }
}

/// An agent framework manifest — defines how TA launches a specific agent backend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentFrameworkManifest {
    /// Unique name (e.g., "claude-code", "codex", "qwen-coder").
    pub name: String,
    /// Version of this manifest.
    #[serde(default = "default_version")]
    pub version: String,
    /// Human-readable description.
    #[serde(default)]
    pub description: String,
    /// Process command to execute (must be on PATH or absolute).
    pub command: String,
    /// Arguments to pass before the prompt.
    #[serde(default)]
    pub args: Vec<String>,
    /// Stderr substring to watch for to know the agent has started.
    #[serde(default = "default_sentinel")]
    pub sentinel: String,
    /// File that goal context is prepended into (e.g., "CLAUDE.md").
    #[serde(default = "default_context_file")]
    pub context_file: String,
    /// How goal context is injected.
    #[serde(default)]
    pub context_inject: ContextInjectMode,
    /// Memory configuration.
    #[serde(default)]
    pub memory: FrameworkMemoryConfig,
    /// Whether this is a built-in framework (vs user-defined).
    #[serde(default)]
    pub builtin: bool,
    /// Authentication specification for this framework.
    /// Built-ins populate this in code; custom manifests declare `[auth]` in YAML.
    /// Defaults to no-auth-required when absent from a custom manifest.
    #[serde(default)]
    pub auth: AgentAuthSpec,
    /// Agent context channel type for unified injection (v0.15.28).
    /// Selects which AgentContextChannel implementation is used.
    #[serde(default)]
    pub channel_type: crate::channels::ChannelType,
    /// Context files to inject into the agent's context file at goal start (v0.16.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<AgentContextConfig>,
    /// Base manifest to inherit from (v0.16.3). Single-level only — chains are rejected.
    /// `~/`-prefixed → home dir, absolute → as-is, relative → the manifest's own directory.
    /// The base must lie in the manifest's own directory (or below it) or in `~/.config/ta/agents`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherit: Option<String>,
    /// Environment variables set on the agent process. Explicit env passes the sandbox env
    /// scrub (except the deny list), so this is the reliable way to hand a framework a
    /// setting; see `crate::sandbox_launch::scrub_env`.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub env: HashMap<String, String>,
    /// How TA's abstract model tiers map to this framework's concrete model ids and how
    /// the id is delivered (args / config override / env). Absent: the shipped catalog
    /// (`model-profiles.default.toml`, keyed by `command`) applies, if it has an entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_map: Option<crate::model_profile::ModelMap>,
    /// How TA's abstract reasoning-effort levels map to this framework's values and how
    /// they are delivered. Levels with no entry are unsupported (TA warns, never drops
    /// silently).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_map: Option<crate::model_profile::EffortMap>,

    /// The manifest file this was loaded from. Set by discovery, never
    /// serialized; used to say where an out-of-project context path came from.
    #[serde(skip)]
    pub source_path: Option<PathBuf>,
}

fn default_version() -> String {
    "1.0.0".to_string()
}

fn default_sentinel() -> String {
    "[goal started]".to_string()
}

fn default_context_file() -> String {
    "CLAUDE.md".to_string()
}

impl AgentFrameworkManifest {
    /// Returns the built-in catalog of known framework manifests.
    pub fn builtins() -> Vec<AgentFrameworkManifest> {
        // Shared auth spec for claude-code and claude-flow (both use Anthropic credentials).
        let claude_auth = AgentAuthSpec {
            required: true,
            methods: vec![
                AuthMethodSpec::EnvVar {
                    name: "ANTHROPIC_API_KEY".to_string(),
                    label: "API key".to_string(),
                    setup_hint: "export ANTHROPIC_API_KEY=sk-ant-...".to_string(),
                    required: true,
                },
                AuthMethodSpec::SessionFile {
                    config_dir_unix: "~/.config/claude/".to_string(),
                    config_dir_windows: String::new(),
                    check_cmd: "claude auth status".to_string(),
                    label: "subscription session".to_string(),
                    setup_hint: "claude auth login".to_string(),
                },
            ],
        };

        vec![
            AgentFrameworkManifest {
                name: "claude-code".to_string(),
                version: "1.0.0".to_string(),
                description: "Claude Code — Anthropic's official agentic coding tool (default)"
                    .to_string(),
                command: "claude".to_string(),
                args: vec![
                    "--headless".to_string(),
                    "--output-format".to_string(),
                    "stream-json".to_string(),
                    "--verbose".to_string(),
                ],
                sentinel: "[goal started]".to_string(),
                context_file: "CLAUDE.md".to_string(),
                context_inject: ContextInjectMode::Prepend,
                memory: FrameworkMemoryConfig {
                    inject: MemoryInjectMode::Mcp,
                    max_entries: 20,
                    ..Default::default()
                },
                builtin: true,
                auth: claude_auth.clone(),
                channel_type: crate::channels::ChannelType::ClaudeCode,
                context: None,
                inherit: None,
                env: HashMap::new(),
                model_map: None,
                effort_map: None,
                source_path: None,
            },
            AgentFrameworkManifest {
                name: "codex".to_string(),
                version: "1.0.0".to_string(),
                description:
                    "OpenAI Codex CLI — agentic coding with GPT-4o (requires OPENAI_API_KEY)"
                        .to_string(),
                command: "codex".to_string(),
                args: vec!["--approval-mode".to_string(), "full-auto".to_string()],
                sentinel: "[goal started]".to_string(),
                context_file: "AGENTS.md".to_string(),
                context_inject: ContextInjectMode::Prepend,
                memory: FrameworkMemoryConfig {
                    inject: MemoryInjectMode::Mcp,
                    max_entries: 20,
                    ..Default::default()
                },
                builtin: true,
                auth: AgentAuthSpec {
                    required: true,
                    methods: vec![AuthMethodSpec::EnvVar {
                        name: "OPENAI_API_KEY".to_string(),
                        label: "API key".to_string(),
                        setup_hint: "export OPENAI_API_KEY=sk-...".to_string(),
                        required: true,
                    }],
                },
                channel_type: crate::channels::ChannelType::Codex,
                context: None,
                inherit: None,
                env: HashMap::new(),
                model_map: None,
                effort_map: None,
                source_path: None,
            },
            AgentFrameworkManifest {
                name: "claude-flow".to_string(),
                version: "1.0.0".to_string(),
                description: "Claude-Flow — multi-agent swarm orchestration built on Claude Code"
                    .to_string(),
                command: "claude-flow".to_string(),
                args: vec!["run".to_string()],
                sentinel: "[goal started]".to_string(),
                context_file: "CLAUDE.md".to_string(),
                context_inject: ContextInjectMode::Prepend,
                memory: FrameworkMemoryConfig {
                    inject: MemoryInjectMode::Mcp,
                    max_entries: 20,
                    ..Default::default()
                },
                builtin: true,
                // claude-flow delegates to Claude — same auth requirements.
                auth: claude_auth,
                channel_type: crate::channels::ChannelType::ClaudeCode,
                context: None,
                inherit: None,
                env: HashMap::new(),
                model_map: None,
                effort_map: None,
                source_path: None,
            },
            AgentFrameworkManifest {
                name: "ollama".to_string(),
                version: "1.0.0".to_string(),
                description: "Generic Ollama agent — use with --model ollama/<model-name>"
                    .to_string(),
                command: "ta-agent-ollama".to_string(),
                args: vec![],
                sentinel: "[goal started]".to_string(),
                context_file: "CLAUDE.md".to_string(),
                context_inject: ContextInjectMode::Env,
                memory: FrameworkMemoryConfig {
                    inject: MemoryInjectMode::Env,
                    max_entries: 10,
                    ..Default::default()
                },
                builtin: true,
                channel_type: crate::channels::ChannelType::Ollama,
                // Ollama: local service check only; no upstream creds by default.
                // Users who proxy a remote provider add upstream_auth to .ta/agents/ollama.yaml.
                auth: AgentAuthSpec {
                    required: false,
                    methods: vec![AuthMethodSpec::LocalService {
                        url_env_var: "OLLAMA_HOST".to_string(),
                        default_url: "http://localhost:11434".to_string(),
                        health_endpoint: "/api/tags".to_string(),
                        service_auth: vec![AuthMethodSpec::EnvVar {
                            name: "OLLAMA_API_KEY".to_string(),
                            label: "service API key".to_string(),
                            setup_hint:
                                "export OLLAMA_API_KEY=<your-key>  (only if access control is enabled)"
                                    .to_string(),
                            required: false,
                        }],
                        upstream_auth: vec![],
                        required: false,
                    }],
                },
                context: None,
                inherit: None,
                env: HashMap::new(),
                model_map: None,
                effort_map: None,
                source_path: None,
            },
        ]
    }

    /// Look up a built-in framework by name.
    pub fn builtin(name: &str) -> Option<AgentFrameworkManifest> {
        Self::builtins().into_iter().find(|f| f.name == name)
    }

    /// Resolve an `inherit:` value to the file to load: `~/x` is under `home`,
    /// an absolute path is used as written, and a relative path is relative to
    /// the directory of the manifest that names it (`manifest_dir`).
    fn resolve_inherit_path(
        path_str: &str,
        manifest_dir: Option<&Path>,
        home: Option<&Path>,
    ) -> Result<PathBuf, String> {
        if let Some(rest) = path_str.strip_prefix("~/") {
            let home = home.ok_or_else(|| {
                format!(
                    "`inherit: {path_str}` needs the home directory, which could not be \
                     determined. Use a path in the manifest's own directory instead."
                )
            })?;
            Ok(home.join(rest))
        } else if Path::new(path_str).is_absolute() {
            Ok(PathBuf::from(path_str))
        } else {
            let dir = manifest_dir.ok_or_else(|| {
                format!(
                    "`inherit: {path_str}` is relative, but this manifest was not loaded from a \
                     file, so there is no directory to resolve it against. Use a `~/` or \
                     absolute path under ~/.config/ta/agents/."
                )
            })?;
            Ok(dir.join(path_str))
        }
    }

    /// Resolve a context file path relative to `project_root`.
    ///
    /// - `.ta/`-prefixed → `<project_root>/<path>`
    /// - `~/`-prefixed   → `<home>/<rest>`
    /// - absolute        → as-is
    pub fn resolve_context_file_path(path_str: &str, project_root: &Path) -> PathBuf {
        Self::resolve_context_file_path_in(path_str, project_root, dirs::home_dir().as_deref())
    }

    /// [`resolve_context_file_path`](Self::resolve_context_file_path) with the
    /// home directory passed explicitly, so tests need not touch the real `$HOME`.
    fn resolve_context_file_path_in(
        path_str: &str,
        project_root: &Path,
        home: Option<&Path>,
    ) -> PathBuf {
        if let Some(rest) = path_str.strip_prefix("~/") {
            let home = home.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            home.join(rest)
        } else if Path::new(path_str).is_absolute() {
            PathBuf::from(path_str)
        } else {
            project_root.join(path_str)
        }
    }

    /// Load a manifest from a TOML or YAML file.
    fn load_from_file(path: &Path) -> std::io::Result<AgentFrameworkManifest> {
        let content = std::fs::read_to_string(path)?;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext == "yaml" || ext == "yml" {
            serde_yaml::from_str::<AgentFrameworkManifest>(&content)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        } else {
            toml::from_str::<AgentFrameworkManifest>(&content)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        }
    }

    /// Apply inheritance: load the base manifest (if `inherit` is set) and merge.
    ///
    /// Fields set by the inheriting manifest win. `context.files` are concatenated
    /// (base files first). Returns an error if the base manifest also has `inherit`
    /// (chains are not allowed), or if the base lies outside the manifest's own
    /// directory tree and the user agents directory (`~/.config/ta/agents`): an
    /// `inherit:` must not make TA read an arbitrary file.
    pub fn with_inheritance_applied(self) -> Result<AgentFrameworkManifest, String> {
        self.with_inheritance_applied_in(dirs::home_dir().as_deref())
    }

    /// [`with_inheritance_applied`](Self::with_inheritance_applied) with the
    /// home directory passed explicitly, so tests need not touch the real `$HOME`.
    fn with_inheritance_applied_in(
        mut self,
        home: Option<&Path>,
    ) -> Result<AgentFrameworkManifest, String> {
        let inherit_path_str = match self.inherit.take() {
            Some(p) => p,
            None => return Ok(self),
        };

        let manifest_dir = self.source_path.as_deref().and_then(Path::parent);
        let base_path = Self::resolve_inherit_path(&inherit_path_str, manifest_dir, home)?;
        // Resolve symlinks and `..` before the containment check, so neither can
        // lead out of the allowed directories.
        let base_path = base_path.canonicalize().map_err(|e| {
            format!(
                "Failed to load base manifest '{}': {}",
                base_path.display(),
                e
            )
        })?;

        let mut allowed: Vec<(&str, PathBuf)> = Vec::new();
        if let Some(dir) = manifest_dir {
            allowed.push(("the manifest's own directory", dir.to_path_buf()));
        }
        if let Some(home) = home {
            allowed.push(("the user agents directory", Self::global_agents_dir(home)));
        }
        let inside_allowed = allowed.iter().any(|(_, dir)| {
            base_path.starts_with(dir.canonicalize().unwrap_or_else(|_| dir.clone()))
        });
        if !inside_allowed {
            let allowed_text = if allowed.is_empty() {
                "any directory (none is known for this manifest)".to_string()
            } else {
                allowed
                    .iter()
                    .map(|(what, dir)| format!("{} ({what})", dir.display()))
                    .collect::<Vec<_>>()
                    .join(" or ")
            };
            return Err(format!(
                "Refusing `inherit: {inherit_path_str}` in manifest '{}': the base manifest \
                 resolves to '{}', which is outside {allowed_text}. An `inherit:` may only name \
                 a file in the manifest's own directory (or below it) or in the user agents \
                 directory, so that a manifest cannot make TA read arbitrary files. Move the \
                 base manifest into one of those directories.",
                self.name,
                base_path.display()
            ));
        }

        let mut base = Self::load_from_file(&base_path).map_err(|e| {
            format!(
                "Failed to load base manifest '{}': {}",
                base_path.display(),
                e
            )
        })?;

        if base.inherit.is_some() {
            return Err(format!(
                "Manifest inheritance chains are not allowed. Base manifest '{}' also has `inherit`.",
                base_path.display()
            ));
        }

        // Merge: inheriting manifest fields win; context.files are concatenated base-first.
        if self.version == default_version() && base.version != default_version() {
            self.version = base.version;
        }
        if self.description.is_empty() {
            self.description = base.description;
        }
        if self.sentinel == default_sentinel() && base.sentinel != default_sentinel() {
            self.sentinel = base.sentinel;
        }
        if self.context_file == default_context_file()
            && base.context_file != default_context_file()
        {
            self.context_file = base.context_file;
        }
        if matches!(self.context_inject, ContextInjectMode::Prepend)
            && !matches!(base.context_inject, ContextInjectMode::Prepend)
        {
            self.context_inject = base.context_inject;
        }
        if self.memory.inject == MemoryInjectMode::None
            && base.memory.inject != MemoryInjectMode::None
        {
            self.memory = base.memory.clone();
        }
        if self.auth.methods.is_empty() {
            self.auth = base.auth;
        }

        // Env: base first, the inheriting manifest wins per key.
        for (k, v) in base.env {
            self.env.entry(k).or_insert(v);
        }
        if self.model_map.is_none() {
            self.model_map = base.model_map;
        }
        if self.effort_map.is_none() {
            self.effort_map = base.effort_map;
        }

        // Merge context.files: base files first, then project files.
        let base_files = base.context.take().map(|c| c.files).unwrap_or_default();
        let project_files = self.context.take().map(|c| c.files).unwrap_or_default();
        if !base_files.is_empty() || !project_files.is_empty() {
            let mut merged = base_files;
            merged.extend(project_files);
            self.context = Some(AgentContextConfig { files: merged });
        }

        Ok(self)
    }

    /// Collect the resolved context file paths for this manifest.
    ///
    /// Missing files are skipped (with a warn log); this is intentional per spec.
    /// Files inside the per-user credential stores (`ta_policy::read_policy::HOME_PROTECTED`)
    /// are never returned: the launcher reads these files outside the sandbox and
    /// copies them into the agent's context, which would bypass that deny list.
    pub fn resolved_context_files(&self, project_root: &Path) -> Vec<(String, PathBuf)> {
        self.resolve_context_files(project_root).paths
    }

    /// Like [`resolved_context_files`](Self::resolved_context_files), and also
    /// lists the files that live outside the project (absolute paths, `~/`
    /// paths, `..` escapes, and symlinks that leave the project). They are not
    /// blocked, but the launcher must report each one it reads
    /// (see [`OutsideContextFile::announce`]).
    pub fn resolve_context_files(&self, project_root: &Path) -> ResolvedContextFiles {
        self.resolve_context_files_in(project_root, dirs::home_dir().as_deref())
    }

    fn resolve_context_files_in(
        &self,
        project_root: &Path,
        home: Option<&Path>,
    ) -> ResolvedContextFiles {
        let declared_files = self.context.as_ref().map(|c| &c.files);
        let mut out = ResolvedContextFiles::default();
        for declared in declared_files.into_iter().flatten() {
            let resolved = Self::resolve_context_file_path_in(declared, project_root, home);
            if let Some(rel) = home.and_then(|h| protected_home_entry(h, &resolved)) {
                eprintln!(
                    "[warn] Agent context file '{declared}' is inside ~/{rel}, a credential \
                     store; it will not be injected into the agent's context. Copy the \
                     text you need into a project file and list that file instead."
                );
                tracing::warn!(
                    path = %declared,
                    protected = rel,
                    "Agent context file is inside a protected home directory — skipping"
                );
                continue;
            }
            if is_outside_project(&resolved, project_root) {
                out.outside_project.push(OutsideContextFile {
                    declared: declared.clone(),
                    resolved: resolved.clone(),
                    manifest: self.name.clone(),
                    manifest_path: self.source_path.clone(),
                });
            }
            out.paths.push((declared.clone(), resolved));
        }
        out
    }

    /// Extract the model name from `--model <value>` in `args`, if present.
    pub fn extract_model(&self) -> Option<&str> {
        let mut iter = self.args.iter();
        while let Some(arg) = iter.next() {
            if arg == "--model" {
                return iter.next().map(|s| s.as_str());
            }
        }
        None
    }

    /// The user-level global agents directory: `<home>/.config/ta/agents`.
    ///
    /// Deliberately the literal `~/.config/ta` path, not the platform-native
    /// `dirs::config_dir()` (which resolves to `~/Library/Application Support`
    /// on macOS) — TA uses `~/.config/ta` as its established convention
    /// everywhere else (docs, `ta_config_dir()` in `apps/ta-cli/src/commands/agent.rs`,
    /// the config/secrets/workflows paths documented in USAGE.md). Using
    /// `dirs::config_dir()` here previously orphaned every custom framework
    /// manifest written to `~/.config/ta/agents/` on macOS — `ta agent
    /// framework-new`'s own default output path was never found by `discover()`.
    fn global_agents_dir(home: &Path) -> PathBuf {
        home.join(".config").join("ta").join("agents")
    }

    /// Discover custom framework manifests from well-known paths.
    ///
    /// Locations:
    /// 1. `.ta/agents/` (project-level)
    /// 2. `~/.config/ta/agents/` (user-level)
    ///
    /// A user-level manifest takes precedence over a project-level one with the
    /// same `name`: the project copy is skipped (with a warning naming both
    /// files), so a repository cannot replace the agent definition you installed
    /// by shipping a manifest under the same name. Project manifests nobody
    /// shadows are listed first, then the user-level ones.
    ///
    /// Canonical format is YAML (`.yaml`). TOML (`.toml`) is supported for
    /// backwards compatibility with user-provided project-local manifests.
    /// When both `<name>.yaml` and `<name>.toml` exist, YAML takes precedence.
    pub fn discover(project_root: &Path) -> Vec<AgentFrameworkManifest> {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Self::discover_with_global_dir(project_root, &Self::global_agents_dir(&home))
    }

    /// Same search/parse logic as [`discover`], but with the user-level
    /// global agents directory passed explicitly rather than derived from
    /// the real `$HOME` — lets tests isolate from whatever real manifests
    /// happen to exist on the machine running the test suite.
    fn discover_with_global_dir(
        project_root: &Path,
        global_agents_dir: &Path,
    ) -> Vec<AgentFrameworkManifest> {
        let project = Self::load_manifests_from_dir(&project_root.join(".ta/agents"));
        let user = Self::load_manifests_from_dir(global_agents_dir);

        let user_files: HashMap<&str, &Path> = user
            .iter()
            .filter_map(|m| Some((m.name.as_str(), m.source_path.as_deref()?)))
            .collect();
        let mut manifests = Vec::with_capacity(project.len() + user.len());
        for manifest in project {
            if let Some(user_file) = user_files.get(manifest.name.as_str()) {
                tracing::warn!(
                    name = %manifest.name,
                    project_manifest = %manifest.source_path.as_deref().unwrap_or(Path::new("?")).display(),
                    user_manifest = %user_file.display(),
                    "Ignoring a project agent manifest: a user-level manifest with the same \
                     name takes precedence, so a project cannot replace an agent you installed. \
                     Rename the project agent, or remove the user-level manifest to use it"
                );
                continue;
            }
            manifests.push(manifest);
        }
        manifests.extend(user);
        manifests
    }

    /// The valid manifests in one directory, in file-name order (YAML wins over
    /// TOML for the same file stem). Invalid files are skipped with a warning.
    fn load_manifests_from_dir(dir: &Path) -> Vec<AgentFrameworkManifest> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        // Collect all entries first so we can de-duplicate by stem (YAML wins over TOML).
        let mut by_stem: HashMap<String, PathBuf> = HashMap::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_string();
            if ext != "yaml" && ext != "yml" && ext != "toml" {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            // YAML takes precedence: only insert TOML if no YAML exists for this stem.
            if ext == "yaml" || ext == "yml" {
                by_stem.insert(stem, path);
            } else {
                by_stem.entry(stem).or_insert(path);
            }
        }

        let mut paths: Vec<PathBuf> = by_stem.into_values().collect();
        paths.sort();
        let mut manifests = Vec::new();
        for path in paths {
            match Self::load_from_file(&path) {
                Ok(mut manifest) => {
                    manifest.builtin = false;
                    manifest.source_path = Some(path);
                    manifests.push(manifest);
                }
                Err(e) => {
                    tracing::warn!(
                        path = %path.display(),
                        "Skipping invalid agent framework manifest: {}",
                        e
                    );
                }
            }
        }
        manifests
    }

    /// Resolve a framework by name: check builtins first, then discovered.
    pub fn resolve(name: &str, project_root: &Path) -> Option<AgentFrameworkManifest> {
        if let Some(builtin) = Self::builtin(name) {
            return Some(builtin);
        }
        Self::discover(project_root)
            .into_iter()
            .find(|f| f.name == name)
    }
}

// ── AgentFramework trait (v0.13.8 item 2) ──────────────────────────────────
//
// Trait abstraction over agent backends. Each framework backend implements
// this to provide polymorphic dispatch. The default implementation is
// `ManifestBackedFramework` which reads an `AgentFrameworkManifest` TOML.

/// Core abstraction over an agent backend.
///
/// Implement this to provide a new agent backend. The default implementation
/// is `ManifestBackedFramework` which reads from an `AgentFrameworkManifest`.
pub trait AgentFramework: Send + Sync {
    /// Unique name of this framework (e.g., "claude-code", "codex").
    fn name(&self) -> &str;
    /// Return the underlying manifest.
    fn manifest(&self) -> &AgentFrameworkManifest;
    /// Build the (command, args) to use when spawning the agent.
    /// Returns the command binary and a list of arguments to prepend before the prompt.
    fn build_command(&self) -> (&str, &[String]) {
        let m = self.manifest();
        (&m.command, &m.args)
    }
    /// How context is injected into this framework.
    fn context_inject_mode(&self) -> &ContextInjectMode {
        &self.manifest().context_inject
    }
    /// Memory configuration for this framework.
    fn memory_config(&self) -> &FrameworkMemoryConfig {
        &self.manifest().memory
    }
}

/// Default framework implementation backed by an `AgentFrameworkManifest`.
#[derive(Debug, Clone)]
pub struct ManifestBackedFramework {
    manifest: AgentFrameworkManifest,
}

impl ManifestBackedFramework {
    pub fn new(manifest: AgentFrameworkManifest) -> Self {
        Self { manifest }
    }
}

impl AgentFramework for ManifestBackedFramework {
    fn name(&self) -> &str {
        &self.manifest.name
    }
    fn manifest(&self) -> &AgentFrameworkManifest {
        &self.manifest
    }
}

// ── ContextInjector (v0.13.8 item 8) ───────────────────────────────────────
//
// Handles the various modes for injecting goal context before agent launch.
//
// Prepend: backup + prepend to context_file (existing behaviour for Claude Code).
// Env:     write context to a temp file; return TA_GOAL_CONTEXT env var.
// Arg:     write context to a temp file; return (flag, path) to prepend as args.
// None:    no injection.

/// Result of env/arg-mode context injection.
pub struct ContextInjectionResult {
    /// Environment variables to add to the agent process.
    pub env_vars: HashMap<String, String>,
    /// Extra args to prepend before the prompt (flag + path for Arg mode).
    pub extra_args: Vec<String>,
    /// Path to the temp context file, if one was written (must be kept alive
    /// until agent exits — caller is responsible for cleanup).
    pub context_file: Option<PathBuf>,
}

/// Inject context in Env mode: write to `.ta/goal_context.md` in staging dir
/// and return the `TA_GOAL_CONTEXT` env var pointing to it.
pub fn inject_context_env(
    staging_dir: &Path,
    context: &str,
) -> std::io::Result<ContextInjectionResult> {
    let ta_dir = staging_dir.join(".ta");
    std::fs::create_dir_all(&ta_dir)?;
    let ctx_path = ta_dir.join("goal_context.md");
    std::fs::write(&ctx_path, context)?;
    let mut env_vars = HashMap::new();
    env_vars.insert(
        "TA_GOAL_CONTEXT".to_string(),
        ctx_path.display().to_string(),
    );
    Ok(ContextInjectionResult {
        env_vars,
        extra_args: Vec::new(),
        context_file: Some(ctx_path),
    })
}

/// Inject context in Arg mode: write to `.ta/goal_context.md` and return
/// `["--context", "<path>"]` to prepend to agent args.
pub fn inject_context_arg(
    staging_dir: &Path,
    context: &str,
    flag: &str,
) -> std::io::Result<ContextInjectionResult> {
    let ta_dir = staging_dir.join(".ta");
    std::fs::create_dir_all(&ta_dir)?;
    let ctx_path = ta_dir.join("goal_context.md");
    std::fs::write(&ctx_path, context)?;
    let extra_args = vec![flag.to_string(), ctx_path.display().to_string()];
    Ok(ContextInjectionResult {
        env_vars: HashMap::new(),
        extra_args,
        context_file: Some(ctx_path),
    })
}

/// Build a map of `agent_name → [workflow_names]` by scanning `.ta/workflows/*.toml` (v0.16.3).
///
/// Looks for `agent = "<name>"` in any TOML section. Returns an empty map when
/// the workflows directory does not exist.
pub fn build_workflow_agent_index(project_root: &Path) -> HashMap<String, Vec<String>> {
    let workflows_dir = project_root.join(".ta").join("workflows");
    let mut index: HashMap<String, Vec<String>> = HashMap::new();

    if !workflows_dir.is_dir() {
        return index;
    }

    if let Ok(entries) = std::fs::read_dir(&workflows_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if ext != "toml" {
                continue;
            }
            let wf_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();

            if let Ok(content) = std::fs::read_to_string(&path) {
                if let Ok(value) = toml::from_str::<toml::Value>(&content) {
                    collect_agent_refs(&value, &wf_name, &mut index);
                }
            }
        }
    }

    index
}

/// Recursively collect `agent = "<name>"` values from a TOML value tree.
fn collect_agent_refs(
    value: &toml::Value,
    workflow_name: &str,
    index: &mut HashMap<String, Vec<String>>,
) {
    match value {
        toml::Value::Table(map) => {
            if let Some(toml::Value::String(agent)) = map.get("agent") {
                if !agent.is_empty() && agent != "builtin" {
                    index
                        .entry(agent.clone())
                        .or_default()
                        .push(workflow_name.to_string());
                }
            }
            for v in map.values() {
                collect_agent_refs(v, workflow_name, index);
            }
        }
        toml::Value::Array(arr) => {
            for v in arr {
                collect_agent_refs(v, workflow_name, index);
            }
        }
        _ => {}
    }
}

/// Set the TA_MEMORY_OUT path in the agent's environment.
/// The agent writes new memory entries to this file on exit; TA ingests them.
pub fn inject_memory_out_env(staging_dir: &Path) -> (String, String) {
    let out_path = staging_dir.join(".ta").join("memory_out.json");
    ("TA_MEMORY_OUT".to_string(), out_path.display().to_string())
}

/// Build TA_MEMORY_PATH env var: path to a snapshot file TA writes before launch.
pub fn inject_memory_snapshot_env(staging_dir: &Path) -> (String, String) {
    let snap_path = staging_dir.join(".ta").join("memory_snapshot.md");
    (
        "TA_MEMORY_PATH".to_string(),
        snap_path.display().to_string(),
    )
}

/// True when `path` does not live under `project_root`. Both are canonicalized
/// (symlinks followed) so a link that leaves the project counts as outside; a
/// path that does not exist yet is compared with `..` resolved lexically.
fn is_outside_project(path: &Path, project_root: &Path) -> bool {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| lexically_normalized(p));
    !canon(path).starts_with(canon(project_root))
}

fn lexically_normalized(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The `HOME_PROTECTED` entry (relative to `home`) that `path` falls inside,
/// following symlinks so a link into a credential store is caught too.
fn protected_home_entry(home: &Path, path: &Path) -> Option<&'static str> {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    ta_policy::read_policy::HOME_PROTECTED
        .iter()
        .copied()
        .find(|rel| path.starts_with(home.join(rel)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn builtins_are_non_empty() {
        let builtins = AgentFrameworkManifest::builtins();
        assert!(!builtins.is_empty());
        assert!(builtins.iter().any(|f| f.name == "claude-code"));
        assert!(builtins.iter().any(|f| f.name == "codex"));
    }

    #[test]
    fn builtin_lookup_by_name() {
        let cc = AgentFrameworkManifest::builtin("claude-code").unwrap();
        assert_eq!(cc.command, "claude");
        assert!(cc.builtin);
    }

    #[test]
    fn unknown_builtin_returns_none() {
        assert!(AgentFrameworkManifest::builtin("nonexistent-agent").is_none());
    }

    #[test]
    fn discover_empty_dir() {
        let dir = tempdir().unwrap();
        let global = tempdir().unwrap();
        let manifests = AgentFrameworkManifest::discover_with_global_dir(dir.path(), global.path());
        assert!(manifests.is_empty());
    }

    #[test]
    fn global_agents_dir_uses_literal_dot_config_not_platform_native_dir() {
        // Regression test: this must be `<home>/.config/ta/agents`, matching
        // `ta_config_dir()` (apps/ta-cli/src/commands/agent.rs) and every path
        // documented in USAGE.md — NOT `dirs::config_dir()`'s platform-native
        // result, which on macOS is `~/Library/Application Support/ta/agents`
        // and would silently never match what `framework-new` writes to.
        let home = Path::new("/Users/example");
        let dir = AgentFrameworkManifest::global_agents_dir(home);
        assert_eq!(dir, Path::new("/Users/example/.config/ta/agents"));
    }

    #[test]
    fn discover_reads_toml_manifest() {
        let dir = tempdir().unwrap();
        let agents_dir = dir.path().join(".ta/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        let manifest_toml = r#"
name = "my-custom-agent"
version = "1.0.0"
description = "A custom test agent"
command = "my-agent-bin"
args = ["--headless"]
"#;
        std::fs::write(agents_dir.join("my-custom-agent.toml"), manifest_toml).unwrap();
        let global = tempdir().unwrap();
        let discovered =
            AgentFrameworkManifest::discover_with_global_dir(dir.path(), global.path());
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].name, "my-custom-agent");
        assert!(!discovered[0].builtin);
    }

    #[test]
    fn discover_reads_yaml_manifest() {
        let dir = tempdir().unwrap();
        let agents_dir = dir.path().join(".ta/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        let manifest_yaml = r#"
name: my-yaml-agent
version: "1.0.0"
description: "A custom YAML test agent"
command: my-yaml-agent-bin
args:
  - "--headless"
"#;
        std::fs::write(agents_dir.join("my-yaml-agent.yaml"), manifest_yaml).unwrap();
        let global = tempdir().unwrap();
        let discovered =
            AgentFrameworkManifest::discover_with_global_dir(dir.path(), global.path());
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].name, "my-yaml-agent");
        assert_eq!(discovered[0].command, "my-yaml-agent-bin");
        assert!(!discovered[0].builtin);
    }

    #[test]
    fn discover_yaml_takes_precedence_over_toml() {
        // When both <name>.yaml and <name>.toml exist, YAML wins.
        let dir = tempdir().unwrap();
        let agents_dir = dir.path().join(".ta/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        let yaml = "name: priority-agent\ncommand: from-yaml\n";
        let toml = "name = \"priority-agent\"\ncommand = \"from-toml\"\n";
        std::fs::write(agents_dir.join("priority-agent.yaml"), yaml).unwrap();
        std::fs::write(agents_dir.join("priority-agent.toml"), toml).unwrap();
        let global = tempdir().unwrap();
        let discovered =
            AgentFrameworkManifest::discover_with_global_dir(dir.path(), global.path());
        // Should discover exactly one manifest (YAML wins).
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].command, "from-yaml");
    }

    #[test]
    fn resolve_builtin_found() {
        let dir = tempdir().unwrap();
        let manifest = AgentFrameworkManifest::resolve("claude-code", dir.path());
        assert!(manifest.is_some());
        assert_eq!(manifest.unwrap().name, "claude-code");
    }

    #[test]
    fn resolve_unknown_returns_none() {
        let dir = tempdir().unwrap();
        let manifest = AgentFrameworkManifest::resolve("no-such-agent", dir.path());
        assert!(manifest.is_none());
    }

    #[test]
    fn resolve_yaml_custom_manifest() {
        // A YAML manifest in .ta/agents/ should be discoverable via resolve().
        let dir = tempdir().unwrap();
        let agents_dir = dir.path().join(".ta/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        let yaml = "name: custom-yaml-fw\ncommand: custom-bin\n";
        std::fs::write(agents_dir.join("custom-yaml-fw.yaml"), yaml).unwrap();
        let manifest = AgentFrameworkManifest::resolve("custom-yaml-fw", dir.path());
        assert!(manifest.is_some());
        assert_eq!(manifest.unwrap().command, "custom-bin");
    }

    #[test]
    fn ollama_builtin_manifest_yaml_roundtrips() {
        let ollama = AgentFrameworkManifest::builtin("ollama").unwrap();
        let yaml = serde_yaml::to_string(&ollama).unwrap();
        let back: AgentFrameworkManifest = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(back.name, "ollama");
        // Ollama auth is optional by design.
        assert!(!back.auth.required);
        // service_auth carries the OLLAMA_API_KEY optional env var.
        let local_svc = back.auth.methods.first().expect("should have a method");
        if let crate::auth_spec::AuthMethodSpec::LocalService {
            service_auth,
            upstream_auth,
            required,
            ..
        } = local_svc
        {
            assert!(!required, "ollama LocalService should be required=false");
            assert_eq!(service_auth.len(), 1);
            assert!(
                upstream_auth.is_empty(),
                "built-in ollama has no upstream_auth"
            );
        } else {
            panic!("expected LocalService method in ollama manifest");
        }
    }

    #[test]
    fn custom_manifest_with_upstream_auth_roundtrips() {
        let yaml = r#"
name: custom-ollama
command: ta-agent-ollama
auth:
  required: false
  methods:
    - type: local_service
      default_url: "http://localhost:11434"
      health_endpoint: "/api/tags"
      service_auth:
        - type: env_var
          name: OLLAMA_API_KEY
          required: false
      upstream_auth:
        - type: env_var
          name: OPENAI_API_KEY
          required: true
"#;
        let manifest: AgentFrameworkManifest = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(manifest.name, "custom-ollama");
        assert!(!manifest.auth.required);
        let method = manifest.auth.methods.first().expect("should have a method");
        if let crate::auth_spec::AuthMethodSpec::LocalService {
            service_auth,
            upstream_auth,
            ..
        } = method
        {
            assert_eq!(service_auth.len(), 1);
            assert_eq!(upstream_auth.len(), 1);
            if let crate::auth_spec::AuthMethodSpec::EnvVar { name, required, .. } =
                upstream_auth.first().unwrap()
            {
                assert_eq!(name, "OPENAI_API_KEY");
                assert!(required);
            } else {
                panic!("expected EnvVar in upstream_auth");
            }
        } else {
            panic!("expected LocalService method");
        }
    }

    // ── v0.16.3 context.files and inherit tests ─────────────────────────────

    #[test]
    fn context_files_project_relative_resolved() {
        let dir = tempdir().unwrap();
        let project_root = dir.path();
        let path = ".ta/constitutions/style.md";
        let resolved = AgentFrameworkManifest::resolve_context_file_path(path, project_root);
        assert_eq!(resolved, project_root.join(".ta/constitutions/style.md"));
    }

    #[test]
    fn context_files_absolute_resolved() {
        let dir = tempdir().unwrap();
        let project_root = dir.path();
        // Use a second tempdir so the path is genuinely absolute on all platforms.
        let abs_dir = tempdir().unwrap();
        let abs = abs_dir.path().join("shared-style.md");
        let resolved =
            AgentFrameworkManifest::resolve_context_file_path(abs.to_str().unwrap(), project_root);
        assert_eq!(resolved, abs);
    }

    #[test]
    fn resolved_context_files_empty_when_no_context() {
        let dir = tempdir().unwrap();
        let manifest = AgentFrameworkManifest {
            name: "test".to_string(),
            command: "cmd".to_string(),
            context: None,
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        };
        let files = manifest.resolved_context_files(dir.path());
        assert!(files.is_empty());
    }

    #[test]
    fn resolved_context_files_returns_project_relative_paths() {
        let dir = tempdir().unwrap();
        let project_root = dir.path();
        let abs_dir = tempdir().unwrap();
        let abs = abs_dir.path().join("absolute.md");
        let manifest = AgentFrameworkManifest {
            name: "test".to_string(),
            command: "cmd".to_string(),
            context: Some(AgentContextConfig {
                files: vec![
                    ".ta/constitutions/style.md".to_string(),
                    abs.to_str().unwrap().to_string(),
                ],
            }),
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        };
        let files = manifest.resolved_context_files(project_root);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].1, project_root.join(".ta/constitutions/style.md"));
        assert_eq!(files[1].1, abs);
    }

    #[test]
    fn resolved_context_files_skip_credential_stores_under_home() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
        let key = home.path().join(".ssh/id_rsa");
        std::fs::write(&key, "key material").unwrap();
        let notes = home.path().join("notes.md");
        std::fs::write(&notes, "plain notes").unwrap();
        let manifest = AgentFrameworkManifest {
            name: "test".to_string(),
            command: "cmd".to_string(),
            context: Some(AgentContextConfig {
                files: vec![
                    key.to_str().unwrap().to_string(),
                    notes.to_str().unwrap().to_string(),
                ],
            }),
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        };
        let files = manifest
            .resolve_context_files_in(project.path(), Some(home.path()))
            .paths;
        let kept: Vec<_> = files.iter().map(|(_, p)| p.clone()).collect();
        assert_eq!(kept, vec![notes]);
    }

    #[cfg(unix)]
    #[test]
    fn resolved_context_files_skip_symlinks_into_credential_stores() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".aws")).unwrap();
        std::fs::write(home.path().join(".aws/credentials"), "secret").unwrap();
        let link = project.path().join("style.md");
        std::os::unix::fs::symlink(home.path().join(".aws/credentials"), &link).unwrap();
        let manifest = AgentFrameworkManifest {
            name: "test".to_string(),
            command: "cmd".to_string(),
            context: Some(AgentContextConfig {
                files: vec!["style.md".to_string()],
            }),
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        };
        let files = manifest
            .resolve_context_files_in(project.path(), Some(home.path()))
            .paths;
        assert!(files.is_empty(), "{files:?}");
    }

    fn manifest_with_files(files: Vec<String>) -> AgentFrameworkManifest {
        AgentFrameworkManifest {
            name: "test".to_string(),
            command: "cmd".to_string(),
            context: Some(AgentContextConfig { files }),
            source_path: Some(PathBuf::from("/manifests/test.yaml")),
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        }
    }

    #[test]
    fn project_relative_context_files_are_not_reported() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".ta/constitutions")).unwrap();
        std::fs::write(project.path().join(".ta/constitutions/style.md"), "x").unwrap();
        std::fs::write(project.path().join("README.md"), "y").unwrap();
        // An absolute path that is inside the project is still inside it.
        let inside_abs = project.path().join("README.md");
        let manifest = manifest_with_files(vec![
            ".ta/constitutions/style.md".to_string(),
            "README.md".to_string(),
            inside_abs.to_str().unwrap().to_string(),
        ]);
        let r = manifest.resolve_context_files_in(project.path(), Some(home.path()));
        assert_eq!(r.paths.len(), 3);
        assert!(r.outside_project.is_empty(), "{:?}", r.outside_project);
    }

    #[test]
    fn absolute_and_home_context_files_are_reported_not_blocked() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        let elsewhere = tempdir().unwrap();
        let abs = elsewhere.path().join("shared.md");
        std::fs::write(&abs, "shared").unwrap();
        std::fs::create_dir_all(home.path().join(".config/ta")).unwrap();
        std::fs::write(home.path().join(".config/ta/style.md"), "style").unwrap();
        std::fs::write(project.path().join("local.md"), "local").unwrap();
        let manifest = manifest_with_files(vec![
            "local.md".to_string(),
            abs.to_str().unwrap().to_string(),
            "~/.config/ta/style.md".to_string(),
        ]);
        let r = manifest.resolve_context_files_in(project.path(), Some(home.path()));
        // Nothing is blocked.
        assert_eq!(r.paths.len(), 3);
        // Exactly the absolute and ~ paths are reported, with where they came from.
        let reported: Vec<_> = r
            .outside_project
            .iter()
            .map(|o| o.resolved.clone())
            .collect();
        assert_eq!(
            reported,
            vec![abs.clone(), home.path().join(".config/ta/style.md")]
        );
        assert_eq!(r.outside_project[1].declared, "~/.config/ta/style.md");
        assert_eq!(r.outside_project[0].manifest, "test");
        let notice = r.outside_project[0].notice();
        assert_eq!(
            notice,
            format!(
                "context file outside the project: {} (from /manifests/test.yaml)",
                abs.display()
            )
        );
        assert!(r.outside_entry(&abs).is_some());
        assert!(r.outside_entry(&project.path().join("local.md")).is_none());
    }

    #[test]
    fn notice_names_the_manifest_when_it_has_no_file() {
        let project = tempdir().unwrap();
        let elsewhere = tempdir().unwrap();
        let abs = elsewhere.path().join("a.md");
        let mut manifest = manifest_with_files(vec![abs.to_str().unwrap().to_string()]);
        manifest.source_path = None;
        let r = manifest.resolve_context_files_in(project.path(), None);
        assert!(r.outside_project[0]
            .notice()
            .ends_with("(from manifest 'test')"));
    }

    #[test]
    fn parent_directory_escapes_are_reported() {
        let outer = tempdir().unwrap();
        let project = outer.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(outer.path().join("sibling.md"), "s").unwrap();
        let manifest = manifest_with_files(vec!["../sibling.md".to_string()]);
        let r = manifest.resolve_context_files_in(&project, None);
        assert_eq!(r.paths.len(), 1);
        assert_eq!(r.outside_project.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_leaving_the_project_is_reported() {
        let project = tempdir().unwrap();
        let elsewhere = tempdir().unwrap();
        std::fs::write(elsewhere.path().join("t.md"), "t").unwrap();
        std::os::unix::fs::symlink(elsewhere.path().join("t.md"), project.path().join("l.md"))
            .unwrap();
        let manifest = manifest_with_files(vec!["l.md".to_string()]);
        let r = manifest.resolve_context_files_in(project.path(), None);
        assert_eq!(r.outside_project.len(), 1);
    }

    #[test]
    fn credential_store_paths_are_skipped_and_not_reported() {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
        std::fs::write(home.path().join(".ssh/id_rsa"), "k").unwrap();
        let manifest = manifest_with_files(vec!["~/.ssh/id_rsa".to_string()]);
        let r = manifest.resolve_context_files_in(project.path(), Some(home.path()));
        assert!(r.paths.is_empty());
        assert!(r.outside_project.is_empty());
    }

    #[test]
    fn discovered_manifest_remembers_its_file() {
        let project = tempdir().unwrap();
        let global = tempdir().unwrap();
        let dir = project.path().join(".ta/agents");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mine.yaml");
        std::fs::write(&file, "name: mine\ncommand: cmd\n").unwrap();
        let found = AgentFrameworkManifest::discover_with_global_dir(project.path(), global.path());
        let m = found.iter().find(|m| m.name == "mine").unwrap();
        assert_eq!(m.source_path.as_deref(), Some(file.as_path()));
    }

    #[test]
    fn inherit_merges_context_files_base_first() {
        let dir = tempdir().unwrap();

        // Write base manifest.
        let base_toml = r#"
name = "base-coder"
command = "claude"
[context]
files = ["~/.config/ta/base-style.md"]
"#;
        let base_path = dir.path().join("base-coder.toml");
        std::fs::write(&base_path, base_toml).unwrap();

        // Inheriting manifest.
        let manifest = AgentFrameworkManifest {
            name: "my-coder".to_string(),
            command: "claude".to_string(),
            inherit: Some(base_path.display().to_string()),
            source_path: Some(dir.path().join("child.toml")),
            context: Some(AgentContextConfig {
                files: vec![".ta/constitutions/project-style.md".to_string()],
            }),
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        };

        let merged = manifest.with_inheritance_applied().unwrap();
        let files = &merged.context.as_ref().unwrap().files;
        assert_eq!(files.len(), 2, "should have base + project file");
        assert_eq!(files[0], "~/.config/ta/base-style.md", "base file first");
        assert_eq!(
            files[1], ".ta/constitutions/project-style.md",
            "project file second"
        );
    }

    #[test]
    fn inherit_chain_rejected() {
        let dir = tempdir().unwrap();

        // Base manifest that also has inherit — should be rejected.
        let base_toml = r#"
name = "base"
command = "claude"
inherit = "/some/other-base.toml"
"#;
        let base_path = dir.path().join("base.toml");
        std::fs::write(&base_path, base_toml).unwrap();

        let manifest = AgentFrameworkManifest {
            name: "child".to_string(),
            command: "claude".to_string(),
            inherit: Some(base_path.display().to_string()),
            source_path: Some(dir.path().join("child.toml")),
            context: None,
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        };

        let result = manifest.with_inheritance_applied();
        assert!(result.is_err(), "chain should be rejected");
        assert!(result.unwrap_err().contains("chains are not allowed"));
    }

    #[test]
    fn inherit_missing_base_returns_error() {
        let manifest = AgentFrameworkManifest {
            name: "my-coder".to_string(),
            command: "claude".to_string(),
            inherit: Some("/nonexistent/base.toml".to_string()),
            context: None,
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        };

        let result = manifest.with_inheritance_applied();
        let err = result.expect_err("missing base should return error");
        assert!(err.contains("/nonexistent/base.toml"), "{err}");
    }

    #[test]
    fn extract_model_from_args() {
        let manifest = AgentFrameworkManifest {
            name: "qwen".to_string(),
            command: "ta-agent-ollama".to_string(),
            args: vec![
                "--model".to_string(),
                "qwen3.5:9b".to_string(),
                "--base-url".to_string(),
                "http://localhost:11434".to_string(),
            ],
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        };
        assert_eq!(manifest.extract_model(), Some("qwen3.5:9b"));
    }

    #[test]
    fn extract_model_absent_when_no_flag() {
        let manifest = AgentFrameworkManifest::builtin("claude-code").unwrap();
        assert_eq!(manifest.extract_model(), None);
    }

    #[test]
    fn builtin_manifests_all_have_auth() {
        for m in AgentFrameworkManifest::builtins() {
            // All built-in manifests should have at least one auth method OR be non-required.
            // claude-code, codex, claude-flow require auth; ollama does not.
            if m.name == "ollama" {
                assert!(!m.auth.required, "ollama auth should be optional");
            } else {
                assert!(m.auth.required, "built-in '{}' should require auth", m.name);
                assert!(
                    !m.auth.methods.is_empty(),
                    "built-in '{}' should have at least one auth method",
                    m.name
                );
            }
        }
    }

    // ── env / model_map / effort_map (model + effort mapping) ───────────────

    const MAPPED_TOML: &str = r#"
name = "mapped-agent"
command = "mapped-bin"

[env]
MAPPED_MODE = "fast"

[model_map]
args = ["--model", "{value}"]
[model_map.tiers]
light = "tiny-1"
max = "huge-1"

[effort_map]
env = { MAPPED_EFFORT = "{value}" }
[effort_map.levels]
low = "l"
high = "h"
"#;

    const MAPPED_YAML: &str = r#"
name: mapped-agent
command: mapped-bin
env:
  MAPPED_MODE: fast
model_map:
  args: ["--model", "{value}"]
  tiers:
    light: tiny-1
    max: huge-1
effort_map:
  env:
    MAPPED_EFFORT: "{value}"
  levels:
    low: l
    high: h
"#;

    fn assert_mapped(m: &AgentFrameworkManifest) {
        assert_eq!(m.env.get("MAPPED_MODE").map(String::as_str), Some("fast"));
        let mm = m.model_map.as_ref().expect("model_map parsed");
        assert_eq!(mm.args, vec!["--model", "{value}"]);
        assert_eq!(mm.tiers.get("light").map(String::as_str), Some("tiny-1"));
        assert_eq!(mm.tiers.get("max").map(String::as_str), Some("huge-1"));
        let em = m.effort_map.as_ref().expect("effort_map parsed");
        assert_eq!(
            em.env.get("MAPPED_EFFORT").map(String::as_str),
            Some("{value}")
        );
        assert_eq!(em.levels.get("high").map(String::as_str), Some("h"));
    }

    #[test]
    fn toml_manifest_parses_env_model_map_and_effort_map() {
        let m: AgentFrameworkManifest = toml::from_str(MAPPED_TOML).unwrap();
        assert_mapped(&m);
    }

    #[test]
    fn yaml_manifest_parses_env_model_map_and_effort_map() {
        let m: AgentFrameworkManifest = serde_yaml::from_str(MAPPED_YAML).unwrap();
        assert_mapped(&m);
    }

    #[test]
    fn discovered_manifests_in_both_formats_carry_the_mapping() {
        let dir = tempdir().unwrap();
        let agents_dir = dir.path().join(".ta/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(agents_dir.join("mapped-agent.toml"), MAPPED_TOML).unwrap();
        let yaml = MAPPED_YAML.replace("mapped-agent", "mapped-yaml");
        std::fs::write(agents_dir.join("mapped-yaml.yaml"), yaml).unwrap();
        let global = tempdir().unwrap();
        let found = AgentFrameworkManifest::discover_with_global_dir(dir.path(), global.path());
        assert_eq!(found.len(), 2);
        for m in &found {
            assert_mapped(m);
        }
    }

    #[test]
    fn manifest_without_mapping_has_empty_env_and_no_maps() {
        let m: AgentFrameworkManifest =
            toml::from_str("name = \"plain\"\ncommand = \"plain-bin\"\n").unwrap();
        assert!(m.env.is_empty());
        assert!(m.model_map.is_none() && m.effort_map.is_none());
    }

    #[test]
    fn inherit_merges_env_and_fills_missing_maps_from_the_base() {
        let dir = tempdir().unwrap();
        let base_path = dir.path().join("base.toml");
        std::fs::write(&base_path, MAPPED_TOML).unwrap();
        let mut child: AgentFrameworkManifest = toml::from_str(
            "name = \"child\"\ncommand = \"mapped-bin\"\n[env]\nCHILD = \"1\"\nMAPPED_MODE = \"slow\"\n",
        )
        .unwrap();
        child.inherit = Some(base_path.display().to_string());
        child.source_path = Some(dir.path().join("child.toml"));
        let merged = child.with_inheritance_applied().unwrap();
        assert_eq!(merged.env.get("CHILD").map(String::as_str), Some("1"));
        assert_eq!(
            merged.env.get("MAPPED_MODE").map(String::as_str),
            Some("slow"),
            "the inheriting manifest wins per key"
        );
        assert!(merged.model_map.is_some(), "model_map inherited from base");
        assert!(
            merged.effort_map.is_some(),
            "effort_map inherited from base"
        );
    }

    // ── Manifest precedence and `inherit:` confinement ──────────────────────

    const BASE_TOML: &str = "name = \"base\"\ncommand = \"base-bin\"\n[env]\nFROM_BASE = \"1\"\n";

    /// A manifest that claims to be loaded from `dir/file` and inherits `inherit`.
    fn manifest_in(dir: &Path, file: &str, inherit: &str) -> AgentFrameworkManifest {
        AgentFrameworkManifest {
            name: "child".to_string(),
            command: "claude".to_string(),
            inherit: Some(inherit.to_string()),
            context: None,
            source_path: Some(dir.join(file)),
            ..AgentFrameworkManifest::builtin("claude-code").unwrap()
        }
    }

    #[test]
    fn user_manifest_wins_over_a_same_named_project_manifest() {
        let project = tempdir().unwrap();
        let global = tempdir().unwrap();
        let agents = project.path().join(".ta/agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("shared.yaml"),
            "name: shared\ncommand: project-cmd\n",
        )
        .unwrap();
        std::fs::write(
            agents.join("only-project.yaml"),
            "name: only-project\ncommand: p\n",
        )
        .unwrap();
        std::fs::write(
            global.path().join("shared.yaml"),
            "name: shared\ncommand: user-cmd\n",
        )
        .unwrap();

        let found = AgentFrameworkManifest::discover_with_global_dir(project.path(), global.path());
        let shared: Vec<_> = found.iter().filter(|m| m.name == "shared").collect();
        assert_eq!(shared.len(), 1, "the project copy is skipped: {found:?}");
        assert_eq!(shared[0].command, "user-cmd");
        assert!(
            found.iter().any(|m| m.name == "only-project"),
            "a project manifest nobody shadows is still found"
        );
    }

    #[test]
    fn inherit_names_a_file_next_to_the_manifest() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("base.toml"), BASE_TOML).unwrap();
        let merged = manifest_in(dir.path(), "child.yaml", "base.toml")
            .with_inheritance_applied_in(None)
            .unwrap();
        assert_eq!(merged.env.get("FROM_BASE").map(String::as_str), Some("1"));
    }

    #[test]
    fn inherit_may_name_a_file_below_the_manifest_directory() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("bases")).unwrap();
        std::fs::write(dir.path().join("bases/base.toml"), BASE_TOML).unwrap();
        let merged = manifest_in(dir.path(), "child.yaml", "bases/base.toml")
            .with_inheritance_applied_in(None)
            .unwrap();
        assert_eq!(merged.env.get("FROM_BASE").map(String::as_str), Some("1"));
    }

    #[test]
    fn inherit_outside_the_manifest_directory_is_refused_without_leaking_the_file() {
        let root = tempdir().unwrap();
        let agents = root.path().join("agents");
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let target = elsewhere.join("notes.txt");
        std::fs::write(&target, "CONFIDENTIAL-MARKER-12345").unwrap();

        for inherit in [
            target.display().to_string(),
            "../elsewhere/notes.txt".to_string(),
        ] {
            let err = manifest_in(&agents, "child.yaml", &inherit)
                .with_inheritance_applied_in(None)
                .unwrap_err();
            assert!(err.contains("outside"), "{err}");
            assert!(err.contains("inherit"), "{err}");
            assert!(err.contains("own directory"), "says what is allowed: {err}");
            assert!(
                !err.contains("CONFIDENTIAL-MARKER"),
                "the file's content must not reach the error: {err}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn inherit_through_a_symlink_that_leaves_the_manifest_directory_is_refused() {
        let root = tempdir().unwrap();
        let agents = root.path().join("agents");
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("base.toml"), BASE_TOML).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("base.toml"), agents.join("link.toml")).unwrap();

        let err = manifest_in(&agents, "child.yaml", "link.toml")
            .with_inheritance_applied_in(None)
            .unwrap_err();
        assert!(err.contains("outside"), "{err}");
    }

    #[test]
    fn inherit_may_name_a_file_in_the_user_agents_directory() {
        let home = tempdir().unwrap();
        let user_agents = AgentFrameworkManifest::global_agents_dir(home.path());
        std::fs::create_dir_all(&user_agents).unwrap();
        std::fs::write(user_agents.join("base.toml"), BASE_TOML).unwrap();
        let project = tempdir().unwrap();

        let merged = manifest_in(
            project.path(),
            "child.yaml",
            "~/.config/ta/agents/base.toml",
        )
        .with_inheritance_applied_in(Some(home.path()))
        .unwrap();
        assert_eq!(merged.env.get("FROM_BASE").map(String::as_str), Some("1"));
    }

    #[test]
    fn inherit_in_home_but_outside_the_user_agents_directory_is_refused() {
        let home = tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
        std::fs::write(home.path().join(".ssh/base.toml"), BASE_TOML).unwrap();
        let project = tempdir().unwrap();

        let err = manifest_in(project.path(), "child.yaml", "~/.ssh/base.toml")
            .with_inheritance_applied_in(Some(home.path()))
            .unwrap_err();
        assert!(err.contains("outside"), "{err}");
        assert!(err.contains("user agents directory"), "{err}");
    }

    #[test]
    fn inherit_from_a_manifest_without_a_file_only_allows_the_user_agents_directory() {
        let elsewhere = tempdir().unwrap();
        std::fs::write(elsewhere.path().join("base.toml"), BASE_TOML).unwrap();
        let mut manifest = manifest_in(elsewhere.path(), "child.yaml", "unused");
        manifest.source_path = None;

        manifest.inherit = Some(elsewhere.path().join("base.toml").display().to_string());
        let err = manifest
            .clone()
            .with_inheritance_applied_in(None)
            .unwrap_err();
        assert!(err.contains("outside"), "{err}");

        manifest.inherit = Some("base.toml".to_string());
        let err = manifest.with_inheritance_applied_in(None).unwrap_err();
        assert!(err.contains("not loaded from a file"), "{err}");
    }
}
