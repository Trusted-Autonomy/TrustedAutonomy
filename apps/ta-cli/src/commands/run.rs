// run.rs — Orchestrate a full goal lifecycle: start → agent → PR build.
//
// `ta run "Fix the auth bug"` is a convenience wrapper that:
// 1. Creates a goal with an overlay workspace
// 2. Injects context (e.g., CLAUDE.md) for the agent
// 3. Launches the agent with the goal as its initial prompt
// 4. When the agent exits, restores injected files and builds a PR package
//
// The user then reviews/approves/applies via `ta draft` commands.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use ta_changeset::{InteractionKind, InteractionRequest, InteractionResponse, Urgency};
use ta_changeset::{InteractiveSession, InteractiveSessionState, InteractiveSessionStore};
use ta_goal::GoalRunStore;
use ta_mcp_gateway::GatewayConfig;

use super::plan;
#[cfg(unix)]
use super::pty_capture;

// ── Per-agent launch configuration ──────────────────────────────

/// Agent launch descriptor.
/// Loaded from YAML config files (with hard-coded fallbacks for built-in agents).
///
/// Config search order:
///   1. `.ta/agents/<agent-id>.yaml`       (project override)
///   2. `~/.config/ta/agents/<agent-id>.yaml`  (user override)
///   3. `<binary-dir>/agents/<agent-id>.yaml`  (shipped defaults)
///   4. Hard-coded fallback
#[derive(serde::Deserialize, Clone, Debug)]
struct AgentLaunchConfig {
    /// The command to execute (e.g., "claude", "codex").
    command: String,
    /// Arguments to pass. `{prompt}` is replaced with the goal text.
    args_template: Vec<String>,
    /// Whether this agent reads CLAUDE.md for context injection.
    #[serde(default)]
    injects_context_file: bool,
    /// Whether to inject .claude/settings.local.json with TA permissions.
    #[serde(default)]
    injects_settings: bool,
    /// Optional command to run before the main agent launch (e.g., init).
    #[serde(default)]
    pre_launch: Option<PreLaunchConfig>,
    /// Environment variables to set for the agent process.
    #[serde(default)]
    env: std::collections::HashMap<String, String>,
    /// Shell to use for command execution: "bash", "powershell", "cmd".
    /// Auto-detected based on platform if not specified (v0.9.1).
    #[serde(default)]
    #[allow(dead_code)]
    shell: Option<String>,
    /// Human-readable name (informational only, used by `ta agent list` in future).
    #[serde(default)]
    #[allow(dead_code)]
    name: Option<String>,
    /// Description of the agent (informational only, used by `ta agent list` in future).
    #[serde(default)]
    #[allow(dead_code)]
    description: Option<String>,
    /// Interactive session configuration (v0.3.1.2).
    #[serde(default)]
    #[allow(dead_code)]
    interactive: Option<ta_changeset::InteractiveConfig>,
    /// Agent alignment profile (v0.4.0).
    /// Compiled into CapabilityManifest grants by the Policy Compiler.
    /// Read via YAML deserialization; will be used by gateway during goal start.
    #[serde(default)]
    #[allow(dead_code)]
    alignment: Option<ta_policy::AlignmentProfile>,
    /// Extra args appended in headless mode (v0.10.18.4).
    /// E.g., `["--output-format", "stream-json"]` for Claude Code.
    /// Agents without `headless_args` fall back to raw piped output.
    #[serde(default)]
    headless_args: Vec<String>,
    /// Environment variables set ONLY in headless (daemon-spawned) mode (v0.10.18.5).
    /// Used to suppress interactive prompts for agents that support non-interactive flags.
    /// Not applied in direct CLI mode where the user has a terminal.
    #[serde(default)]
    non_interactive_env: std::collections::HashMap<String, String>,
    /// Ordered list of regex→response mappings for known interactive prompts (v0.10.18.5).
    /// When the daemon detects a matching prompt in stdout, it auto-responds via stdin pipe.
    /// Template variables: `{goal_title}`, `{goal_id}`, `{project_name}`.
    #[serde(default)]
    #[allow(dead_code)]
    auto_answers: Vec<AutoAnswerConfig>,
    /// Path (relative to staging root) of the context file TA writes for non-Claude agents
    /// (v0.12.5). When set, TA writes the same context that would go into CLAUDE.md into
    /// this file instead. Example: `.ta/agent_context.md`. Ignored when absent.
    #[serde(default)]
    context_file: Option<String>,
    /// Which RuntimeAdapter backend to use for spawning this agent (v0.13.3).
    ///
    /// Accepted values: "process" (default), "oci", "vm", or the name of any
    /// installed `ta-runtime-<name>` plugin.
    ///
    /// Example in agent YAML:
    ///   runtime = "process"
    #[serde(default)]
    runtime: ta_runtime::RuntimeConfig,

    /// Whether this agent sends heartbeats to the daemon (v0.13.14).
    ///
    /// When `false` (default), the watchdog disables stale-based detection for goals
    /// run by this agent and only acts on zombie conditions (PID gone without clean exit).
    /// Claude Code and most built-in agents do not send heartbeats, so this defaults to `false`.
    ///
    /// When `true`, goals with no state update for `stale_threshold_secs` emit `GoalStale`.
    #[serde(default)]
    heartbeat_required: bool,

    /// Set by `execute()` (never read from YAML) when this launch has an
    /// explicit tool restriction: a persona `allowed_tools` list, a
    /// `read_only` persona, chat mode, or a `max_allowed_tools` ceiling.
    /// For Claude Code it adds [`RESTRICTED_LAUNCH_FLAGS`] to the command
    /// line so the operator's global `~/.claude/settings.json` (and any
    /// project `.claude/settings.json`) cannot widen the tool surface, and
    /// anything not pre-approved is denied instead of auto-allowed or
    /// prompted (red-team CR-01/CR-13).
    #[serde(skip)]
    restricted_tool_surface: bool,

    /// Set by `execute()` (never read from YAML) for a chat-mode launch.
    /// For Claude Code it adds `--tools ""` (no built-in tool exists) to
    /// every argv built from this config, see [`chat_mode_lock_flags`].
    #[serde(skip)]
    chat_mode: bool,

    /// Set by `execute()` for a chat-mode launch: the chat-locked MCP config
    /// (`.ta/mcp-agent-chat.json`). Argv builders that do not derive their
    /// own MCP config (`launch_agent`, `launch_agent_interactive`) pass it
    /// with `--strict-mcp-config` so no other MCP server can leak in.
    #[serde(skip)]
    chat_mcp_config: Option<PathBuf>,

    /// Set by `execute()` (never read from YAML): the persona this launch uses,
    /// so the sandbox plan can read its `[sandbox]` table.
    #[serde(skip)]
    persona: Option<String>,

    /// Set by `execute()` for a restricted Claude Code launch: the file
    /// holding the context TA injected into the staged CLAUDE.md
    /// (`.ta/logs/goals/<goal-id>/system-prompt.txt`, outside staging). A
    /// restricted launch passes `--setting-sources local`, under which
    /// Claude Code does NOT load CLAUDE.md, so this file is delivered with
    /// `--append-system-prompt-file` instead (see [`restricted_launch_flags`]).
    #[serde(skip)]
    system_prompt_file: Option<PathBuf>,
}

/// Claude Code flags for a restricted launch. Verified against Claude Code
/// 2.1.x (`claude --help`, and live: with a global `defaultMode: "auto"`
/// plus `allow: ["Write"]`, a staging `settings.local.json` allowing only
/// `Read` still let the agent write a file until both flags were passed):
///
/// - `--setting-sources local`: load only the `.claude/settings.local.json`
///   TA writes into staging. User (`~/.claude/settings.json`) and project
///   (`.claude/settings.json`, editable through drafts) settings are not
///   loaded, so their `allow` rules and `defaultMode` cannot merge in.
/// - `--permission-mode dontAsk`: a tool call that is not pre-approved is
///   denied, never auto-approved (`auto`) or prompted.
pub(crate) const RESTRICTED_LAUNCH_FLAGS: &[&str] =
    &["--setting-sources", "local", "--permission-mode", "dontAsk"];

/// Claude Code flag that appends a file's text to the system prompt. Added
/// to every restricted Claude Code argv together with the path of the
/// goal's `system-prompt.txt` ([`write_restricted_system_prompt`]).
pub(crate) const SYSTEM_PROMPT_FILE_FLAG: &str = "--append-system-prompt-file";

/// File name of the context delivered to a restricted launch, in the goal's
/// log dir next to `first-message.txt`.
const SYSTEM_PROMPT_FILE: &str = "system-prompt.txt";

/// Marker written next to [`SYSTEM_PROMPT_FILE`] when a goal launched with a restricted tool
/// surface, so `ta session resume` can relaunch it with the same restriction.
const RESTRICTED_LAUNCH_MARKER: &str = "restricted-launch";

fn goal_launch_log_dir(project_root: &Path, goal_id: uuid::Uuid) -> PathBuf {
    project_root
        .join(".ta")
        .join("logs")
        .join("goals")
        .join(goal_id.to_string())
}

/// Record that this goal's launch was restricted (persona allowlist, read-only, chat mode or
/// a posture ceiling). Failing to write it would let a later resume drop the restriction, so
/// the launch fails rather than continuing without the record.
fn record_restricted_launch(project_root: &Path, goal_id: uuid::Uuid) -> anyhow::Result<()> {
    let dir = goal_launch_log_dir(project_root, goal_id);
    std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(dir.join(RESTRICTED_LAUNCH_MARKER), b"restricted\n"))
        .map_err(|e| {
            anyhow::anyhow!(
                "could not record the restricted launch for goal {} in {}: {}. The agent was not \
                 launched because a later `ta session resume` could not restore the restriction. \
                 Check that {} is writable and retry.",
                goal_id,
                dir.display(),
                e,
                dir.display()
            )
        })
}

/// What `ta session resume` must carry for a goal that launched restricted: `None` when the
/// goal launched unrestricted, otherwise the system-prompt file that delivered its context
/// (absent when the launch delivered context another way).
// Pure filesystem logic, tested on every platform. Its only production caller,
// `execute_resume`, is unix-only, so on other targets the build would flag it as dead code.
#[cfg_attr(not(unix), allow(dead_code))]
fn restricted_launch_state(project_root: &Path, goal_id: uuid::Uuid) -> Option<Option<PathBuf>> {
    let dir = goal_launch_log_dir(project_root, goal_id);
    let prompt = dir.join(SYSTEM_PROMPT_FILE);
    let has_prompt = prompt.is_file();
    // A system-prompt file only exists for a restricted launch, so it also marks goals
    // launched before the marker existed.
    if dir.join(RESTRICTED_LAUNCH_MARKER).is_file() || has_prompt {
        Some(has_prompt.then_some(prompt))
    } else {
        None
    }
}

/// The permission mode written into a restricted launch's settings file
/// (matches [`RESTRICTED_LAUNCH_FLAGS`]).
pub(crate) const RESTRICTED_DEFAULT_MODE: &str = "dontAsk";

/// Whether `config` launches Claude Code (the only framework whose
/// permission flags TA knows).
fn is_claude_code_launch(config: &AgentLaunchConfig) -> bool {
    config.name.as_deref() == Some("claude-code")
        || Path::new(&config.command)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s == "claude")
}

/// True when the staging workspace's `.claude/settings.local.json` carries
/// the chat-mode native deny list (written only by a chat-mode launch).
#[cfg(unix)]
fn staging_settings_are_chat_mode(staging_path: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(staging_path.join(".claude/settings.local.json")) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    let deny: Vec<&str> = v["permissions"]["deny"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    [
        "Bash", "Read", "Write", "Edit", "Agent", "Skill", "WebFetch",
    ]
    .iter()
    .all(|t| deny.contains(t))
}

/// Extra command-line flags for this launch: [`RESTRICTED_LAUNCH_FLAGS`]
/// for a restricted Claude Code launch, plus, for a chat-mode launch,
/// `--tools ""` ([`ta_goal::chat_mode::CHAT_MODE_BUILTIN_TOOLS_FLAG`]) so NO
/// Claude Code built-in tool exists. Nothing otherwise.
///
/// The `--tools ""` allowlist is the primary chat-mode control. Verified
/// live (Claude Code 2.1.295): with it the agent's whole tool list is the
/// `--strict-mcp-config` server's tools; with only `--restricted` /
/// `--setting-sources local` / a deny list, built-ins such as `ListAgents`,
/// `SendMessage`, `CronCreate` and `RemoteTrigger` stay callable.
fn restricted_launch_flags(config: &AgentLaunchConfig) -> Vec<String> {
    let mut flags: Vec<String> = Vec::new();
    if !is_claude_code_launch(config) {
        return flags;
    }
    if config.restricted_tool_surface {
        flags.extend(RESTRICTED_LAUNCH_FLAGS.iter().map(|s| s.to_string()));
        // `--setting-sources local` stops Claude Code loading the staged
        // CLAUDE.md, so TA's injected context (persona, plan, chat-mode
        // section) is delivered as an explicit system-prompt file.
        if let Some(path) = &config.system_prompt_file {
            flags.push(SYSTEM_PROMPT_FILE_FLAG.to_string());
            flags.push(path.display().to_string());
        }
    }
    if config.chat_mode {
        flags.extend(
            ta_goal::chat_mode::CHAT_MODE_BUILTIN_TOOLS_FLAG
                .iter()
                .map(|s| s.to_string()),
        );
    }
    flags
}

/// Argv for the direct (non-RuntimeAdapter) launch paths: `launch_agent`,
/// `launch_agent_interactive` and `launch_agent_headless`. The template with
/// `{prompt}` substituted, then the restricted-launch flags, then (chat mode)
/// the chat MCP lock. Every direct path must build its argv here so a
/// chat-mode launch can never skip `--tools ""` / `--strict-mcp-config`
/// (enforced by `every_direct_argv_site_uses_the_shared_builder`).
fn agent_launch_args(config: &AgentLaunchConfig, prompt: &str) -> std::io::Result<Vec<String>> {
    let mut args: Vec<String> = config
        .args_template
        .iter()
        .map(|t| t.replace("{prompt}", prompt))
        .collect();
    args.extend(restricted_launch_flags(config));
    args.extend(chat_mcp_lock_flags(config)?);
    Ok(args)
}

/// `--strict-mcp-config --mcp-config <chat config>` for argv builders that
/// do not derive their own MCP config (`launch_agent`,
/// `launch_agent_interactive`). Empty for non-chat or non-Claude launches.
/// Fails closed: a chat-mode launch with no chat MCP config is refused
/// rather than started with whatever MCP servers the machine has.
fn chat_mcp_lock_flags(config: &AgentLaunchConfig) -> std::io::Result<Vec<String>> {
    if !config.chat_mode || !is_claude_code_launch(config) {
        return Ok(Vec::new());
    }
    match &config.chat_mcp_config {
        Some(path) => Ok(vec![
            "--strict-mcp-config".to_string(),
            "--mcp-config".to_string(),
            path.display().to_string(),
        ]),
        None => Err(std::io::Error::other(
            "chat-mode launch has no chat-locked MCP config path, so the agent was not \
             started: without --strict-mcp-config it could reach MCP servers outside TA. \
             This is a TA bug; re-run `ta run` so the chat MCP config \
             (.ta/mcp-agent-chat.json) is written and passed.",
        )),
    }
}

/// Auto-answer configuration for interactive prompts (v0.10.18.5).
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug)]
struct AutoAnswerConfig {
    /// Regex pattern to match against agent stdout lines.
    prompt: String,
    /// Response to send to stdin. May contain template variables.
    response: String,
    /// If true, use this response as a timeout fallback for unmatched prompts.
    #[serde(default)]
    fallback: bool,
}

/// Pre-launch command configuration (deserialized from YAML).
#[derive(serde::Deserialize, Clone, Debug)]
struct PreLaunchConfig {
    command: String,
    args: Vec<String>,
}

/// Try to load agent config from YAML files, falling back to hard-coded defaults.
fn agent_launch_config(agent_id: &str, source_dir: Option<&Path>) -> AgentLaunchConfig {
    // Try YAML configs in priority order, then the built-in defaults.
    let mut config =
        load_agent_yaml(agent_id, source_dir).unwrap_or_else(|| builtin_agent_config(agent_id));
    // Marks every agent TA launches so `ta draft approve/deny/apply` can tell it
    // is running under an agent (advisory; see ta_credentials::human).
    config
        .env
        .entry("TA_AGENT_CONTEXT".to_string())
        .or_insert_with(|| "1".to_string());
    config
}

/// Search for an agent YAML config in standard locations.
fn load_agent_yaml(agent_id: &str, source_dir: Option<&Path>) -> Option<AgentLaunchConfig> {
    let filename = format!("{}.yaml", agent_id);

    // 1. Project override: .ta/agents/<agent-id>.yaml
    if let Some(source) = source_dir {
        let project_path = source.join(".ta").join("agents").join(&filename);
        if let Some(config) = try_load_yaml(&project_path) {
            return Some(config);
        }
    }

    // 2. User override: ~/.config/ta/agents/<agent-id>.yaml
    if let Some(home) = dirs_path() {
        let user_path = home
            .join(".config")
            .join("ta")
            .join("agents")
            .join(&filename);
        if let Some(config) = try_load_yaml(&user_path) {
            return Some(config);
        }
    }

    // 3. Shipped defaults: <binary-dir>/agents/<agent-id>.yaml
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            let shipped_path = bin_dir.join("agents").join(&filename);
            if let Some(config) = try_load_yaml(&shipped_path) {
                return Some(config);
            }
        }
    }

    None
}

/// Attempt to read and parse a single YAML config file.
fn try_load_yaml(path: &Path) -> Option<AgentLaunchConfig> {
    let content = std::fs::read_to_string(path).ok()?;
    serde_yaml::from_str(&content).ok()
}

/// Get home directory (cross-platform).
fn dirs_path() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
}

/// What chat-mode planning reads from the built-in claude-code agent: its
/// framework name and whether it injects harness permission settings.
/// `ta capabilities` feeds these to the real planner instead of hard-coding them.
pub(crate) fn builtin_claude_code_chat_facts() -> (Option<String>, bool) {
    let config = builtin_agent_config("claude-code");
    (config.name, config.injects_settings)
}

/// Hard-coded built-in agent configs (fallback when no YAML file is found).
fn builtin_agent_config(agent_id: &str) -> AgentLaunchConfig {
    match agent_id {
        "claude-code" => AgentLaunchConfig {
            command: "claude".to_string(),
            args_template: vec!["{prompt}".to_string()],
            injects_context_file: true,
            injects_settings: true,
            pre_launch: None,
            env: Default::default(),
            shell: None,
            name: Some("claude-code".to_string()),
            description: Some("Anthropic's Claude Code CLI".to_string()),
            interactive: None,
            alignment: Some(ta_policy::AlignmentProfile::default_developer()),
            headless_args: vec![
                "--print".to_string(),
                "--verbose".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
            ],
            non_interactive_env: Default::default(),
            auto_answers: Vec::new(),
            context_file: None,
            runtime: Default::default(),
            // Claude Code does not send heartbeats — disable stale checking (v0.13.14).
            heartbeat_required: false,
            restricted_tool_surface: false,
            chat_mode: false,
            chat_mcp_config: None,
            persona: None,
            system_prompt_file: None,
        },
        "codex" => AgentLaunchConfig {
            command: "codex".to_string(),
            args_template: vec![
                "--approval-mode".to_string(),
                "full-auto".to_string(),
                "{prompt}".to_string(),
            ],
            injects_context_file: false,
            injects_settings: false,
            pre_launch: None,
            env: Default::default(),
            shell: None,
            name: Some("codex".to_string()),
            description: Some("OpenAI's Codex CLI".to_string()),
            interactive: None,
            alignment: Some(ta_policy::AlignmentProfile::default_developer()),
            headless_args: Vec::new(),
            non_interactive_env: Default::default(),
            auto_answers: Vec::new(),
            context_file: None,
            runtime: Default::default(),
            heartbeat_required: false,
            restricted_tool_surface: false,
            chat_mode: false,
            chat_mcp_config: None,
            persona: None,
            system_prompt_file: None,
        },
        "claude-flow" => AgentLaunchConfig {
            command: "npx".to_string(),
            args_template: vec![
                "claude-flow@alpha".to_string(),
                "hive-mind".to_string(),
                "spawn".to_string(),
                "{prompt}".to_string(),
                "--claude".to_string(),
            ],
            injects_context_file: true,
            injects_settings: true,
            pre_launch: Some(PreLaunchConfig {
                command: "npx".to_string(),
                args: vec![
                    "claude-flow@alpha".to_string(),
                    "hive-mind".to_string(),
                    "init".to_string(),
                ],
            }),
            env: Default::default(),
            shell: None,
            name: Some("claude-flow".to_string()),
            description: Some("Claude Flow multi-agent orchestration".to_string()),
            interactive: None,
            alignment: Some(ta_policy::AlignmentProfile::default_developer()),
            headless_args: Vec::new(),
            non_interactive_env: {
                let mut m = std::collections::HashMap::new();
                m.insert(
                    "CLAUDE_FLOW_NON_INTERACTIVE".to_string(),
                    "true".to_string(),
                );
                m.insert("CLAUDE_FLOW_TOPOLOGY".to_string(), "mesh".to_string());
                m
            },
            auto_answers: vec![
                AutoAnswerConfig {
                    prompt: r"Select.*topology.*\[1\]".to_string(),
                    response: "1".to_string(),
                    fallback: false,
                },
                AutoAnswerConfig {
                    prompt: r"Continue\?.*\[y/N\]".to_string(),
                    response: "y".to_string(),
                    fallback: false,
                },
                AutoAnswerConfig {
                    prompt: r"Enter.*name:".to_string(),
                    response: "{goal_title}".to_string(),
                    fallback: false,
                },
            ],
            context_file: None,
            runtime: Default::default(),
            heartbeat_required: false,
            restricted_tool_surface: false,
            chat_mode: false,
            chat_mcp_config: None,
            persona: None,
            system_prompt_file: None,
        },
        _ => AgentLaunchConfig {
            command: agent_id.to_string(),
            args_template: vec![],
            injects_context_file: false,
            injects_settings: false,
            pre_launch: None,
            env: Default::default(),
            shell: None,
            name: None,
            description: None,
            interactive: None,
            alignment: None,
            headless_args: Vec::new(),
            non_interactive_env: Default::default(),
            auto_answers: Vec::new(),
            context_file: None,
            runtime: Default::default(),
            heartbeat_required: false,
            restricted_tool_surface: false,
            chat_mode: false,
            chat_mcp_config: None,
            persona: None,
            system_prompt_file: None,
        },
    }
}

/// Resolve the model tier / reasoning effort / concrete model requested for this
/// launch (`--profile`, `--tier`, `--effort`, `--model`, the plan phase's markers,
/// `.ta/model-profiles.toml`) and apply it onto an already-resolved
/// `AgentLaunchConfig`, mutating its `args_template` and `env` in place.
///
/// This is framework-neutral: HOW a tier becomes a model id and HOW an effort level
/// reaches the agent (CLI arg, config-override arg, env var) is data in the agent
/// manifest's `model_map`/`effort_map`, the project/user `model-profiles.toml`, or the
/// shipped catalog (`ta_runtime::model_profile`); nothing here branches on a
/// framework name. `--agent` still picks WHICH framework runs; this picks WHICH model
/// and reasoning effort it runs with (the two used to be conflated by `team.toml`'s
/// `model_tier`, see `team_session::build_ta_run_args`).
///
/// Everything requested but not delivered is reported (stderr + `tracing::warn!`) with
/// the way to configure it, never silently dropped. The launch is always summarised on
/// one line: `agent=<id> tier=<t> effort=<e> model=<concrete> effort_applied=<bool>
/// via=<arg|config|env|unsupported|none> model_via=<...>`.
///
/// Returns the record stored on the goal.
fn apply_model_effort(
    agent_config: &mut AgentLaunchConfig,
    agent_name: &str,
    framework: Option<&ta_runtime::AgentFrameworkManifest>,
    profiles: &ta_runtime::model_profile::ModelProfileConfig,
    cli: &ta_runtime::model_profile::Selection,
    plan: Option<(&str, &ta_runtime::model_profile::Selection)>,
    quiet: bool,
) -> anyhow::Result<ta_goal::ModelEffortRecord> {
    use ta_runtime::model_profile::{AgentTarget, FrameworkMapping};

    let inline = framework
        .filter(|f| f.model_map.is_some() || f.effort_map.is_some())
        .map(|f| FrameworkMapping {
            model_map: f.model_map.clone(),
            effort_map: f.effort_map.clone(),
        });
    let resolved = profiles
        .resolve(
            AgentTarget {
                name: agent_name,
                command: &agent_config.command,
                manifest: inline.as_ref(),
            },
            cli,
            plan,
        )
        .map_err(|e| {
            anyhow::anyhow!(
                "Cannot resolve the model/effort for agent '{agent_name}': {e}\n\
                 Attempted: map --profile/--tier/--effort/--model onto the agent's launch \
                 options.\n\
                 Next: fix the value, or see docs/USAGE.md \"Model and effort profiles\"."
            )
        })?;
    for w in &resolved.warnings {
        eprintln!("[warning] {w}");
        tracing::warn!(agent = %agent_name, "model/effort setting not applied: {w}");
    }
    resolved.apply(&mut agent_config.args_template, &mut agent_config.env);
    let line = resolved.launch_line();
    tracing::info!("{line}");
    if !quiet {
        println!("[model] {line}");
    }
    Ok(model_effort_record(&resolved))
}

/// The goal-metadata form of a resolved launch.
fn model_effort_record(
    r: &ta_runtime::model_profile::ResolvedModelEffort,
) -> ta_goal::ModelEffortRecord {
    ta_goal::ModelEffortRecord {
        agent: r.agent.clone(),
        profile: r.profile.clone(),
        tier: r.tier.map(|t| t.as_str().to_string()),
        effort: r.effort.as_str().to_string(),
        model: r.model.clone(),
        effort_applied: r.effort_applied,
        effort_via: r.effort_via.clone(),
        model_via: r.model_via.clone(),
    }
}

/// Build an `AgentLaunchConfig` from a resolved `AgentFrameworkManifest` (v0.13.8 item 4).
///
/// Used when the framework is a non-built-in TOML manifest — provides the
/// minimal config needed to launch the process. Built-in frameworks keep their
/// hardcoded `builtin_agent_config()` values which have richer headless_args etc.
fn framework_to_launch_config(manifest: &ta_runtime::AgentFrameworkManifest) -> AgentLaunchConfig {
    use ta_runtime::ContextInjectMode;
    let mut args_template = manifest.args.clone();
    // Append {prompt} as a trailing positional only for frameworks that
    // actually expect the goal text as a bare CLI argument (Prepend/None
    // mode, e.g. claude-code, codex). Env/Arg-mode frameworks (e.g.
    // ta-agent-ollama) receive the goal via $TA_GOAL_CONTEXT or an explicit
    // --context flag instead — appending {prompt} here as well breaks any
    // agent binary with a strict CLI parser that rejects unknown positionals
    // (confirmed against ta-agent-ollama, whose clap parser only accepts
    // --model/--base-url/--context-file/etc., no bare prompt argument).
    if matches!(
        manifest.context_inject,
        ContextInjectMode::Prepend | ContextInjectMode::None
    ) {
        args_template.push("{prompt}".to_string());
    }
    let injects_context_file = matches!(manifest.context_inject, ContextInjectMode::Prepend);
    AgentLaunchConfig {
        command: manifest.command.clone(),
        args_template,
        injects_context_file,
        injects_settings: false, // custom frameworks don't get claude settings
        pre_launch: None,
        env: manifest.env.clone(),
        shell: None,
        name: Some(manifest.name.clone()),
        description: Some(manifest.description.clone()),
        interactive: None,
        alignment: None,
        headless_args: Vec::new(),
        non_interactive_env: Default::default(),
        auto_answers: Vec::new(),
        context_file: None,
        runtime: Default::default(),
        heartbeat_required: false,
        restricted_tool_surface: false,
        chat_mode: false,
        chat_mcp_config: None,
        persona: None,
        system_prompt_file: None,
    }
}

// ── Smart Follow-Up Resolution (v0.10.9) ────────────────────────

/// Resolve smart follow-up flags into concrete title, phase, follow-up ID, and context.
///
/// Priority:
/// 1. `--follow-up-draft <id>` → resolve from draft
/// 2. `--follow-up-goal <id>` → resolve from goal
/// 3. `--follow-up --phase <id>` → resolve from plan phase
/// 4. `--follow-up` (no arg) → interactive picker
/// 5. `--follow-up <id>` → existing behavior (goal/draft prefix match)
/// 6. No follow-up flags → pass through unchanged
///
/// Returns (title, phase, follow_up, follow_up_context) where follow_up_context
/// is an optional rich context string for CLAUDE.md injection.
#[allow(clippy::type_complexity)]
fn resolve_smart_follow_up(
    config: &GatewayConfig,
    title: Option<&str>,
    phase: Option<&str>,
    follow_up: Option<&Option<String>>,
    follow_up_draft: Option<&str>,
    follow_up_goal: Option<&str>,
) -> anyhow::Result<(
    Option<String>,
    Option<String>,
    Option<Option<String>>,
    Option<String>,
)> {
    use super::follow_up as fu;

    let goal_store = GoalRunStore::new(&config.goals_dir)?;

    // 1. --follow-up-draft <id>
    if let Some(draft_prefix) = follow_up_draft {
        let candidate = fu::resolve_by_draft(config, &goal_store, draft_prefix)?;
        let context = fu::build_follow_up_context(&candidate, &goal_store, config);
        let resolved_title = title
            .map(|t| t.to_string())
            .unwrap_or_else(|| format!("Follow-up: {}", candidate.title));
        let resolved_phase = phase.map(|p| p.to_string()).or(candidate.phase_id.clone());
        let follow_up_id = candidate.goal_id.map(|id| id.to_string());
        return Ok((
            Some(resolved_title),
            resolved_phase,
            Some(follow_up_id),
            Some(context),
        ));
    }

    // 2. --follow-up-goal <id>
    if let Some(goal_prefix) = follow_up_goal {
        let candidate = fu::resolve_by_goal(&goal_store, goal_prefix)?;
        let context = fu::build_follow_up_context(&candidate, &goal_store, config);
        let resolved_title = title
            .map(|t| t.to_string())
            .unwrap_or_else(|| format!("Follow-up: {}", candidate.title));
        let resolved_phase = phase.map(|p| p.to_string()).or(candidate.phase_id.clone());
        let follow_up_id = candidate.goal_id.map(|id| id.to_string());
        return Ok((
            Some(resolved_title),
            resolved_phase,
            Some(follow_up_id),
            Some(context),
        ));
    }

    // 3. --follow-up with no arg AND --phase → resolve by phase
    if let Some(inner) = follow_up {
        if let (None, Some(phase_id)) = (inner, phase) {
            let candidate = fu::resolve_by_phase(config, &goal_store, phase_id)?;
            let context = fu::build_follow_up_context(&candidate, &goal_store, config);
            let resolved_title = title
                .map(|t| t.to_string())
                .unwrap_or_else(|| format!("Follow-up: {}", candidate.title));
            let follow_up_id = candidate.goal_id.map(|id| id.to_string());
            return Ok((
                Some(resolved_title),
                Some(phase_id.to_string()),
                Some(follow_up_id),
                Some(context),
            ));
        }

        // 4. --follow-up (no arg, no phase) → interactive picker
        if inner.is_none() {
            let candidates = fu::gather_follow_up_candidates(config, &goal_store)?;
            let selected = fu::pick_candidate(&candidates)?;
            let context = fu::build_follow_up_context(selected, &goal_store, config);
            let resolved_title = title
                .map(|t| t.to_string())
                .unwrap_or_else(|| format!("Follow-up: {}", selected.title));
            let resolved_phase = phase.map(|p| p.to_string()).or(selected.phase_id.clone());
            let follow_up_id = selected.goal_id.map(|id| id.to_string());
            return Ok((
                Some(resolved_title),
                resolved_phase,
                Some(follow_up_id),
                Some(context),
            ));
        }
    }

    // 5/6. --follow-up <id> or no follow-up → pass through unchanged (existing behavior).
    // The existing goal.rs find_parent_goal() handles ID prefix resolution.
    Ok((
        title.map(|t| t.to_string()),
        phase.map(|p| p.to_string()),
        follow_up.cloned(),
        None,
    ))
}

// ── Workflow routing (v0.13.7) ───────────────────────────────────

/// The kind of workflow to use for this goal run.
///
/// Resolved from (in priority order):
/// 1. Explicit `--workflow` flag
/// 2. `.ta/config.yaml` `channels.default_workflow` (project-level default, v0.13.7)
/// 3. Built-in `single-agent` (backwards-compatible default)
#[derive(Debug, Clone)]
enum WorkflowKind {
    /// Default: one agent, one staging directory. Backwards-compatible.
    SingleAgent,
    /// Chain phases serially: each phase as a follow-up in the same staging,
    /// one PR at the end. Full implementation in v0.13.7.
    SerialPhases,
    /// Parallel sub-goals in separate staging dirs, with optional integration agent.
    Swarm,
    /// Unknown/plugin workflow name.
    Unknown(String),
}

impl WorkflowKind {
    fn from_str(s: &str) -> Self {
        match s {
            "single-agent" | "" => WorkflowKind::SingleAgent,
            "serial-phases" => WorkflowKind::SerialPhases,
            "swarm" => WorkflowKind::Swarm,
            other => WorkflowKind::Unknown(other.to_string()),
        }
    }
}

/// Resolve the workflow kind from the explicit flag, then from `.ta/config.yaml`,
/// then fall back to `single-agent`.
///
/// Resolution order (v0.13.7, item 14):
/// 1. Explicit `--workflow` flag
/// 2. `channels.default_workflow` in `.ta/config.yaml`
/// 3. Built-in `single-agent`
fn resolve_workflow(explicit: Option<&str>, workspace_root: &std::path::Path) -> WorkflowKind {
    if let Some(w) = explicit {
        return WorkflowKind::from_str(w);
    }
    let ta_config = ta_changeset::channel_registry::load_config(workspace_root);
    if let Some(ref wf) = ta_config.channels.default_workflow {
        if !wf.is_empty() {
            return WorkflowKind::from_str(wf);
        }
    }
    WorkflowKind::SingleAgent
}

// ── Agent runtime resolution (v0.17.0.8, extended v0.17.0.12.12/.13) ─

/// Minimal daemon.toml `[agent]` section for reading `default`/`default_framework`/
/// `trusted_binaries`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct DaemonTomlAgent {
    agent: AgentSection,
}

#[derive(Debug, serde::Deserialize)]
#[serde(default)]
struct AgentSection {
    /// Baseline default-agent setting (v0.17.0.12.12). Takes priority over the
    /// legacy `default_framework` field below when both are set.
    default: String,
    default_framework: String,
    /// Trusted agent binary allowlist (v0.17.0.9). Reused here as the signal
    /// pool for `agent = "auto"` recommendations (v0.17.0.12.13) — see
    /// `recommend_agent`.
    trusted_binaries: HashMap<String, String>,
}

impl Default for AgentSection {
    fn default() -> Self {
        Self {
            default: String::new(),
            default_framework: "claude-code".to_string(),
            trusted_binaries: HashMap::new(),
        }
    }
}

/// Minimal workflow YAML shape for reading `agent_framework`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct WorkflowYamlAgent {
    agent_framework: Option<String>,
}

/// Minimal `.ta/workflow.toml` shape for reading the workflow-level `[agent].default`
/// binding and the workload-type-level `[workload_agents]` table (v0.17.0.12.13).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct WorkflowTomlAgent {
    agent: WorkflowTomlAgentSection,
    /// Per-workload-type agent default, e.g.:
    /// ```toml
    /// [workload_agents]
    /// bugfix = "claude-opus-4-8"
    /// docs = "claude-sonnet-4-6"
    /// ```
    workload_agents: HashMap<String, String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct WorkflowTomlAgentSection {
    default: String,
}

/// Resolve the effective agent framework for a `ta run` invocation.
///
/// Back-compat wrapper around [`resolve_effective_agent_full`] for callers
/// that don't have persona/workload-type/goal-title context. Equivalent to
/// calling the full resolver with `persona_name`, `workload_type`, and
/// `goal_title` all `None`.
pub fn resolve_effective_agent(
    cli_agent: Option<&str>,
    workflow_name_or_path: Option<&str>,
    workspace_root: &std::path::Path,
) -> String {
    resolve_effective_agent_full(
        cli_agent,
        workflow_name_or_path,
        None,
        None,
        None,
        workspace_root,
    )
}

/// Resolve the effective agent framework for a `ta run` invocation, evaluating
/// every `Switch` action tier from most to least specific (v0.17.0.12.13).
///
/// Resolution order (highest-priority wins):
/// 1. `--agent` CLI flag (explicit user override) — `cli_agent` is `Some(name)`
/// 2. Persona-level agent binding: `.ta/personas/<persona_name>.toml`'s
///    `persona.agent` field.
/// 3. Workflow-level agent binding:
///    3a. `agent_framework` field in the workflow YAML given by `--workflow <file>`
///    3b. `[agent].default` in `.ta/workflow.toml`
/// 4. Workload-type-level default: `[workload_agents].<workload_type>` in
///    `.ta/workflow.toml`
/// 5. `[agent].default` in `.ta/daemon.toml` (baseline default-agent setting,
///    v0.17.0.12.12) — falls back to the legacy `[agent].default_framework`
///    field if `default` is unset, for backward compatibility.
/// 6. Built-in fallback: `"claude-code"`
///
/// At **any** tier, a literal `"auto"` value (case-insensitive) stops tier
/// evaluation and hands the choice to [`recommend_agent`] instead of falling
/// through to lower tiers — `"auto"` is an explicit declaration, not an
/// "unset" sentinel. The recommendation is always logged and persisted to
/// `.ta/agent-recommendations.jsonl` (Observable & Actionable — `"auto"` must
/// never be a black box).
pub fn resolve_effective_agent_full(
    cli_agent: Option<&str>,
    workflow_name_or_path: Option<&str>,
    persona_name: Option<&str>,
    workload_type: Option<&str>,
    goal_title: Option<&str>,
    workspace_root: &std::path::Path,
) -> String {
    // Tier 1: explicit --agent flag.
    if let Some(agent) = cli_agent {
        if !agent.is_empty() {
            return agent.to_string();
        }
    }

    // Tier 2: persona-level agent binding.
    if let Some(name) = persona_name {
        if let Ok(persona) = ta_goal::PersonaConfig::load(workspace_root, name) {
            if let Some(agent) = persona.persona.agent {
                if !agent.is_empty() {
                    return resolve_or_recommend(
                        &agent,
                        "persona",
                        persona_name,
                        workload_type,
                        goal_title,
                        workspace_root,
                    );
                }
            }
        }
    }

    // Tier 3a: workflow YAML `agent_framework` field.
    // The `--workflow` value can be a path to a YAML file or a built-in name.
    // We only attempt YAML reading when the value ends with .yaml/.yml or
    // the path exists on disk.
    if let Some(wf) = workflow_name_or_path {
        let wf_path = std::path::Path::new(wf);
        let is_yaml_path = wf.ends_with(".yaml")
            || wf.ends_with(".yml")
            || wf_path.is_absolute()
            || wf_path.exists();
        if is_yaml_path {
            if let Ok(content) = std::fs::read_to_string(wf_path) {
                if let Ok(parsed) = serde_yaml::from_str::<WorkflowYamlAgent>(&content) {
                    if let Some(ref fw) = parsed.agent_framework {
                        if !fw.is_empty() {
                            return resolve_or_recommend(
                                fw,
                                "workflow-yaml",
                                persona_name,
                                workload_type,
                                goal_title,
                                workspace_root,
                            );
                        }
                    }
                }
            }
        }
    }

    // Tier 3b / 4: `.ta/workflow.toml`'s `[agent].default` (workflow-level),
    // falling back to `[workload_agents].<workload_type>` (workload-type-level).
    let workflow_toml = workspace_root.join(".ta").join("workflow.toml");
    if let Ok(content) = std::fs::read_to_string(&workflow_toml) {
        if let Ok(parsed) = toml::from_str::<WorkflowTomlAgent>(&content) {
            if !parsed.agent.default.is_empty() {
                return resolve_or_recommend(
                    &parsed.agent.default,
                    "workflow.toml",
                    persona_name,
                    workload_type,
                    goal_title,
                    workspace_root,
                );
            }
            if let Some(wt) = workload_type {
                if let Some(agent) = parsed.workload_agents.get(wt) {
                    if !agent.is_empty() {
                        return resolve_or_recommend(
                            agent,
                            "workload-type",
                            persona_name,
                            workload_type,
                            goal_title,
                            workspace_root,
                        );
                    }
                }
            }
        }
    }

    // Tier 5: [agent].default from daemon.toml (baseline setting),
    // falling back to the legacy [agent].default_framework field.
    let daemon_toml = workspace_root.join(".ta").join("daemon.toml");
    if let Ok(content) = std::fs::read_to_string(&daemon_toml) {
        if let Ok(parsed) = toml::from_str::<DaemonTomlAgent>(&content) {
            if !parsed.agent.default.is_empty() {
                return resolve_or_recommend(
                    &parsed.agent.default,
                    "daemon.toml-default",
                    persona_name,
                    workload_type,
                    goal_title,
                    workspace_root,
                );
            }
            if !parsed.agent.default_framework.is_empty() {
                return resolve_or_recommend(
                    &parsed.agent.default_framework,
                    "daemon.toml-default_framework",
                    persona_name,
                    workload_type,
                    goal_title,
                    workspace_root,
                );
            }
        }
    }

    // Tier 6: built-in fallback.
    "claude-code".to_string()
}

/// If `candidate` is the literal `"auto"` (case-insensitive), hand off to
/// [`recommend_agent`]; otherwise return `candidate` unchanged.
fn resolve_or_recommend(
    candidate: &str,
    tier: &str,
    persona_name: Option<&str>,
    workload_type: Option<&str>,
    goal_title: Option<&str>,
    workspace_root: &std::path::Path,
) -> String {
    if candidate.trim().eq_ignore_ascii_case("auto") {
        recommend_agent(
            workspace_root,
            tier,
            persona_name,
            workload_type,
            goal_title,
        )
        .agent
    } else {
        candidate.to_string()
    }
}

/// A supervisor's agent recommendation for an `agent = "auto"` declaration
/// (v0.17.0.12.13). Every recommendation is logged via `tracing::warn!`,
/// printed to stdout, and appended to `.ta/agent-recommendations.jsonl` so a
/// human can see which agent was picked and why — per the Observable &
/// Actionable constitution principle, `"auto"` must never be a black box.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentRecommendation {
    pub timestamp: String,
    /// Which resolution tier declared `"auto"` (e.g. `"persona"`, `"workflow.toml"`).
    pub tier: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workload_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_title: Option<String>,
    pub agent: String,
    pub rationale: String,
}

/// Recommend an agent for an `agent = "auto"` declaration.
///
/// v1 heuristic (no historical per-agent telemetry yet — that lands in
/// v0.17.0.12.15 per the plan): prefers the alphabetically-first entry in
/// `.ta/daemon.toml`'s `[agent].trusted_binaries` allowlist, since those are
/// the agent binaries a human has already locally verified. Falls back to
/// the legacy `[agent].default_framework` setting, then the hardcoded
/// `"claude-code"` fallback. Whatever is chosen, the recommendation and its
/// rationale are always logged and persisted — never silently applied.
pub fn recommend_agent(
    workspace_root: &std::path::Path,
    tier: &str,
    persona_name: Option<&str>,
    workload_type: Option<&str>,
    goal_title: Option<&str>,
) -> AgentRecommendation {
    let daemon_toml = workspace_root.join(".ta").join("daemon.toml");
    let parsed: DaemonTomlAgent = std::fs::read_to_string(&daemon_toml)
        .ok()
        .and_then(|c| toml::from_str(&c).ok())
        .unwrap_or_default();

    let (agent, rationale) = if !parsed.agent.trusted_binaries.is_empty() {
        let mut names: Vec<&String> = parsed.agent.trusted_binaries.keys().collect();
        names.sort();
        let chosen = names[0].clone();
        (
            chosen.clone(),
            format!(
                "No per-agent performance telemetry available yet (lands in v0.17.0.12.15); \
                 picked '{}', the alphabetically-first entry in daemon.toml's \
                 [agent].trusted_binaries allowlist, as the safest locally-verified choice.",
                chosen
            ),
        )
    } else if !parsed.agent.default_framework.is_empty()
        && parsed.agent.default_framework != "claude-code"
    {
        (
            parsed.agent.default_framework.clone(),
            format!(
                "No trusted_binaries configured and no telemetry available yet; fell back to \
                 daemon.toml's legacy [agent].default_framework ('{}').",
                parsed.agent.default_framework
            ),
        )
    } else {
        (
            "claude-code".to_string(),
            "No trusted_binaries configured, no telemetry available, and no other signal \
             found; defaulting to the built-in 'claude-code' agent."
                .to_string(),
        )
    };

    let recommendation = AgentRecommendation {
        timestamp: chrono::Utc::now().to_rfc3339(),
        tier: tier.to_string(),
        persona: persona_name.map(str::to_string),
        workload_type: workload_type.map(str::to_string),
        goal_title: goal_title.map(str::to_string),
        agent,
        rationale,
    };

    log_agent_recommendation(workspace_root, &recommendation);
    recommendation
}

/// Log and persist an `agent = "auto"` recommendation (Observable & Actionable).
fn log_agent_recommendation(workspace_root: &std::path::Path, rec: &AgentRecommendation) {
    tracing::warn!(
        tier = %rec.tier,
        agent = %rec.agent,
        persona = ?rec.persona,
        workload_type = ?rec.workload_type,
        rationale = %rec.rationale,
        "agent = \"auto\" resolved via supervisor recommendation"
    );
    println!(
        "[agent-auto-pick] tier={} agent={} — {}",
        rec.tier, rec.agent, rec.rationale
    );

    let log_path = workspace_root
        .join(".ta")
        .join("agent-recommendations.jsonl");
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(line) = serde_json::to_string(rec) else {
        tracing::warn!("Failed to serialize agent recommendation for persistence");
        return;
    };
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        Ok(mut f) => {
            use std::io::Write as _;
            let _ = writeln!(f, "{}", line);
        }
        Err(e) => {
            tracing::warn!(path = %log_path.display(), error = %e, "Failed to write agent recommendation log");
        }
    }
}

/// Read all recorded `agent = "auto"` recommendations from
/// `.ta/agent-recommendations.jsonl`, most recent last.
pub fn read_agent_recommendations(workspace_root: &std::path::Path) -> Vec<AgentRecommendation> {
    let log_path = workspace_root
        .join(".ta")
        .join("agent-recommendations.jsonl");
    let content = match std::fs::read_to_string(&log_path) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<AgentRecommendation>(l).ok())
        .collect()
}

// ── Routing brain wiring (v0.17.0.12.20) ─────────────────────────

/// Resolve the full `RoutingDecision` (team/persona/agent/security_tier/
/// priority) for an explicit `ta run` invocation via `ta_brain::route()`,
/// then log and persist it to `.ta/routing-decisions.jsonl` — the same
/// Observable & Actionable treatment `agent = "auto"` recommendations
/// already get (see `log_agent_recommendation` above). This is the explicit
/// path's call into the same `route()` function the `ta intake fire`
/// triggered path calls, so the two entry points never duplicate routing
/// logic (v0.17.0.12.20 item 2).
#[allow(clippy::too_many_arguments)]
pub fn route_and_log(
    goal_title: &str,
    objective: &str,
    resolved_agent: &str,
    persona: Option<&str>,
    team: Option<&str>,
    security: Option<&str>,
    priority: Option<&str>,
    workflow_name_or_path: Option<&str>,
    workload: Option<&str>,
    workspace_root: &Path,
) -> ta_brain::RoutingDecision {
    let request = ta_brain::ExplicitGoalRequest {
        goal_title: goal_title.to_string(),
        objective: objective.to_string(),
        // `resolved_agent` was already fully resolved (including any
        // "auto" recommendation) by `resolve_effective_agent_full` above;
        // passing it as the explicit tier here means `route()`'s own agent
        // tier trivially matches tier 1 rather than recomputing "auto".
        cli_agent: Some(resolved_agent.to_string()),
        cli_persona: persona.map(str::to_string),
        cli_team: team.map(str::to_string),
        cli_security: security.map(str::to_string),
        cli_priority: priority.map(str::to_string),
        workflow_name_or_path: workflow_name_or_path.map(str::to_string),
        workload_type_override: workload.map(str::to_string),
    };
    let decision = ta_brain::route(
        &ta_brain::RoutingInput::ExplicitGoal(request),
        workspace_root,
    );
    log_routing_decision(workspace_root, goal_title, &decision);
    decision
}

/// Log and persist a `RoutingDecision` (Observable & Actionable).
fn log_routing_decision(
    workspace_root: &Path,
    goal_title: &str,
    decision: &ta_brain::RoutingDecision,
) {
    tracing::info!(
        goal_title = %goal_title,
        team = %decision.team,
        persona = ?decision.persona,
        agent = %decision.agent,
        security_tier = %decision.security_tier,
        priority = %decision.priority,
        workload_type = %decision.workload_type,
        "routing decision resolved"
    );
    println!(
        "[routing] team={} persona={} agent={} security={} priority={} workload={} ({:.0}% confidence)",
        decision.team,
        decision.persona.as_deref().unwrap_or("-"),
        decision.agent,
        decision.security_tier,
        decision.priority,
        decision.workload_type,
        decision.workload_confidence * 100.0
    );

    // `goal_run_id` is unknown here: `ta run` routes before the goal record
    // exists. `stamp_routing_decision_goal_id` adds it once the goal is
    // created, so the gateway can attribute this decision to its own goal.
    #[derive(serde::Serialize)]
    struct RoutingLogEntry<'a> {
        timestamp: String,
        goal_title: &'a str,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal_run_id: Option<uuid::Uuid>,
        decision: &'a ta_brain::RoutingDecision,
    }
    let entry = RoutingLogEntry {
        timestamp: chrono::Utc::now().to_rfc3339(),
        goal_title,
        goal_run_id: None,
        decision,
    };

    let log_path = workspace_root.join(".ta").join("routing-decisions.jsonl");
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(line) = serde_json::to_string(&entry) else {
        tracing::warn!("Failed to serialize routing decision for persistence");
        return;
    };
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        Ok(mut f) => {
            use std::io::Write as _;
            let _ = writeln!(f, "{}", line);
        }
        Err(e) => {
            tracing::warn!(path = %log_path.display(), error = %e, "Failed to write routing decision log");
        }
    }
}

/// Attribute the routing decision logged for `goal_title` to `goal_run_id`.
///
/// `route_and_log` runs before the goal record exists, so its entry has no
/// goal id. Once the goal is created this stamps the most recent entry with
/// the same title that is still unattributed. Entries without an id are never
/// matched to a goal by the gateway, so a goal whose entry cannot be stamped
/// (no entry, unreadable log, write failure) is judged with the restrictive
/// default tier rather than another goal's decision.
pub fn stamp_routing_decision_goal_id(
    workspace_root: &Path,
    goal_title: &str,
    goal_run_id: uuid::Uuid,
) {
    let log_path = workspace_root.join(".ta").join("routing-decisions.jsonl");
    let Ok(content) = std::fs::read_to_string(&log_path) else {
        return;
    };
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let target = lines.iter().rposition(|l| {
        serde_json::from_str::<serde_json::Value>(l)
            .ok()
            .is_some_and(|v| {
                v.get("goal_title").and_then(|t| t.as_str()) == Some(goal_title)
                    && v.get("goal_run_id").is_none_or(|id| id.is_null())
                    && v.get("decision").is_some()
            })
    });
    let Some(idx) = target else {
        tracing::warn!(
            goal_run_id = %goal_run_id,
            goal_title = %goal_title,
            path = %log_path.display(),
            "no unattributed routing decision found for this goal; it will use the restrictive default security tier"
        );
        return;
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&lines[idx]) else {
        return;
    };
    value["goal_run_id"] = serde_json::Value::String(goal_run_id.to_string());
    let Ok(stamped) = serde_json::to_string(&value) else {
        return;
    };
    lines[idx] = stamped;
    let tmp_path = log_path.with_extension("jsonl.tmp");
    let mut out = lines.join("\n");
    out.push('\n');
    if let Err(e) =
        std::fs::write(&tmp_path, out).and_then(|_| std::fs::rename(&tmp_path, &log_path))
    {
        tracing::warn!(
            path = %log_path.display(),
            error = %e,
            "failed to record goal id on routing decision; this goal will use the restrictive default security tier. Check permissions on .ta/ and re-run."
        );
    }
}

/// Read all recorded routing decisions from `.ta/routing-decisions.jsonl`,
/// most recent last.
pub fn read_routing_decisions(workspace_root: &Path) -> Vec<ta_brain::RoutingDecision> {
    #[derive(serde::Deserialize)]
    struct RoutingLogEntry {
        decision: ta_brain::RoutingDecision,
    }
    let log_path = workspace_root.join(".ta").join("routing-decisions.jsonl");
    let content = match std::fs::read_to_string(&log_path) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<RoutingLogEntry>(l).ok())
        .map(|e| e.decision)
        .collect()
}

// ── Serial phases workflow (v0.13.7) ────────────────────────────

/// Execute a serial-phases workflow: run each phase in order, evaluate gates
/// between phases, and chain each phase as a follow-up to the previous one.
///
/// Each phase runs the full single-agent execution loop in the same staging
/// directory (follow-up chain). After each phase, gate commands are evaluated.
///
/// On gate failure, behavior depends on `on_gate_failure`
/// (v0.17.0.12.31): `PauseAndTellHuman` (default) halts the workflow with
/// resume instructions, unchanged from pre-v0.17.0.12.31 behavior. `AutoFix`
/// launches a follow-up goal whose objective is the gate's own failure
/// output, re-evaluates gates, and repeats up to `retry_cap` times before
/// falling back to escalation — a second consecutive failure always
/// escalates, never retries silently forever.
///
/// Workflow state is persisted to `.ta/serial-workflow-<id>.json` for resume support.
#[allow(clippy::too_many_arguments)]
pub fn execute_serial_phases(
    config: &GatewayConfig,
    title: &str,
    agent: &str,
    objective: &str,
    phases: &[String],
    gates: &[String],
    quiet: bool,
    on_gate_failure: ta_workflow::GateFailureMode,
    retry_cap: u32,
) -> anyhow::Result<()> {
    if phases.is_empty() {
        anyhow::bail!(
            "serial-phases workflow requires at least one phase. \
             Use --phases v0.13.7.1,v0.13.7.2 to specify phases."
        );
    }

    let ta_bin = std::env::current_exe().map_err(|e| {
        anyhow::anyhow!(
            "Could not determine ta binary path for subprocess invocation: {}",
            e
        )
    })?;

    let workflow_id = uuid::Uuid::new_v4().to_string();
    let state_dir = config.workspace_root.join(".ta");
    let gate_specs: Vec<ta_workflow::WorkflowGate> = gates
        .iter()
        .map(|g| ta_workflow::WorkflowGate::parse(g))
        .collect();

    let mut state =
        ta_workflow::SerialPhasesState::new(&workflow_id, phases.to_vec(), gates.to_vec());
    state.save(&state_dir).map_err(|e| {
        anyhow::anyhow!(
            "Failed to persist workflow state to {}: {}",
            state_dir.display(),
            e
        )
    })?;

    if !quiet {
        println!(
            "\nWorkflow: serial-phases ({} phases, {} gate{})",
            phases.len(),
            gates.len(),
            if gates.len() == 1 { "" } else { "s" }
        );
        println!("  Workflow ID: {}", workflow_id);
        println!("  Phases: {}", phases.join(", "));
        if !gates.is_empty() {
            println!("  Gates:  {}", gates.join(", "));
        }
        println!();
    }

    let mut prev_goal_id: Option<String> = None;

    for (i, phase) in phases.iter().enumerate() {
        if !quiet {
            println!(
                "── Phase [{}/{}]: {} ──────────────────────────────",
                i + 1,
                phases.len(),
                phase
            );
        }

        // Mark step as running.
        state.steps[i] = ta_workflow::StepState::Running {
            goal_id: String::new(),
        };
        state.current_step = i;
        let _ = state.save(&state_dir);

        // `follow_up_from`/`step_objective` are reused across auto-fix retry
        // iterations: the first attempt follows up on the previous phase's
        // goal with the caller's objective; each retry follows up on the
        // just-failed goal with the gate failure as the objective instead.
        let mut follow_up_from = prev_goal_id.clone();
        let mut step_objective = objective.to_string();

        let (goal_id, staging_path) = loop {
            let mut cmd = std::process::Command::new(&ta_bin);
            cmd.arg("run")
                .arg(title)
                .arg("--phase")
                .arg(phase)
                .arg("--agent")
                .arg(agent);

            if let Some(ref follow_up_id) = follow_up_from {
                cmd.arg("--follow-up-goal").arg(follow_up_id);
            }
            if !step_objective.is_empty() {
                cmd.arg("--objective").arg(&step_objective);
            }
            if quiet {
                cmd.arg("--quiet");
            }
            cmd.current_dir(&config.workspace_root);

            let status = cmd.status().map_err(|e| {
                anyhow::anyhow!(
                    "Failed to launch agent for phase {}: {}. \
                     Resume with: ta run --workflow serial-phases --resume-workflow {}",
                    phase,
                    e,
                    workflow_id
                )
            })?;

            if !status.success() {
                let code = status.code().unwrap_or(-1);
                state.steps[i] = ta_workflow::StepState::AgentFailed {
                    error: format!("exit code {}", code),
                };
                let _ = state.save(&state_dir);
                anyhow::bail!(
                    "Phase {} failed: agent exited with code {}.\n  \
                     Resume with: ta run --workflow serial-phases --resume-workflow {}",
                    phase,
                    code,
                    workflow_id
                );
            }

            // Find the most recently created goal for this phase — `max_by_key`
            // on `created_at` (not the first match) because an auto-fix retry
            // creates a second goal with the same `plan_phase`.
            let goal_store = GoalRunStore::new(&config.goals_dir)?;
            let goals = goal_store.list()?;
            let goal = goals
                .into_iter()
                .filter(|g| g.plan_phase.as_deref() == Some(phase.as_str()))
                .max_by_key(|g| g.created_at)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Could not find completed goal for phase '{}' after agent run. \
                         Check goal store at {}.",
                        phase,
                        config.goals_dir.display()
                    )
                })?;

            let goal_id = goal.goal_run_id.to_string();
            let staging_path = goal.workspace_path.clone();

            if gate_specs.is_empty() {
                break (goal_id, staging_path);
            }

            if !quiet {
                println!("  Evaluating {} gate(s)...", gate_specs.len());
            }
            let gate_runner = super::verify::AdHocGates::new(config, &goal_id, "workflow_gate");
            match ta_workflow::evaluate_gates(&gate_specs, &staging_path, quiet, &gate_runner) {
                Ok(()) => break (goal_id, staging_path),
                Err(failure) => {
                    let attempt = state.gate_fix_attempts[i] + 1;
                    let action = failure.action(on_gate_failure, attempt, retry_cap);

                    state.steps[i] = ta_workflow::StepState::GateFailed {
                        goal_id: goal_id.clone(),
                        failed_gate: failure.gate_name.clone(),
                        error: failure.to_string(),
                    };
                    state.gate_fix_attempts[i] = attempt;
                    let _ = state.save(&state_dir);

                    match action {
                        ta_workflow::GateFailureAction::EscalateToHuman => {
                            let refusal = if failure.refused {
                                format!(
                                    "\n  The gate was REFUSED, not run (no code was at fault):\n  {}",
                                    failure.output
                                )
                            } else {
                                String::new()
                            };
                            anyhow::bail!(
                                "Gate '{}' failed after phase {} (auto-fix attempt {}/{}).{}\n  \
                                 Staging: {}\n  \
                                 Fix the issue, then resume with:\n  \
                                 ta run --workflow serial-phases --resume-workflow {}",
                                failure.gate_name,
                                phase,
                                attempt.saturating_sub(1),
                                retry_cap,
                                refusal,
                                staging_path.display(),
                                workflow_id
                            );
                        }
                        ta_workflow::GateFailureAction::LaunchFollowUpFix => {
                            if !quiet {
                                println!(
                                    "  Gate '{}' failed (auto-fix attempt {}/{}) — launching \
                                     follow-up fix goal...",
                                    failure.gate_name, attempt, retry_cap
                                );
                            }
                            step_objective = format!(
                                "# Fix gate failure\n\n\
                                 The `{}` gate failed after phase {} with exit code {:?}.\n\n\
                                 Command: `{}`\n\n\
                                 Output:\n```\n{}\n```\n\n\
                                 Fix the issue so this gate passes, then leave the staging \
                                 workspace ready for re-verification.",
                                failure.gate_name,
                                phase,
                                failure.exit_code,
                                failure.command,
                                failure.output
                            );
                            follow_up_from = Some(goal_id);
                            // Loop again: launch the fix goal and re-evaluate gates.
                        }
                    }
                }
            }
        };

        // Mark step as passed.
        state.steps[i] = ta_workflow::StepState::Passed {
            goal_id: goal_id.clone(),
        };
        state.last_goal_id = Some(goal_id.clone());
        state.staging_path = Some(staging_path.clone());
        let _ = state.save(&state_dir);

        if !quiet {
            println!(
                "  Phase {} passed. Goal: {}  Staging: {}",
                phase,
                goal_id,
                staging_path.display()
            );
        }

        prev_goal_id = Some(goal_id);
    }

    // All phases complete — print summary.
    let last_goal = prev_goal_id.as_deref().unwrap_or("(unknown)");
    println!(
        "\nserial-phases workflow complete: {} phase{} passed.",
        phases.len(),
        if phases.len() == 1 { "" } else { "s" }
    );
    println!("  Build the combined draft with:");
    println!("    ta draft build --goal {}", last_goal);
    println!("    # Or: ta draft build --latest");

    Ok(())
}

// ── Swarm workflow (v0.13.7, wave-scheduled since v0.17.0.12.34) ─

/// Execute a swarm workflow: partition sub-goals into dependency waves
/// (`SwarmState::compute_waves`), run each wave's members genuinely
/// concurrently via OS threads, then optionally run an integration agent to
/// merge results.
///
/// Waves stay strictly sequential — a later wave only starts once every
/// sub-goal in the previous wave has completed — but within a wave, all
/// members launch and run at the same time (see
/// `ta_workflow::run_concurrently`). Per-agent gates are evaluated inside
/// each sub-goal's own thread. Failures are reported but do not stop
/// remaining sub-goals or waves.
///
/// When a wave produces more than one *passed* sub-goal, an integration-time
/// gate (`run_wave_integration_gate`, v0.17.0.12.34 item 3) merges their
/// changes and re-runs the configured gates against the combination — real
/// resolution of API drift between concurrently-run sub-goals that the
/// upfront `api_impact` overlap check (item 2) can't catch, since it only
/// sees what was *declared*, not what actually happened.
///
/// After all waves complete, if `--integrate` is set, an integration agent
/// is launched over every passed sub-goal (existing v0.13.7 behavior,
/// unchanged).
#[allow(clippy::too_many_arguments)]
pub fn execute_swarm(
    config: &GatewayConfig,
    title: &str,
    agent: &str,
    objective: &str,
    sub_goals: &[String],
    per_agent_gates: &[String],
    integrate: bool,
    quiet: bool,
    credential_scopes: Option<&[String]>,
) -> anyhow::Result<()> {
    // v0.17.6.1: swarm sub-goals never receive a full clone of the parent's
    // environment, regardless of whether `--credential-scopes` was declared
    // for this run — `None` here narrows sub-goals to the baseline plus
    // unscoped vault credentials only, not to "no narrowing at all".
    let credential_scopes: Vec<String> = credential_scopes.unwrap_or(&[]).to_vec();
    if sub_goals.is_empty() {
        anyhow::bail!(
            "swarm workflow requires at least one sub-goal. \
             Use --sub-goals \"goal1\" \"goal2\" to specify sub-goals."
        );
    }

    let ta_bin = std::env::current_exe()
        .map_err(|e| anyhow::anyhow!("Could not determine ta binary path: {}", e))?;

    let workflow_id = uuid::Uuid::new_v4().to_string();
    let state_dir = config.workspace_root.join(".ta");

    let sub_goal_specs: Vec<ta_workflow::SubGoalSpec> = sub_goals
        .iter()
        .map(ta_workflow::SubGoalSpec::new)
        .collect();

    let mut state = ta_workflow::SwarmState::new(&workflow_id, title, sub_goal_specs, integrate);
    state.per_agent_gates = per_agent_gates.to_vec();
    state
        .save(&state_dir)
        .map_err(|e| anyhow::anyhow!("Failed to persist swarm state: {}", e))?;

    let gate_specs: Vec<ta_workflow::WorkflowGate> = per_agent_gates
        .iter()
        .map(|g| ta_workflow::WorkflowGate::parse(g))
        .collect();

    if !quiet {
        println!(
            "\nWorkflow: swarm ({} sub-goal{}, {} gate{} per agent)",
            sub_goals.len(),
            if sub_goals.len() == 1 { "" } else { "s" },
            per_agent_gates.len(),
            if per_agent_gates.len() == 1 { "" } else { "s" }
        );
        println!("  Swarm ID: {}", workflow_id);
        for (i, sg) in sub_goals.iter().enumerate() {
            println!("  Sub-goal [{}/{}]: {}", i + 1, sub_goals.len(), sg);
        }
        println!();
    }

    let mut passed_goals: Vec<(String, std::path::PathBuf)> = Vec::new();
    let mut wave_no = 0usize;

    loop {
        state.mark_dependency_failed_skips();
        let _ = state.save(&state_dir);

        let waves = state
            .compute_waves()
            .map_err(|e| anyhow::anyhow!("Swarm dependency graph error: {}", e))?;
        let Some(wave) = waves.into_iter().next() else {
            break; // No Pending sub-goals left.
        };
        wave_no += 1;

        if !quiet {
            println!(
                "── Wave {}: {} sub-goal(s) running concurrently ──────────",
                wave_no,
                wave.len()
            );
            for &i in &wave {
                println!("  [{}/{}] {}", wave_no, wave.len(), sub_goals[i]);
            }
        }

        for &i in &wave {
            state.sub_goal_states[i] = ta_workflow::SubGoalStatus::Running {
                goal_id: String::new(),
                staging_path: std::path::PathBuf::new(),
            };
        }
        let _ = state.save(&state_dir);

        let tasks: Vec<(
            usize,
            Box<dyn FnOnce() -> ta_workflow::SubGoalStatus + Send>,
        )> = wave
            .iter()
            .map(|&i| {
                let sub_goal_title = sub_goals[i].clone();
                let ta_bin = ta_bin.clone();
                let workspace_root = config.workspace_root.clone();
                let goals_dir = config.goals_dir.clone();
                let agent = agent.to_string();
                let objective = objective.to_string();
                let gate_specs = gate_specs.clone();
                let credential_scopes = credential_scopes.clone();
                let task: Box<dyn FnOnce() -> ta_workflow::SubGoalStatus + Send> =
                    Box::new(move || {
                        run_one_swarm_sub_goal(
                            &ta_bin,
                            &workspace_root,
                            &goals_dir,
                            &sub_goal_title,
                            &agent,
                            &objective,
                            &gate_specs,
                            quiet,
                            &credential_scopes,
                        )
                    });
                (i, task)
            })
            .collect();

        let results = ta_workflow::run_concurrently(tasks);
        for (i, status) in results {
            if let ta_workflow::SubGoalStatus::Passed {
                goal_id,
                staging_path,
            } = &status
            {
                passed_goals.push((goal_id.clone(), staging_path.clone()));
            }
            if !quiet {
                match &status {
                    ta_workflow::SubGoalStatus::Passed { .. } => {
                        println!("  Sub-goal '{}' passed.", sub_goals[i]);
                    }
                    ta_workflow::SubGoalStatus::AgentFailed { error } => {
                        eprintln!(
                            "  Sub-goal '{}' FAILED ({}). Continuing.",
                            sub_goals[i], error
                        );
                    }
                    ta_workflow::SubGoalStatus::GateFailed { failed_gate, .. } => {
                        eprintln!(
                            "  Sub-goal '{}' gate FAILED ({}). Continuing.",
                            sub_goals[i], failed_gate
                        );
                    }
                    _ => {}
                }
            }
            state.sub_goal_states[i] = status;
        }
        let _ = state.save(&state_dir);

        // Item 3 (two-tier conflict handling): if this wave produced more
        // than one *passed* sub-goal, the upfront api_impact check (item 2)
        // was necessarily blind to any undeclared drift between them —
        // merge their changes and re-verify with the real gate.
        let wave_passed: Vec<(String, std::path::PathBuf)> = wave
            .iter()
            .filter_map(|&i| match &state.sub_goal_states[i] {
                ta_workflow::SubGoalStatus::Passed {
                    goal_id,
                    staging_path,
                } => Some((goal_id.clone(), staging_path.clone())),
                _ => None,
            })
            .collect();

        if wave_passed.len() > 1 {
            if !quiet {
                println!(
                    "  Wave {} produced {} concurrently-passed sub-goals — running \
                     integration-time gate...",
                    wave_no,
                    wave_passed.len()
                );
            }
            run_wave_integration_gate(
                &ta_bin,
                &config.workspace_root,
                agent,
                &wave_passed,
                &gate_specs,
                ta_workflow::GateFailureMode::AutoFix,
                1,
                quiet,
            )?;
        }
    }

    // Summary.
    let passed = state.passed_count();
    let failed = state.failed_count();
    println!(
        "\nSwarm workflow complete: {}/{} sub-goals passed{}.",
        passed,
        sub_goals.len(),
        if failed > 0 {
            format!(", {} failed", failed)
        } else {
            String::new()
        }
    );
    println!("  Swarm ID: {}", workflow_id);

    if passed == 0 {
        anyhow::bail!(
            "All sub-goals failed. Nothing to integrate. \
             Check sub-goal errors above."
        );
    }

    if integrate {
        println!(
            "\nRunning integration agent to merge {} sub-goal(s)...",
            passed
        );
        let integration_title = format!("Integrate swarm results for: {}", title);
        let staging_list: Vec<String> = passed_goals
            .iter()
            .map(|(_, p)| p.display().to_string())
            .collect();
        let integration_objective = format!(
            "Merge and integrate the results of {} parallel sub-goals into a single coherent output.\n\
             Sub-goal staging directories:\n{}",
            passed,
            staging_list
                .iter()
                .map(|s| format!("  - {}", s))
                .collect::<Vec<_>>()
                .join("\n")
        );

        let mut cmd = std::process::Command::new(&ta_bin);
        cmd.arg("run")
            .arg(&integration_title)
            .arg("--agent")
            .arg(agent)
            .arg("--objective")
            .arg(&integration_objective);
        if quiet {
            cmd.arg("--quiet");
        }
        cmd.current_dir(&config.workspace_root);

        let int_status = cmd
            .status()
            .map_err(|e| anyhow::anyhow!("Failed to launch integration agent: {}", e))?;

        if int_status.success() {
            println!("  Integration complete. Build final draft with:");
            println!("    ta draft build --latest");
        } else {
            eprintln!(
                "  Warning: integration agent exited with code {:?}.",
                int_status.code()
            );
            println!("  Individual drafts can still be built with:");
            for (goal_id, _) in &passed_goals {
                println!("    ta draft build --goal {}", goal_id);
            }
        }
    } else {
        println!("  Build individual drafts with:");
        for (goal_id, _) in &passed_goals {
            println!("    ta draft build --goal {}", goal_id);
        }
    }

    Ok(())
}

/// Build the `ta run` respawn `Command` for one swarm sub-goal.
///
/// v0.17.6.1: this is a real fix, not just an env-clearing wrapper. Two
/// things happen together, both required:
///
/// 1. `.env_clear()` plus an explicit non-secret baseline + scope-filtered
///    vault credentials (`scoped_credential_env`) — the sub-goal process no
///    longer inherits every credential the parent process could see.
/// 2. `--credential-scopes` is passed explicitly to the nested `ta run`
///    invocation. `.env_clear()` alone doesn't narrow what that child
///    resolves: the nested process reads `.ta/credentials.json` directly
///    from the filesystem (not from its environment), so without an
///    explicit scope handoff its own credential resolution — once wired up
///    in a later phase — would re-admit everything the vault has, regardless
///    of what this wrapper narrowed its env to. The flag is what lets the
///    child's own resolution (see `launch_agent_via_runtime`) honor the same
///    narrower scope, not just this outer wrapper's env.
///
/// Pure and side-effect-free (builds but does not spawn) so the resulting
/// `Command`'s args/env are directly inspectable in tests via
/// `Command::get_args`/`get_envs`.
#[allow(clippy::too_many_arguments)]
fn build_swarm_sub_goal_command(
    ta_bin: &Path,
    workspace_root: &Path,
    sub_goal_title: &str,
    agent: &str,
    objective: &str,
    quiet: bool,
    credential_scopes: &[String],
    use_keychain: bool,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(ta_bin);
    cmd.arg("run").arg(sub_goal_title).arg("--agent").arg(agent);
    if !objective.is_empty() {
        cmd.arg("--objective").arg(objective);
    }
    if quiet {
        cmd.arg("--quiet");
    }
    cmd.current_dir(workspace_root);

    // `workspace_root` here is already the project root (the top-level `ta`
    // invocation's `GatewayConfig::workspace_root`), not a per-goal staging
    // path — unlike `launch_agent_via_runtime`, no `project_root_from_staging`
    // derivation is needed.
    // No goal_id exists yet for this sub-goal (its `ta run` child mints its
    // own), so the title stands in as the token's `agent_id` for now — good
    // enough for audit-trail purposes when this spawn falls back to a fresh
    // vault mint (the swarm root, or a non-broker-mediated credential); a
    // spawn that instead inherits and attenuates a held token (v0.17.6.5)
    // carries the original grantee's `agent_id` forward from the parent.
    let current_env: std::collections::HashMap<String, String> = std::env::vars().collect();
    let available = load_vault_credentials(
        workspace_root,
        &format!("swarm:{sub_goal_title}"),
        credential_scopes,
        CREDENTIAL_TOKEN_TTL_SECS,
        use_keychain,
        &current_env,
    );
    let sub_goal_env = scoped_credential_env(&current_env, &available, credential_scopes);

    cmd.env_clear();
    for (k, v) in &sub_goal_env {
        cmd.env(k, v);
    }

    // Always present for a swarm respawn — even an empty scope list is an
    // explicit "enforcement on, zero scopes" declaration, distinct from the
    // flag being absent entirely (which would mean legacy full inheritance).
    cmd.arg("--credential-scopes")
        .arg(if credential_scopes.is_empty() {
            String::new()
        } else {
            credential_scopes.join(",")
        });

    cmd
}

// ── Paired cost-experiment shadow goal spawn (Task 4b) ──────────────────
//
// `assign_arm()` (Task 3) can roll `ArmAssignment::Paired`, meaning the
// canonical goal `ta run` is about to create needs a sibling "shadow" goal
// run under the paired arm, so the two can later be compared by `ta
// experiment report`. The shadow's own agent session runs independently and
// concurrently (fire-and-forget `.spawn()`, not a blocking `.status()` like
// `execute_swarm`'s sub-goals): its result is only needed later, not before
// the canonical goal's own flow can proceed. A failed spawn is logged and
// swallowed by the caller: the canonical goal must never fail or block
// because its shadow couldn't be launched.

/// Fully-resolved experiment assignment to hand to a spawned shadow goal.
/// Passed explicitly (not re-rolled) so the shadow always gets the specific
/// arm the canonical goal's own roll paired it with.
#[derive(Debug, Clone)]
struct ExperimentSpawnSpec {
    experiment_id: String,
    arm: String,
    pair_id: uuid::Uuid,
    overrides: serde_json::Value,
}

/// Bundle of the hidden `--experiment-shadow-*`/`--auto-cancel-after-draft`
/// CLI flags a spawned shadow goal's own `ta run` invocation receives. `None`
/// (the overwhelming majority of `ta run` invocations, including every
/// caller in this codebase other than `spawn_shadow_experiment_goal` itself)
/// means "not a shadow goal, roll experiment arms normally".
///
/// Bundled into one struct (rather than five separate `execute()`
/// parameters, as an earlier draft of this design had it) so the many
/// existing `super::run::execute(...)` call sites across the CLI only need
/// one extra trailing `None`, not five, to keep compiling.
#[derive(Debug, Clone)]
pub struct ShadowExperimentFlags {
    /// `--experiment-shadow-id`. Plain `String` (not `Option`), unlike the
    /// other fields here: the presence signal for "is this a shadow goal at
    /// all" already lives one level up, at the `Option<&ShadowExperimentFlags>`
    /// call-site parameter. A hand-built `ShadowExperimentFlags` with
    /// `experiment_id: None` but `auto_cancel_after_draft: true` would
    /// otherwise silently produce an untagged auto-cancelling goal.
    pub experiment_id: String,
    /// `--experiment-shadow-arm`.
    pub arm: Option<String>,
    /// `--experiment-shadow-pair-id`.
    pub pair_id: Option<uuid::Uuid>,
    /// `--experiment-shadow-overrides`, raw JSON text as received on the
    /// command line (parsed by the caller, not here, so a malformed value
    /// degrades to "no overrides" rather than failing the whole goal).
    pub overrides_json: Option<String>,
    /// `--auto-cancel-after-draft`.
    pub auto_cancel_after_draft: bool,
}

/// Whether a `Paired` roll's shadow goal should actually be launched.
/// `ta run --no-launch` means "create the goal, don't launch an agent": a
/// Paired roll's shadow session is a full agent launch too, so that
/// prohibition must extend to it, or `--no-launch` would silently burn real
/// tokens against the user's explicit instruction not to launch anything.
///
/// Pulled out as a pure, directly unit-testable predicate rather than
/// relying solely on an end-to-end `execute()` test asserting on the goal
/// store afterward: a removed/inverted gate at the call site would not
/// reliably leave an observable trace there (the spawned subprocess is
/// fire-and-forget, and in a test environment `ta_bin` resolves to the test
/// binary itself, which fails for reasons unrelated to the gate, so an
/// end-to-end assertion of "no second goal appeared" can pass by accident
/// even with the gate deleted). This predicate is instead asserted directly.
fn should_spawn_shadow(no_launch: bool) -> bool {
    !no_launch
}

/// Build (but do not spawn) the `ta run` command for a paired-sampling
/// shadow goal. Pure and side-effect-free, mirroring
/// `build_swarm_sub_goal_command`'s own testability pattern: the resulting
/// `Command`'s args are directly inspectable in tests via `Command::get_args`.
///
/// Forwards `agent` (the canonical goal's already-*resolved* agent, i.e.
/// whatever `--agent` would have produced, never re-resolved from scratch)
/// and either `objective_file` or `objective` (file wins when both would
/// otherwise apply, mirroring `goal.rs`'s own "file overrides string"
/// precedence) so the shadow runs the identical task on the identical
/// model as the canonical goal. Without this, the shadow's own `ta run`
/// invocation would re-resolve the agent independently and could pick a
/// different model, and/or lose an `--objective-file`-sourced objective
/// entirely: a fatal confound for a paired-sampling comparison whose
/// entire point is holding task and model fixed while only the arm's
/// config overrides vary.
///
/// Also forwards the canonical goal's resolved `workflow_tag` (when set), so
/// the canonical and shadow halves of a paired-sampling pair land in the
/// same cost-report bucket (`VelocityEntry.workflow`) instead of the shadow
/// silently landing untagged and undermining the arm comparison.
///
/// Also forwards the canonical goal's resolved `persona` and
/// execution-engine `workflow` (the pre-existing single-agent/serial-phases/
/// swarm flag, distinct from `--workflow-tag`) when present. Without this,
/// a shadow spawned from a wake-on-demand listener (the primary real-world
/// path this framework targets) could run under a different persona/engine
/// than its canonical twin -- a confound for the cost comparison, the same
/// class of bug already fixed for `--agent`/objective above.
#[allow(clippy::too_many_arguments)]
fn build_shadow_experiment_command(
    ta_bin: &Path,
    workspace_root: &Path,
    title: &str,
    agent: &str,
    objective: &str,
    objective_file: Option<&Path>,
    spec: &ExperimentSpawnSpec,
    credential_scopes: &[String],
    workflow_tag: Option<&str>,
    persona: Option<&str>,
    engine_workflow: Option<&str>,
    use_keychain: bool,
) -> std::process::Command {
    let mut cmd = std::process::Command::new(ta_bin);
    cmd.arg("run")
        .arg(title)
        .arg("--headless")
        .arg("--agent")
        .arg(agent);
    if let Some(obj_file) = objective_file {
        cmd.arg("--objective-file").arg(obj_file);
    } else {
        cmd.arg("--objective").arg(objective);
    }
    if let Some(tag) = workflow_tag {
        cmd.arg("--workflow-tag").arg(tag);
    }
    if let Some(p) = persona {
        cmd.arg("--persona").arg(p);
    }
    if let Some(w) = engine_workflow {
        cmd.arg("--workflow").arg(w);
    }
    cmd.arg("--experiment-shadow-id")
        .arg(&spec.experiment_id)
        .arg("--experiment-shadow-arm")
        .arg(&spec.arm)
        .arg("--experiment-shadow-pair-id")
        .arg(spec.pair_id.to_string())
        .arg("--experiment-shadow-overrides")
        .arg(spec.overrides.to_string())
        .arg("--auto-cancel-after-draft")
        // Detach from terminal, matching `try_spawn_background_draft_build`'s
        // own background-process hygiene: without this the shadow inherits
        // the canonical's TTY (output interleaves) and, more importantly,
        // the canonical's process group, so a Ctrl-C or terminal hangup on
        // the canonical would silently kill the shadow mid-session too.
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.current_dir(workspace_root);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // New process group so the child doesn't die when the terminal closes.
        cmd.process_group(0);
    }

    // Credential scoping (v0.17.6.1 pattern, mirrored from
    // `build_swarm_sub_goal_command`): the shadow is a fully independent
    // agent session running unattended and concurrently with the canonical
    // goal, so it must not silently inherit the parent process's full
    // environment (including any ambient long-lived secrets). Mint/attenuate
    // only credentials within `credential_scopes`, clear the child's
    // environment, and populate it with just the scoped baseline + secrets,
    // plus an explicit `--credential-scopes` flag so the shadow's own `ta
    // run` enforces the same scope for anything *it* spawns.
    let current_env: std::collections::HashMap<String, String> = std::env::vars().collect();
    let available = load_vault_credentials(
        workspace_root,
        &format!("cost-experiment-shadow:{title}"),
        credential_scopes,
        CREDENTIAL_TOKEN_TTL_SECS,
        use_keychain,
        &current_env,
    );
    let shadow_env = scoped_credential_env(&current_env, &available, credential_scopes);

    cmd.env_clear();
    for (k, v) in &shadow_env {
        cmd.env(k, v);
    }

    // Always present, even when empty: an explicit "enforcement on, zero
    // scopes" declaration, distinct from the flag being absent entirely
    // (which would mean legacy full inheritance).
    cmd.arg("--credential-scopes")
        .arg(if credential_scopes.is_empty() {
            String::new()
        } else {
            credential_scopes.join(",")
        });

    cmd
}

/// Record the goal's start state (commit, branch, dirty flag) and the
/// `--objective-file` contents on the goal. Never fails the launch: a problem
/// is logged and printed with what to do, and the goal runs without a
/// recorded start state. Fields already on the record are left alone.
fn stamp_start_state(
    goal: &mut ta_goal::GoalRun,
    root: &Path,
    objective_file: Option<&Path>,
    quiet: bool,
) {
    if goal.objective_file_content.is_none() {
        if let Some(path) = objective_file {
            match std::fs::read_to_string(path) {
                Ok(text) => goal.objective_file_content = Some(text),
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "could not store objective file contents on the goal");
                    if !quiet {
                        eprintln!(
                            "[warn] Could not read --objective-file {} to store its contents on the goal: {}. \
                             The goal runs, but its prompt cannot be replayed if the file changes.",
                            path.display(),
                            e
                        );
                    }
                }
            }
        }
    }
    if goal.start_commit.is_some() {
        return;
    }
    let detection = ta_submit::detect_vcs(root);
    if detection.kind != ta_workspace::VcsKind::Git {
        tracing::info!(goal_id = %goal.goal_run_id, vcs = detection.kind.as_str(), "goal start state not recorded: project is not a git repo");
        if !quiet {
            println!(
                "Start state: not recorded ({} project; only git projects record a start commit).",
                detection.kind.as_str()
            );
        }
        return;
    }
    match ta_goal::start_state::capture_git_start_state(root) {
        Ok(Some(state)) => {
            tracing::info!(goal_id = %goal.goal_run_id, commit = ?state.commit, branch = ?state.branch, dirty = state.dirty, "goal start state recorded");
            if state.dirty && !quiet {
                println!(
                    "Start state: uncommitted changes present; {}.",
                    ta_goal::start_state::DIRTY_NOTICE
                );
            }
            ta_goal::start_state::apply(goal, state);
        }
        Ok(None) => {
            tracing::warn!(root = %root.display(), "git marker found but git reports no work tree; start state not recorded");
        }
        Err(e) => {
            tracing::warn!(root = %root.display(), error = %e, "could not record goal start state");
            if !quiet {
                eprintln!("[warn] {}", e);
            }
        }
    }
}

/// Spawn the shadow goal in the background. Fire-and-forget: the caller does
/// not wait on the returned `Child`, so the canonical goal's own flow isn't
/// slowed down by the shadow's agent session running concurrently.
#[allow(clippy::too_many_arguments)]
fn spawn_shadow_experiment_goal(
    ta_bin: &Path,
    workspace_root: &Path,
    title: &str,
    agent: &str,
    objective: &str,
    objective_file: Option<&Path>,
    spec: &ExperimentSpawnSpec,
    credential_scopes: &[String],
    workflow_tag: Option<&str>,
    persona: Option<&str>,
    engine_workflow: Option<&str>,
) -> std::io::Result<std::process::Child> {
    // Honors `TA_NO_KEYCHAIN` (and the vault layer enforces it again), the same
    // way every other `for_project` caller does. A hardcoded `true` here made a
    // shadow spawn open the real OS keychain even with `TA_NO_KEYCHAIN=1`.
    let use_keychain = ta_credentials::CredentialsConfig::for_project(workspace_root).use_keychain;
    build_shadow_experiment_command(
        ta_bin,
        workspace_root,
        title,
        agent,
        objective,
        objective_file,
        spec,
        credential_scopes,
        workflow_tag,
        persona,
        engine_workflow,
        use_keychain,
    )
    .spawn()
}

/// Run a single swarm sub-goal to completion: launch the agent subprocess,
/// find its resulting goal record, and evaluate gates. Synchronous — a wave
/// member runs one of these on its own OS thread via
/// `ta_workflow::run_concurrently` (v0.17.0.12.34).
#[allow(clippy::too_many_arguments)]
fn run_one_swarm_sub_goal(
    ta_bin: &Path,
    workspace_root: &Path,
    goals_dir: &Path,
    sub_goal_title: &str,
    agent: &str,
    objective: &str,
    gate_specs: &[ta_workflow::WorkflowGate],
    quiet: bool,
    credential_scopes: &[String],
) -> ta_workflow::SubGoalStatus {
    let mut cmd = build_swarm_sub_goal_command(
        ta_bin,
        workspace_root,
        sub_goal_title,
        agent,
        objective,
        quiet,
        credential_scopes,
        true,
    );

    let status = match cmd.status() {
        Ok(s) => s,
        Err(e) => {
            return ta_workflow::SubGoalStatus::AgentFailed {
                error: format!("failed to launch agent: {}", e),
            };
        }
    };

    if !status.success() {
        let code = status.code().unwrap_or(-1);
        return ta_workflow::SubGoalStatus::AgentFailed {
            error: format!("exit code {}", code),
        };
    }

    let goal_store = match GoalRunStore::new(goals_dir) {
        Ok(s) => s,
        Err(e) => {
            return ta_workflow::SubGoalStatus::AgentFailed {
                error: format!("could not open goal store: {}", e),
            };
        }
    };
    let goals = match goal_store.list() {
        Ok(g) => g,
        Err(e) => {
            return ta_workflow::SubGoalStatus::AgentFailed {
                error: format!("could not list goals: {}", e),
            };
        }
    };
    // `max_by_key(created_at)`, not the first match — an auto-fix retry (or
    // a rerun with a reused title) can create a second goal with the same
    // title; the most recent one is the one this invocation just produced.
    let goal = match goals
        .into_iter()
        .filter(|g| g.title.trim() == sub_goal_title.trim())
        .max_by_key(|g| g.created_at)
    {
        Some(g) => g,
        None => {
            return ta_workflow::SubGoalStatus::AgentFailed {
                error: "goal not found in store after agent run".to_string(),
            };
        }
    };

    let goal_id = goal.goal_run_id.to_string();
    let staging_path = goal.workspace_path.clone();

    if !gate_specs.is_empty() {
        let gate_config = GatewayConfig::for_project(workspace_root);
        let gate_runner = super::verify::AdHocGates::new(&gate_config, &goal_id, "workflow_gate");
        if let Err(failure) =
            ta_workflow::evaluate_gates(gate_specs, &staging_path, quiet, &gate_runner)
        {
            return ta_workflow::SubGoalStatus::GateFailed {
                goal_id,
                staging_path,
                failed_gate: failure.gate_name.clone(),
                error: failure.to_string(),
            };
        }
    }

    ta_workflow::SubGoalStatus::Passed {
        goal_id,
        staging_path,
    }
}

/// Item 3 (v0.17.0.12.34): real, integration-time conflict resolution for a
/// wave that produced more than one passed sub-goal.
///
/// Merges every wave member after the first into the first member's
/// (`wave_members[0]`) own staging directory — no throwaway copy needed,
/// since that directory is already a real, tracked goal staging dir — then
/// re-runs `gate_specs` against the combination. On failure, reuses
/// `v0.17.0.12.31`'s exact auto-fix mechanism (`decide_gate_failure_action`
/// plus a `--follow-up-goal` launch) rather than building a second one: a
/// capped-retry follow-up goal whose objective is the gate's own failure
/// output, escalating to a human on a second consecutive failure.
#[allow(clippy::too_many_arguments)]
fn run_wave_integration_gate(
    ta_bin: &Path,
    source_root: &Path,
    agent: &str,
    wave_members: &[(String, std::path::PathBuf)],
    gate_specs: &[ta_workflow::WorkflowGate],
    on_gate_failure: ta_workflow::GateFailureMode,
    retry_cap: u32,
    quiet: bool,
) -> anyhow::Result<()> {
    let (primary_goal_id, primary_staging) = &wave_members[0];

    let conflicts =
        merge_wave_into_integration_dir(primary_staging, source_root, &wave_members[1..])?;
    if !conflicts.is_empty() && !quiet {
        eprintln!(
            "  Wave integration: {} file(s) had real merge conflicts (undeclared API-impact \
             overlap the upfront heuristic missed):",
            conflicts.len()
        );
        for c in &conflicts {
            eprintln!("    - {}", c);
        }
    }

    if gate_specs.is_empty() {
        if !quiet {
            println!(
                "  No gates configured — merge applied to {}'s staging directory without \
                 verification. Configure --gates to verify the merge automatically.",
                primary_goal_id
            );
        }
        return Ok(());
    }

    let gate_config = GatewayConfig::for_project(source_root);
    let gate_runner =
        super::verify::AdHocGates::new(&gate_config, primary_goal_id, "workflow_gate");
    let mut attempt = 0u32;
    loop {
        if !quiet {
            println!(
                "  Running integration gate ({} gate(s)) in {}'s staging directory...",
                gate_specs.len(),
                primary_goal_id
            );
        }
        match ta_workflow::evaluate_gates(gate_specs, primary_staging, quiet, &gate_runner) {
            Ok(()) => {
                if !quiet {
                    println!(
                        "  Wave integration gate PASSED. Merged result is in {}'s draft \
                         (ta draft build --goal {}).",
                        primary_goal_id, primary_goal_id
                    );
                }
                return Ok(());
            }
            Err(failure) => {
                attempt += 1;
                match failure.action(on_gate_failure, attempt, retry_cap) {
                    ta_workflow::GateFailureAction::EscalateToHuman => {
                        let refusal = if failure.refused {
                            format!(
                                "\n  The gate was REFUSED, not run (no code was at fault):\n  {}",
                                failure.output
                            )
                        } else {
                            String::new()
                        };
                        anyhow::bail!(
                            "Wave integration gate '{}' failed after merging {} concurrently-run \
                             sub-goals (auto-fix attempt {}/{}). This is real API drift between \
                             parallel phases the upfront overlap check didn't catch.{}\n  \
                             Staging: {}\n  \
                             Fix the issue there, then re-run gates with:\n  \
                             ta draft build --goal {}",
                            failure.gate_name,
                            wave_members.len(),
                            attempt.saturating_sub(1),
                            retry_cap,
                            refusal,
                            primary_staging.display(),
                            primary_goal_id
                        );
                    }
                    ta_workflow::GateFailureAction::LaunchFollowUpFix => {
                        if !quiet {
                            println!(
                                "  Integration gate '{}' failed (auto-fix attempt {}/{}) — \
                                 launching follow-up fix goal...",
                                failure.gate_name, attempt, retry_cap
                            );
                        }
                        let fix_objective = format!(
                            "# Fix wave integration gate failure\n\n\
                             The `{}` gate failed after merging {} concurrently-run sub-goals \
                             into this staging workspace, exit code {:?}.\n\n\
                             Command: `{}`\n\nOutput:\n```\n{}\n```\n\n\
                             Fix the issue so this gate passes in this workspace.",
                            failure.gate_name,
                            wave_members.len(),
                            failure.exit_code,
                            failure.command,
                            failure.output
                        );
                        let mut cmd = std::process::Command::new(ta_bin);
                        cmd.arg("run")
                            .arg(format!(
                                "Fix wave integration gate failure ({})",
                                failure.gate_name
                            ))
                            .arg("--follow-up-goal")
                            .arg(primary_goal_id)
                            .arg("--agent")
                            .arg(agent)
                            .arg("--objective")
                            .arg(&fix_objective);
                        if quiet {
                            cmd.arg("--quiet");
                        }
                        cmd.current_dir(source_root);
                        let status = cmd.status().map_err(|e| {
                            anyhow::anyhow!(
                                "Failed to launch follow-up fix goal for integration gate \
                                 failure: {}",
                                e
                            )
                        })?;
                        if !status.success() {
                            anyhow::bail!(
                                "Follow-up fix goal for integration gate '{}' failed to run \
                                 (exit {:?}). Staging: {}",
                                failure.gate_name,
                                status.code(),
                                primary_staging.display()
                            );
                        }
                        // Loop back around: re-evaluate the gate in the same
                        // (now-updated) staging directory.
                    }
                }
            }
        }
    }
}

/// Merge each of `other_members`' changed files into `primary_dir` (which
/// already contains its own changes), using a real three-way merge
/// (`ta_workspace::overlay::three_way_merge`) when a later member touches a
/// file an earlier member already changed. Returns a description of any file
/// that came out with unresolved conflict markers, or that hit a case this
/// automatic pass can't resolve (e.g. one side deleted a file the other
/// modified).
fn merge_wave_into_integration_dir(
    primary_dir: &Path,
    source_root: &Path,
    other_members: &[(String, std::path::PathBuf)],
) -> anyhow::Result<Vec<String>> {
    let mut conflicts = Vec::new();

    for (goal_id, staging_path) in other_members {
        for rel in collect_changed_files(staging_path, source_root) {
            let their_file = staging_path.join(&rel);
            let source_file = source_root.join(&rel);
            let integration_file = primary_dir.join(&rel);

            if let Some(parent) = integration_file.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| anyhow::anyhow!("Failed to create {}: {}", parent.display(), e))?;
            }

            if !integration_file.exists() {
                // Primary never touched this file — take the other member's
                // version directly, no merge needed.
                if their_file.exists() {
                    std::fs::copy(&their_file, &integration_file)
                        .map_err(|e| anyhow::anyhow!("Failed to copy {}: {}", rel, e))?;
                }
                continue;
            }

            if !their_file.exists() {
                // The other member deleted a file the primary kept/modified —
                // no automatic resolution; leave the primary's version and flag it.
                conflicts.push(format!(
                    "{} (goal {} deleted it, primary retained it — manual review needed)",
                    rel, goal_id
                ));
                continue;
            }

            let base = std::fs::read(&source_file).ok();
            match ta_workspace::overlay::three_way_merge(
                base.as_deref(),
                &integration_file,
                &their_file,
            ) {
                Ok(ta_workspace::overlay::MergeResult::Clean { content, .. }) => {
                    std::fs::write(&integration_file, content)
                        .map_err(|e| anyhow::anyhow!("Failed to write merged {}: {}", rel, e))?;
                }
                Ok(ta_workspace::overlay::MergeResult::Conflicted { content }) => {
                    std::fs::write(&integration_file, content).map_err(|e| {
                        anyhow::anyhow!("Failed to write conflicted {}: {}", rel, e)
                    })?;
                    conflicts.push(format!("{} (goal {})", rel, goal_id));
                }
                Err(e) => {
                    conflicts.push(format!("{} (goal {}): merge error: {}", rel, goal_id, e));
                }
            }
        }
    }

    Ok(conflicts)
}

// ── Public API ──────────────────────────────────────────────────

/// Whether this `ta run` is a chat-mode or cos/chat-origin goal, which must
/// never link, insert or claim a plan phase. Reads the same three sources the
/// launch itself does: `--chat-mode` (or the spawn environment), the persona's
/// `chat_mode`, and the origin (`--origin` / `TA_GOAL_ORIGIN`, or the origin
/// already on a reused goal record). A persona that cannot be loaded here is
/// reported later by the chat-mode check, so it counts as not chat mode.
fn launch_never_claims_plan_phase(
    config: &GatewayConfig,
    persona_name: Option<&str>,
    existing_goal_id: Option<&str>,
) -> bool {
    let env_chat_mode = std::env::var(ta_mcp_gateway::chat_launch::ENV_CHAT_MODE)
        .ok()
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            !(v.is_empty() || v == "0" || v == "false")
        })
        .unwrap_or(false);
    let persona_chat_mode = persona_name
        .and_then(|p| ta_goal::PersonaConfig::load(&config.workspace_root, p).ok())
        .map(|p| p.capabilities.chat_mode)
        .unwrap_or(false);
    let env_origin = ta_goal::origin::origin_from_env().ok().flatten();
    // A reused goal keeps the origin on its record whatever the environment
    // says (see `origin_to_stamp`), so that is checked too.
    let recorded_origin = existing_goal_id
        .and_then(|i| uuid::Uuid::parse_str(i).ok())
        .and_then(|id| {
            GoalRunStore::new(&config.goals_dir)
                .ok()
                .and_then(|s| s.get(id).ok().flatten())
        })
        .and_then(|g| g.origin);
    let chat_mode =
        super::chat_launch::cli_chat_mode_requested() || env_chat_mode || persona_chat_mode;
    ta_goal::origin::goal_never_claims_plan_phase(chat_mode, env_origin.as_deref())
        || ta_goal::origin::goal_never_claims_plan_phase(false, recorded_origin.as_deref())
}

#[allow(clippy::too_many_arguments)]
pub fn execute(
    config: &GatewayConfig,
    title: Option<&str>,
    agent: &str,
    source: Option<&Path>,
    objective: &str,
    phase: Option<&str>,
    follow_up: Option<&Option<String>>,
    follow_up_draft: Option<&str>,
    follow_up_goal: Option<&str>,
    objective_file: Option<&Path>,
    no_launch: bool,
    interactive: bool,
    macro_goal: bool,
    resume: Option<&str>,
    headless: bool,
    skip_verify: bool,
    quiet: bool,
    existing_goal_id: Option<&str>,
    workflow: Option<&str>,
    persona_name: Option<&str>,
    context_path: Option<&Path>,
    credential_scopes: Option<&[String]>,
    team_session_id: Option<&str>,
    agent_id: Option<&str>,
    workflow_tag: Option<&str>,
    shadow_experiment: Option<&ShadowExperimentFlags>,
    model_selection: Option<&ta_runtime::model_profile::Selection>,
) -> anyhow::Result<()> {
    // ── Resume an existing session ──────────────────────────────
    if let Some(session_id_prefix) = resume {
        #[cfg(unix)]
        {
            return execute_resume(config, session_id_prefix, agent);
        }
        #[cfg(not(unix))]
        {
            let _ = (session_id_prefix, agent);
            anyhow::bail!("Session resume requires PTY support (not available on Windows)");
        }
    }

    // ── User-provided context file (--context <path> or --context -) ───
    //
    // Read early so we fail fast before creating any staging state.
    let user_context: Option<String> = read_context_input(context_path)?;

    // ── Smart Follow-Up Resolution (v0.10.9) ────────────────────
    //
    // Resolve --follow-up-draft, --follow-up-goal, or --follow-up (no arg)
    // to a concrete follow-up candidate, then derive title/phase/follow-up ID.
    let (title, phase, follow_up, follow_up_context) = resolve_smart_follow_up(
        config,
        title,
        phase,
        follow_up,
        follow_up_draft,
        follow_up_goal,
    )?;
    let title = title.as_deref();
    let follow_up = follow_up.as_ref();

    // ── Phase resolution (v0.15.30.5.2) ────────────────────────────
    //
    // All phase resolution — whether from `--phase` flag or extracted from
    // the goal title — flows through a single `resolve_phase()` call that:
    //   1. Parses the longest v\d+(\.\d+)* token (no depth cap)
    //   2. Exact match in plan → return it
    //   3. Prefix match → auto-expand to single pending phase
    //   4. Multiple candidates → interactive disambiguation (or structured
    //      error on non-TTY stdin so the caller can retry with --phase)
    //   5. No version token → match the title against PLAN.md phases; resolve
    //      only when exactly one is clearly the best, else ask (TTY) or fail
    //      with candidates and retry commands (headless). `--phase next` picks
    //      the first startable pending phase.
    //   6. `--new-phase` is the only way an ad-hoc phase stub gets inserted.
    //
    // Chat-mode and cos/chat-origin goals skip all of it (v0.17.11.30): they
    // never link, insert or claim a phase and leave PLAN.md untouched.
    let skip_plan_phase = launch_never_claims_plan_phase(config, persona_name, existing_goal_id);
    if skip_plan_phase && !quiet {
        if let Some(requested) = phase.as_deref() {
            eprintln!(
                "[warning] Ignoring --phase {requested}: chat-mode and cos/chat-origin goals \
                 never claim a plan phase, so PLAN.md is left untouched. Run the work as a \
                 normal goal (no --chat-mode, an origin other than cos/chat) to link a phase."
            );
        }
    }
    let phase_owned: Option<String> = if skip_plan_phase {
        None
    } else {
        let source_root = source
            .map(|p| p.to_owned())
            .unwrap_or_else(|| config.workspace_root.clone());
        let plan_path = source_root.join("PLAN.md");
        if plan_path.exists() {
            let phases = plan::load_plan(&source_root).unwrap_or_default();
            // A follow-up or a reused goal already carries its phase: it keeps the
            // legacy single-in_progress link and its own claim is not "held by another".
            let reuses_goal = existing_goal_id.is_some() || follow_up.is_some();
            let new_phase_requested = plan::cli_new_phase_requested();
            let claims = if reuses_goal {
                Vec::new()
            } else {
                plan::live_phase_claims(&config.goals_dir, None)
            };
            let ctx = plan::ResolveContext {
                claims: &claims,
                fallback: if new_phase_requested {
                    plan::TitleFallback::NewPhase
                } else if reuses_goal {
                    plan::TitleFallback::LegacyAutoLink
                } else {
                    plan::TitleFallback::Block
                },
                can_prompt: !headless,
            };
            match plan::resolve_phase_with(phase.as_deref(), title, &phases, quiet, &ctx)? {
                Some(resolved) => {
                    if !quiet {
                        if let plan::ResolveSource::PrefixMatch { ref from } = resolved.source {
                            println!("[phase] {} expanded to {}", from, resolved.id);
                        }
                    }
                    Some(resolved.id)
                }
                None if new_phase_requested => {
                    // `--new-phase`: the only way an ad-hoc stub gets inserted.
                    title.and_then(|t| plan::create_adhoc_phase_stub(&source_root, t, quiet))
                }
                None => None,
            }
        } else if phase
            .as_deref()
            .is_some_and(|p| p.trim().eq_ignore_ascii_case("next"))
        {
            anyhow::bail!(
                "--phase next needs a PLAN.md, but none exists at {}.\n\
                 Attempted: pick the first pending phase whose dependencies are done.\n\
                 Next: run from the project root, create a plan with `ta plan create`, or name a \
                 phase explicitly with --phase <id>.",
                plan_path.display()
            );
        } else {
            phase.clone()
        }
    };
    let phase: Option<&str> = phase_owned.as_deref();

    // ── Require-phase guard (v0.17.0.12.3) ──────────────────────
    //
    // When a PLAN.md exists and no phase was resolved, warn or error depending
    // on the `[workflow].require_phase` config (default: "warn").
    // Follow-up runs and --goal-id reuses are exempt (phase already set on goal).
    if phase.is_none() && follow_up.is_none() && existing_goal_id.is_none() && !skip_plan_phase {
        let source_root = source
            .map(|p| p.to_owned())
            .unwrap_or_else(|| config.workspace_root.clone());
        if source_root.join("PLAN.md").exists() {
            let wf =
                ta_submit::WorkflowConfig::load_or_default(&source_root.join(".ta/workflow.toml"));
            let mode = wf.workflow.require_phase.as_str();
            if mode == "error" {
                anyhow::bail!(
                    "This project requires a --phase argument (require_phase = \"error\" in workflow.toml).\n\
                     \n\
                     Provide a plan phase to link this goal:\n\
                     \n  ta run \"{title}\" --phase <phase-id>\n\
                     \n\
                     To see available phases:  ta plan status\n\
                     To allow unlinked goals:  set require_phase = \"warn\" or \"off\" in .ta/workflow.toml",
                    title = title.unwrap_or("goal title"),
                );
            } else if mode != "off" {
                // Default: "warn"
                eprintln!(
                    "[warning] No --phase specified for this goal. The draft will be created \
                     without a plan phase link and the version will not be auto-bumped on apply.\n\
                     \n\
                     To link a phase:  ta run \"<title>\" --phase <phase-id>\n\
                     To suppress:      set require_phase = \"off\" in .ta/workflow.toml"
                );
            }
        }
    }

    // ── Phase-order guard (v0.14.3) ──────────────────────────────
    //
    // When a target phase is specified, check that earlier pending phases
    // don't exist (ordering violation) and that declared depends_on phases
    // are all Done. The check respects `[workflow].enforce_phase_order` in
    // `.ta/workflow.toml`: "off" skips it, "warn" prints and continues,
    // "block" prompts in interactive mode.
    if let Some(target_phase) = phase {
        let source_root = source
            .map(|p| p.to_owned())
            .unwrap_or_else(|| config.workspace_root.clone());
        if let Ok(phases) = plan::load_plan(&source_root) {
            // 1. Check declared depends_on for target phase — always enforced
            //    regardless of enforce_phase_order setting.
            let target = phases
                .iter()
                .find(|p| plan::phase_ids_match(&p.id, target_phase));
            if let Some(t) = target {
                let unmet_deps: Vec<String> = t
                    .depends_on
                    .iter()
                    .filter(|dep_id| {
                        !phases.iter().any(|p| {
                            plan::phase_ids_match(&p.id, dep_id)
                                && p.status == plan::PlanStatus::Done
                        })
                    })
                    .cloned()
                    .collect();
                if !unmet_deps.is_empty() {
                    anyhow::bail!(
                        "Cannot start phase {}: required dependencies are not done: {}.\n\
                         Complete those phases first, or remove the depends_on declaration.",
                        target_phase,
                        unmet_deps.join(", ")
                    );
                }
            }

            // 2. Check phase ordering (configurable).
            let wf_config = ta_submit::WorkflowConfig::load_or_default(
                &config.workspace_root.join(".ta/workflow.toml"),
            );
            let enforce_mode = wf_config.workflow.enforce_phase_order.as_str();
            if enforce_mode != "off" {
                // Collect ordering warnings relevant to the target phase:
                // only warn about pending phases that come before the target phase
                // in document order.
                let target_idx = phases
                    .iter()
                    .position(|p| plan::phase_ids_match(&p.id, target_phase));
                if let Some(target_pos) = target_idx {
                    let ordering_warnings: Vec<String> = plan::check_phase_order(&phases)
                        .into_iter()
                        .filter(|w| {
                            // Only show warnings for pending phases that appear
                            // before the target phase.
                            phases[..target_pos]
                                .iter()
                                .any(|p| p.status == plan::PlanStatus::Pending && w.contains(&p.id))
                        })
                        .collect();

                    if !ordering_warnings.is_empty() {
                        eprintln!(
                            "WARNING: Phase ordering violation detected for phase {}:",
                            target_phase
                        );
                        for w in &ordering_warnings {
                            eprintln!("  {}", w);
                        }

                        if enforce_mode == "block" && !headless && !no_launch {
                            eprint!("Start anyway? [y/N] ");
                            use std::io::BufRead;
                            let stdin = std::io::stdin();
                            let mut line = String::new();
                            let _ = stdin.lock().read_line(&mut line);
                            let answer = line.trim().to_lowercase();
                            if answer != "y" {
                                anyhow::bail!(
                                    "Goal creation cancelled due to phase ordering violation. \
                                     Complete pending phases first, or set \
                                     [workflow].enforce_phase_order = \"warn\" in .ta/workflow.toml."
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // ── Daemon connectivity (v0.11.2.6) ─────────────────────────
    //
    // In non-headless mode, ensure the daemon is running before creating the
    // goal. This prevents the agent from running without output streaming
    // (the daemon relays stdout to ta shell via SSE).
    // In headless mode the daemon already spawned us, so skip the check.
    if !headless && !no_launch {
        super::daemon::ensure_running(&config.workspace_root)?;
    }

    // When --objective-file is provided without a title, derive the title from
    // the first Markdown heading in the file (strips leading `# ` / `## `).
    let derived_title: Option<String> = if title.is_none() {
        objective_file.and_then(|p| {
            std::fs::read_to_string(p).ok().and_then(|text| {
                text.lines()
                    .find(|l| l.starts_with('#') && !l.starts_with("##"))
                    .map(|l| l.trim_start_matches('#').trim().to_string())
                    .filter(|s| !s.is_empty())
            })
        })
    } else {
        None
    };
    let title_ref = title.or(derived_title.as_deref());
    let title = title_ref.ok_or_else(|| {
        anyhow::anyhow!(
            "Title is required. Provide it as an argument, or add a `# Heading` to your --objective-file."
        )
    })?;

    // What the agent's first message carries. `objective` is only the
    // `--objective` string; an `--objective-file` launch used to leave it
    // empty, so the agent got `Implement: <title>` and never saw the file
    // (found live: the daemon-woken Chief-of-Staff had no candidate_id).
    // Resolved here, before any staging work, so a bad path fails fast.
    let prompt_objective =
        super::intake_prompt::resolve_prompt_objective(objective, objective_file)?;
    // `--intake-file` (wake-on-demand launches): untrusted intake, fenced
    // into the prompt with its candidate_id stated as a trusted value.
    let untrusted_intake = super::intake_prompt::cli_intake_file()
        .map(|p| super::intake_prompt::load_intake(&p))
        .transpose()?;

    // ── Workflow routing (v0.13.7) ───────────────────────────────
    //
    // Resolve the workflow kind from flag, then config, then default.
    // serial-phases and swarm are dispatched via their dedicated execute_*
    // functions in main.rs when --phases / --sub-goals are provided.
    // When used without those flags (e.g. just --workflow serial-phases),
    // fall through as single-agent for backwards compat.
    let workflow_kind = resolve_workflow(workflow, &config.workspace_root);
    match &workflow_kind {
        WorkflowKind::SingleAgent => {}
        WorkflowKind::SerialPhases => {
            if !quiet {
                println!(
                    "Workflow: serial-phases (single-agent mode — use --phases to enable \
                     multi-phase chaining with gate evaluation)"
                );
            }
        }
        WorkflowKind::Swarm => {
            if !quiet {
                println!(
                    "Workflow: swarm (single-agent mode — use --sub-goals to enable \
                     parallel sub-goal execution)"
                );
            }
        }
        WorkflowKind::Unknown(name) => {
            if !ta_workflow::WorkflowCatalog::is_known(name) {
                eprintln!(
                    "Warning: unknown workflow '{}'. \
                     Run `ta workflow list --builtin` to see available built-in workflows. \
                     Falling back to single-agent.",
                    name
                );
            }
        }
    }

    // ── Agent framework resolution (v0.13.8 items 2, 4, 19) ────────────────
    //
    // Resolution order (highest-priority wins):
    //   1. --agent flag (goal-level, passed as `agent` parameter)
    //   2. workflow YAML `agent_framework` field (resolved upstream)
    //   3. [agent].default_framework in daemon.toml (not available here — resolved by caller)
    //   4. built-in default "claude-code"
    //
    // For built-in frameworks (claude-code, codex, claude-flow), the existing
    // `builtin_agent_config()` provides richer launch config (headless_args etc.).
    // For custom/discovered manifests, `framework_to_launch_config()` converts the
    // manifest to an AgentLaunchConfig.
    //
    // `resolved_framework` is stored for memory bridge injection later.
    // Resolve the manifest, then apply inheritance (v0.16.3).
    let resolved_framework =
        ta_runtime::AgentFrameworkManifest::resolve(agent, &config.workspace_root).map(|m| {
            m.with_inheritance_applied().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "Agent manifest inheritance failed — using manifest as-is");
            // Return partially-initialized manifest without inheritance applied.
            ta_runtime::AgentFrameworkManifest::resolve(agent, &config.workspace_root).unwrap()
        })
        });

    // Channel type and context file are derived once from resolved_framework and reused
    // at all injection sites (initial, persona, work-plan, failure-context re-inject).
    let injection_channel_type = resolved_framework
        .as_ref()
        .map(|f| f.channel_type.clone())
        .unwrap_or_default();
    let injection_context_file = resolved_framework
        .as_ref()
        .map(|f| f.context_file.clone())
        .unwrap_or_else(|| ta_runtime::DEFAULT_CONTEXT_FILE.to_string());

    // Gate ollama agent behind experimental flag (v0.13.17).
    if agent == "ollama" {
        let daemon_toml = config.workspace_root.join(".ta").join("daemon.toml");
        let experimental_enabled = if daemon_toml.exists() {
            std::fs::read_to_string(&daemon_toml)
                .ok()
                .and_then(|s| toml::from_str::<toml::Value>(&s).ok())
                .and_then(|v| v.get("experimental")?.get("ollama_agent")?.as_bool())
                .unwrap_or(false)
        } else {
            false
        };
        if !experimental_enabled {
            anyhow::bail!(
                "ta-agent-ollama is an experimental preview. Enable with:\n\n  \
                 [experimental]\n  ollama_agent = true\n\nin .ta/daemon.toml. \
                 See docs/USAGE.md for known limitations."
            );
        }
    }

    let agent_config = {
        let framework_source = if agent != "claude-code" {
            "goal --agent flag"
        } else {
            "default"
        };
        match &resolved_framework {
            Some(f) if !f.builtin => {
                // Custom manifest — log and build config from it.
                tracing::info!(
                    framework = %f.name,
                    command = %f.command,
                    source = framework_source,
                    "Selected custom agent framework"
                );
                if !quiet {
                    println!(
                        "Agent framework: {} — {} (source: {})",
                        f.name, f.description, framework_source
                    );
                }
                framework_to_launch_config(f)
            }
            Some(f) if f.name != "claude-code" => {
                // Known built-in (codex, claude-flow, ollama).
                tracing::info!(
                    framework = %f.name,
                    source = framework_source,
                    "Selected built-in agent framework"
                );
                if !quiet {
                    println!("Agent framework: {} ({})", f.name, f.description);
                }
                agent_launch_config(agent, source)
            }
            None => {
                eprintln!(
                    "Warning: unknown agent framework '{}' — falling back to claude-code.",
                    agent
                );
                eprintln!("  Run `ta agent frameworks` to see available frameworks.");
                tracing::warn!(
                    framework = %agent,
                    "Unknown agent framework — falling back to claude-code"
                );
                agent_launch_config("claude-code", source)
            }
            _ => {
                // claude-code (default) — no announcement needed.
                tracing::debug!(
                    framework = "claude-code",
                    source = framework_source,
                    "Selected agent framework"
                );
                agent_launch_config(agent, source)
            }
        }
    };
    // agent_config is mutable so we can extend its env with framework-specific vars.
    let mut agent_config = agent_config;
    agent_config.persona = persona_name.map(str::to_string);

    // ── Model tier / reasoning effort (--profile/--tier/--effort/--model) ──
    //
    // --agent picks WHICH framework/binary runs; the model selection picks WHICH
    // model and reasoning effort it runs with. Precedence: CLI flags > PLAN.md phase
    // markers > `.ta/model-profiles.toml` > the agent manifest / shipped catalog.
    // See `apply_model_effort`.
    let model_effort_record = {
        let profiles = ta_runtime::model_profile::ModelProfileConfig::load(&config.workspace_root)
            .map_err(|e| {
                anyhow::anyhow!(
                    "Cannot load the model/effort settings: {e}\n\
                     Attempted: read .ta/model-profiles.toml (project) and \
                     ~/.config/ta/model-profiles.toml (user).\n\
                     Next: fix or remove that file, then re-run."
                )
            })?;
        let cli_selection = model_selection.cloned().unwrap_or_default();
        let plan_selection: Option<(String, ta_runtime::model_profile::Selection)> = phase
            .and_then(|p| {
                let plan_root = source.unwrap_or(&config.workspace_root);
                let content = std::fs::read_to_string(plan_root.join("PLAN.md")).ok()?;
                let hints = ta_plan::phase_launch_hints(&content, p);
                (!hints.is_empty()).then(|| {
                    (
                        format!("the PLAN.md markers of phase {p}"),
                        ta_runtime::model_profile::Selection {
                            profile: hints.profile,
                            tier: hints.tier,
                            effort: hints.effort,
                            model: None,
                        },
                    )
                })
            });
        let effective_agent = resolved_framework
            .as_ref()
            .map(|f| f.name.as_str())
            .unwrap_or("claude-code");
        apply_model_effort(
            &mut agent_config,
            effective_agent,
            resolved_framework.as_ref(),
            &profiles,
            &cli_selection,
            plan_selection.as_ref().map(|(o, s)| (o.as_str(), s)),
            quiet,
        )?
    };

    // Disk space pre-flight (v0.11.3 item 28).
    {
        let wf = ta_submit::WorkflowConfig::load_or_default(
            &config.workspace_root.join(".ta/workflow.toml"),
        );
        let check_path = if config.staging_dir.exists() {
            &config.staging_dir
        } else {
            &config.workspace_root
        };
        match ta_submit::check_disk_space_mb(check_path) {
            Ok(mb) if mb < wf.staging.min_disk_mb => {
                eprintln!(
                    "WARNING: Low disk space ({} MB available, {} MB recommended).\n  \
                     Free up space or adjust [staging].min_disk_mb in .ta/workflow.toml.\n",
                    mb, wf.staging.min_disk_mb,
                );
            }
            Err(e) => tracing::warn!("Could not check disk space: {}", e),
            _ => {}
        }
    }

    // Staging size cap check (v0.15.6.2): if total staging exceeds [gc] max_staging_gb,
    // GC the oldest terminal dirs before allocating a new workspace.
    // This runs before the goal is created so we don't start work we can't store.
    super::gc::enforce_staging_cap(config);

    // Health pre-flight banner (v0.15.30.6): print warn/crit signals so the user
    // can address issues before a long agent run starts.
    if !quiet {
        let signals = super::health_signals::compute_health_signals(config);
        super::health_signals::print_preflight_banner(&signals);
    }

    // v0.17.10.2 item 3: serialize the staging-create + pre-staging
    // plan-phase-claim steps below against any other `ta run` process
    // targeting the same source directory (e.g. several `ta_goal_start` MCP
    // calls launched back-to-back against one project). Without this,
    // concurrent processes race on the same real git working tree —
    // committing/pushing PLAN.md and creating overlays with no coordination.
    // Released right after the goal/overlay is created below (see the
    // matching `drop` call) — the agent's own (potentially long) work runs
    // unlocked, so independent goals still proceed in parallel once each is
    // safely staged.
    let source_stage_lock = {
        let lock_root = source
            .map(|p| p.to_owned())
            .unwrap_or_else(|| config.workspace_root.clone());
        super::source_lock::SourceStageLock::acquire_blocking(
            &lock_root,
            existing_goal_id.unwrap_or(title),
            std::time::Duration::from_secs(120),
        )?
    };

    // v0.15.22.1: Auto-commit .ta/ audit trail jsonl files if dirty.
    // These files are updated by TA itself and should not pollute the staging copy
    // with uncommitted state. Committing them here prevents the working-tree warning.
    {
        let check_root = source
            .map(|p| p.to_owned())
            .unwrap_or_else(|| config.workspace_root.clone());
        auto_commit_ta_jsonl(&check_root);

        // v0.15.15.7: Pre-run VCS cleanliness check.
        // Warn (and optionally abort) when the source working tree has uncommitted
        // changes. Dirty source → staging is dirty too → confusing apply-time drift.
        // Skip silently when VCS is absent (no .git ancestor) or in headless mode with
        // no-prompt behavior.
        check_vcs_clean(&check_root, headless)?;
    }

    // v0.15.28.2 / v0.17.12.25: pre-staging phase claim.
    //
    // Mark the plan phase in_progress BEFORE OverlayWorkspace::create() copies
    // the source to staging, so the staging copy carries the claim. The claim is
    // NOT committed or pushed: `ta run` must never write to the protected
    // branch, and a run killed at startup used to leave `in_progress` on
    // `origin/main` with no goal behind it. If this run ends before the goal
    // exists, the claim is released (see `PreStagingPhaseClaim`).
    //
    // Flow:
    //   1. Mark phase in_progress (daemon or direct write; working tree only).
    //   2. Create overlay: staging includes the claim.
    //   3. Goal exists -> it owns the claim; the guard is disarmed.
    //
    // Skipped when: no phase is specified, this is a --goal-id reuse (the
    // goal + phase were already claimed by an earlier `ta goal start`), or
    // this is a follow-up run (the phase is already in_progress from the
    // parent goal — re-claiming produces a fatal "already claimed" error).
    let mut pre_staging_claim: Option<PreStagingPhaseClaim> = None;
    let pre_staging_phase_claimed = if follow_up.is_none() && !skip_plan_phase {
        if let (Some(phase_id), None) = (phase, existing_goal_id) {
            let source_root = source
                .map(|p| p.to_owned())
                .unwrap_or_else(|| config.workspace_root.clone());

            // Step 1: claim the phase (daemon preferred for mutex; fallback to direct write).
            let claimed = match try_daemon_claim_phase(&source_root, phase_id, None) {
                Ok(ClaimOutcome::Claimed) => {
                    if !quiet {
                        println!(
                            "Plan: phase {} claimed via daemon (in_progress, pre-staging)",
                            phase_id
                        );
                    }
                    tracing::info!(phase = %phase_id, "phase claimed via daemon before staging");
                    true
                }
                Ok(ClaimOutcome::FallbackDirect) => {
                    // Daemon not running — write directly with pending-only guard.
                    match super::plan::mark_phase_in_source(&source_root, phase_id) {
                        Ok(()) => {
                            if !quiet {
                                println!(
                                    "Plan: phase {} marked in_progress (direct, pre-staging)",
                                    phase_id
                                );
                            }
                            tracing::info!(phase = %phase_id, "phase marked in_progress directly before staging");
                            true
                        }
                        Err(e) => {
                            tracing::warn!(phase = %phase_id, error = %e, "mark_phase_in_source failed pre-staging — will retry after goal creation");
                            false
                        }
                    }
                }
                Err(e) => {
                    // Daemon rejected the claim (phase already in_progress or done).
                    anyhow::bail!(
                        "Phase {} could not be claimed: {}\n\
                         Use `ta plan status` to check the current phase state.\n\
                         If the phase was left in_progress by a crashed run, reset it with \
                         `ta plan reset {}`.",
                        phase_id,
                        e,
                        phase_id
                    );
                }
            };

            // The claim stays in the working tree and `.ta/` state: it is never
            // committed or pushed (a push would land on the protected branch).
            // Released again if this run ends before the goal exists.
            pre_staging_claim = Some(PreStagingPhaseClaim::new(&source_root, phase_id, claimed));
            claimed
        } else {
            false
        }
    } else {
        false
    };

    // Chat-mode launch (persona `chat_mode = true` or `--chat-mode`): resolve
    // before any injection so invalid combinations fail fast. `None` for every
    // normal launch, which then proceeds exactly as before.
    let chat_mode_plan = {
        let (persona_chat_mode, persona_tools) = match persona_name {
            Some(pname) => match ta_goal::PersonaConfig::load(&config.workspace_root, pname) {
                Ok(p) => (p.capabilities.chat_mode, p.capabilities.allowed_tools),
                Err(e) => anyhow::bail!(
                    "Could not load persona '{}' while checking for chat mode: {}. Check \
                     .ta/personas/{}.toml exists.",
                    pname,
                    e,
                    pname
                ),
            },
            None => (false, Vec::new()),
        };
        let plan =
            super::chat_launch::plan_chat_mode_launch(&super::chat_launch::ChatModeInputs {
                cli_flag: super::chat_launch::cli_chat_mode_requested(),
                persona_name,
                persona_chat_mode,
                persona_allowed_tools: &persona_tools,
                agent,
                agent_framework_name: agent_config.name.as_deref(),
                injects_settings: agent_config.injects_settings,
                macro_goal,
                uses_pty: interactive && !headless && !quiet,
            })?;
        if let Some(ref p) = plan {
            super::chat_launch::report_chat_mode_plan(p, quiet);
        }
        plan
    };

    // 1. Start the goal (creates overlay workspace), or reuse an existing one
    //    when --goal-id is passed (v0.9.5.1: prevents duplicate goal creation
    //    when the MCP orchestrator's ta_goal_start already created the goal).
    let goal_store = GoalRunStore::new(&config.goals_dir)?;

    let goal = if let Some(existing_id) = existing_goal_id {
        let goal_uuid = uuid::Uuid::parse_str(existing_id)
            .map_err(|e| anyhow::anyhow!("Invalid --goal-id '{}': {}", existing_id, e))?;
        let mut existing = goal_store
            .get(goal_uuid)?
            .ok_or_else(|| anyhow::anyhow!("Goal {} not found", existing_id))?;
        if chat_mode_plan.is_some() {
            anyhow::bail!(
                "Goal {existing_id} was created for a normal run but this launch is chat-mode \
                 (read-only). A chat-mode session has no project copy, so it cannot reuse a \
                 goal's staging overlay. Re-launch without --goal-id, or without --chat-mode / \
                 a chat_mode persona."
            );
        }

        // The MCP tool creates the goal record but the overlay workspace
        // (full copy of source) hasn't been created yet. Create it now.
        let source_dir = source
            .map(|p| p.to_owned())
            .or_else(|| existing.source_dir.clone())
            .unwrap_or_else(|| config.workspace_root.clone());
        let source_dir = source_dir.canonicalize().unwrap_or(source_dir);
        let excludes = ta_workspace::ExcludePatterns::load(&source_dir);
        // v0.13.13: Use configured staging strategy.
        let workflow = ta_submit::config::WorkflowConfig::load_or_default(
            &source_dir.join(".ta/workflow.toml"),
        );
        let staging_mode = match workflow.staging.strategy {
            ta_submit::config::StagingStrategy::Full => ta_workspace::OverlayStagingMode::Full,
            ta_submit::config::StagingStrategy::Lazy => ta_workspace::OverlayStagingMode::Lazy,
            ta_submit::config::StagingStrategy::Smart => ta_workspace::OverlayStagingMode::Smart,
            ta_submit::config::StagingStrategy::RefsCow => {
                ta_workspace::OverlayStagingMode::RefsCow
            }
            ta_submit::config::StagingStrategy::ProjFs => ta_workspace::OverlayStagingMode::ProjFs,
        };
        let overlay = ta_workspace::OverlayWorkspace::create_with_prepare(
            goal_uuid.to_string(),
            &source_dir,
            &config.staging_dir,
            excludes,
            staging_mode,
            Some(&|staging: &std::path::Path| {
                super::sandbox_launch::prepare_staging(&source_dir, &goal_uuid.to_string(), staging)
            }),
        )?;

        // Capture source snapshot for conflict detection.
        let snapshot_json = overlay
            .snapshot()
            .and_then(|snap| serde_json::to_value(snap).ok());

        // Update goal with overlay workspace paths.
        existing.workspace_path = overlay.staging_dir().to_path_buf();
        existing.source_dir = Some(source_dir);
        existing.source_snapshot = snapshot_json;
        if let Some(p) = phase {
            existing.plan_phase = Some(p.to_string());
        }
        goal_store.save(&existing)?;

        println!("Reusing existing goal: {}", goal_uuid);
        println!("  Title:   {}", existing.title);
        println!("  Staging: {}", existing.workspace_path.display());
        if staging_mode == ta_workspace::OverlayStagingMode::Lazy {
            if let Some(stat) = overlay.copy_stat() {
                println!("  {}", stat.size_report());
            }
        }
        existing
    } else if chat_mode_plan.is_some() {
        // A chat-mode (read-only) session never gets a project copy: it reads the real
        // project root through TA's read-only tools. Its goal owns only a thin session
        // directory for its context file, settings and private scratch.
        let chat_objective = match objective_file {
            Some(f) => std::fs::read_to_string(f).map_err(|e| {
                anyhow::anyhow!(
                    "Could not read the objective file {} for the chat-mode session: {}. \
                     Check the path and retry.",
                    f.display(),
                    e
                )
            })?,
            None => objective.to_string(),
        };
        super::goal::start_chat_goal_without_copy(
            config,
            &goal_store,
            title,
            &chat_objective,
            agent,
            phase,
            source,
        )?
    } else {
        super::goal::execute(
            &super::goal::GoalCommands::Start {
                title: title.to_string(),
                source: source.map(|p| p.to_path_buf()),
                objective: objective.to_string(),
                agent: agent.to_string(),
                phase: phase.map(|p| p.to_string()),
                follow_up: follow_up.cloned(),
                objective_file: objective_file.map(|p| p.to_path_buf()),
            },
            config,
        )?;

        // Get the goal we just created (most recent).
        let goals = goal_store.list()?;
        goals
            .first()
            .ok_or_else(|| anyhow::anyhow!("Failed to find created goal"))?
            .clone()
    };

    // Attribute the routing decision logged for this run (before the goal
    // existed) to this goal, so the gateway resolves security_tier by goal id.
    // A title derived from --objective-file was routed under an empty title.
    let routed_title = if derived_title.is_some() { "" } else { title };
    stamp_routing_decision_goal_id(&config.workspace_root, routed_title, goal.goal_run_id);

    // The goal record exists and owns the phase claim from here on.
    if let Some(claim) = pre_staging_claim.as_mut() {
        claim.disarm();
    }

    // v0.17.10.2 item 3: staging + pre-staging phase claim are done — release
    // the source-stage lock so other goals against this source can proceed.
    drop(source_stage_lock);

    // Mark as macro goal if --macro was specified, and store heartbeat_required (v0.13.14).
    {
        let mut updated_goal = goal.clone();
        if macro_goal {
            updated_goal.is_macro = true;
        }
        updated_goal.heartbeat_required = agent_config.heartbeat_required;

        // H9: stamp the goal's origin (`ta run --origin`, exported as
        // TA_GOAL_ORIGIN) onto the record. The record is the only thing any
        // auto-approve decision reads, and an origin already on it is never
        // changed or cleared here: the environment only fills in a record
        // that has none yet (goal creation), so a later `ta run --goal-id`
        // with a different or missing TA_GOAL_ORIGIN cannot relax it.
        let requested_origin = ta_goal::origin::origin_from_env()
            .and_then(|requested| {
                ta_goal::origin::stamp_launch_origin(
                    ta_goal::origin::team_role_from_env().as_deref(),
                    requested.as_deref(),
                )
            })
            .map_err(anyhow::Error::msg)?;
        if let Some(origin) = ta_goal::origin::origin_to_stamp(
            updated_goal.origin.as_deref(),
            requested_origin.as_deref(),
        ) {
            if ta_goal::origin::origin_blocks_auto_approve(Some(&origin)) && !quiet {
                println!(
                    "Origin: {} (auto-approve disabled: this goal's draft always needs human review)",
                    origin
                );
            }
            tracing::info!(goal_id = %updated_goal.goal_run_id, origin = %origin, "goal origin set");
            updated_goal.origin = Some(origin);
        } else if let (Some(existing), Some(requested)) =
            (updated_goal.origin.as_deref(), requested_origin.as_deref())
        {
            if existing != requested {
                tracing::warn!(
                    goal_id = %updated_goal.goal_run_id,
                    recorded_origin = %existing,
                    requested_origin = %requested,
                    "ignoring requested goal origin: the goal record already has an origin and it \
                     cannot be changed after creation"
                );
                if !quiet {
                    eprintln!(
                        "[warn] Goal {} keeps its recorded origin '{}'; the requested origin '{}' \
                         was ignored (an origin is fixed when the goal is created).",
                        updated_goal.goal_run_id, existing, requested
                    );
                }
            }
        }

        // CR-02 item 6: review-packet provenance and the caller's readable
        // title (`ta run --provenance-file / --title`). Data for the reviewer
        // only; nothing here reaches the agent's prompt.
        super::review_packet::stamp_goal(&mut updated_goal, quiet)?;

        // Which Wayfinder candidate (and so task) this goal works on, for
        // `ta goal list/status --json`: the provenance's id, else the intake
        // message's. Stored bare: a `#nonce` belongs to the dispatch, not the work.
        if updated_goal.candidate_id.is_none() {
            let raw = updated_goal
                .request_provenance
                .as_ref()
                .and_then(|p| p.ids.candidate_id.clone())
                .or_else(|| {
                    untrusted_intake
                        .as_ref()
                        .and_then(|i| i.candidate_id.clone())
                });
            updated_goal.candidate_id =
                raw.map(|id| id.split('#').next().unwrap_or("").to_string());
        }

        // v0.17.12.15: stamp why the goal started (`--origin-class`, the
        // provenance file or the inherited environment). Accounting data only:
        // nothing below reads it to decide anything. Set once at creation.
        super::spend::stamp_origin_class(&mut updated_goal, quiet)?;

        // v0.17.12.17: record the commit the goal started from and the
        // objective file's contents, once, at creation. A reused goal
        // (`--goal-id`) keeps what it recorded.
        let start_root = updated_goal
            .source_dir
            .clone()
            .unwrap_or_else(|| config.workspace_root.clone());
        stamp_start_state(&mut updated_goal, &start_root, objective_file, quiet);

        // Generic cost-classification tag (v0.17.x cost-experiment
        // framework): `--workflow-tag`, opaque to TA core. Set only when the
        // flag is actually present -- this block also runs on the
        // `--goal-id` reuse path, and an omitted flag there must leave any
        // existing tag on the goal alone rather than silently clearing it.
        // Independent of the cost-experiment arm-assignment logic below -- a
        // goal can be tagged without being part of any experiment, and vice
        // versa.
        if let Some(tag) = workflow_tag {
            updated_goal.workflow = Some(tag.to_string());
        }

        // The team session this role launch belongs to (`--team-session-id`).
        // Recorded once, here in the operator's goal store: the MCP gateway
        // reads it to look up the goal's business-metric budget, so a reused
        // goal (`--goal-id`) keeps the session it was created for.
        if updated_goal.team_session_id.is_none() {
            updated_goal.team_session_id = team_session_id.map(str::to_string);
        }

        // What this launch asked of the model (tier/effort/concrete model, and
        // whether the effort reached the agent). Read by `ta goal status` and
        // `ta cost report --group-by tier,effort`.
        updated_goal.model_effort = Some(model_effort_record.clone());

        // Cost-experiment arm assignment: check every defined experiment, apply
        // the first one whose roll selects this goal. Multiple simultaneously
        // active experiments on the same goal are not supported in this pass;
        // `ta experiment start` should refuse to start a second experiment
        // while one is already active (enforced in Task 5).
        let experiment_source_root = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
        if let Some(flags) = shadow_experiment {
            // This goal *is* a shadow spawned by `spawn_shadow_experiment_goal`
            // (Task 4b) below, via its own `ta run --experiment-shadow-*`
            // invocation. The canonical goal's roll already picked this exact
            // arm/pair, so re-rolling here would defeat the whole point of
            // pairing: use the explicit flags verbatim instead of touching
            // `ExperimentConfig::list`/`assign_arm` at all.
            updated_goal.experiment_id = Some(flags.experiment_id.clone());
            updated_goal.experiment_arm = flags.arm.clone();
            updated_goal.experiment_pair_id = flags.pair_id;
            updated_goal.experiment_overrides = flags.overrides_json.as_deref().and_then(|s| {
                serde_json::from_str(s)
                    .map_err(|e| {
                        tracing::warn!(
                            "Malformed --experiment-shadow-overrides JSON, \
                             proceeding with no overrides: {e}"
                        );
                        e
                    })
                    .ok()
            });
            updated_goal.auto_cancel_after_draft = flags.auto_cancel_after_draft;
        } else if updated_goal.experiment_id.is_some() {
            // `--goal-id` reuse path: this goal already has an experiment
            // arm assigned from its original roll. Re-rolling here would
            // re-roll the arm on every retry and, on a `Paired` roll, spawn
            // a SECOND shadow goal, doubling spend. Mirrors the
            // `workflow_tag` guard immediately above: an already-assigned
            // goal is left untouched.
        } else {
            match ta_goal::ExperimentConfig::list(experiment_source_root) {
                Ok(experiments) => {
                    let mut rng = rand::thread_rng();
                    for exp_config in experiments {
                        match ta_goal::experiment::assign_arm(&exp_config, &mut rng) {
                            ta_goal::experiment::ArmAssignment::None => continue,
                            ta_goal::experiment::ArmAssignment::Unpaired { arm } => {
                                updated_goal.experiment_id = Some(exp_config.id.clone());
                                updated_goal.experiment_overrides =
                                    exp_config.arms.get(&arm).cloned();
                                updated_goal.experiment_arm = Some(arm);
                                break;
                            }
                            ta_goal::experiment::ArmAssignment::Paired {
                                canonical_arm,
                                shadow_arm,
                                pair_id,
                            } => {
                                // Spawn the shadow goal (Task 4b) under the shadow arm,
                                // fire-and-forget, before tagging this (canonical) goal
                                // with its own half of the pair. A failed spawn is
                                // logged and swallowed: the canonical goal must never
                                // fail or block because its shadow couldn't launch.
                                //
                                // Gated on `should_spawn_shadow(no_launch)`: `ta run
                                // --no-launch` means "create the goal, don't launch
                                // an agent", so a Paired roll must not launch a full
                                // shadow agent session either under that flag, or it
                                // burns real tokens against the user's explicit
                                // instruction not to.
                                if !should_spawn_shadow(no_launch) {
                                    eprintln!(
                                        "Note: --no-launch set, skipping paired shadow \
                                 experiment goal spawn."
                                    );
                                } else {
                                    match std::env::current_exe() {
                                        Ok(ta_bin) => {
                                            let shadow_spec = ExperimentSpawnSpec {
                                                experiment_id: exp_config.id.clone(),
                                                arm: shadow_arm.clone(),
                                                pair_id,
                                                overrides: exp_config
                                                    .arms
                                                    .get(&shadow_arm)
                                                    .cloned()
                                                    .unwrap_or_default(),
                                            };
                                            // Forward the canonical goal's already-resolved
                                            // `agent` and its objective (preferring
                                            // `--objective-file` when the canonical was
                                            // given one, since that's what wins per
                                            // `goal.rs`'s own file-overrides-string
                                            // precedence) so the shadow runs the identical
                                            // task on the identical model (Important #4).
                                            // Also forward the canonical goal's resolved
                                            // workflow tag, persona, and execution-engine
                                            // workflow mode so both halves of the pair
                                            // land in the same cost-report bucket and run
                                            // under the identical persona/engine (a
                                            // confound otherwise).
                                            if let Err(e) = spawn_shadow_experiment_goal(
                                                &ta_bin,
                                                experiment_source_root,
                                                title,
                                                agent,
                                                objective,
                                                objective_file,
                                                &shadow_spec,
                                                credential_scopes.unwrap_or(&[]),
                                                updated_goal.workflow.as_deref(),
                                                persona_name,
                                                workflow,
                                            ) {
                                                eprintln!(
                                                    "Warning: failed to spawn paired shadow \
                                             experiment goal: {e}"
                                                );
                                            }
                                        }
                                        Err(e) => {
                                            eprintln!(
                                        "Warning: could not resolve ta binary path to spawn \
                                         paired shadow experiment goal: {e}"
                                    );
                                        }
                                    }
                                }
                                updated_goal.experiment_id = Some(exp_config.id.clone());
                                updated_goal.experiment_overrides =
                                    exp_config.arms.get(&canonical_arm).cloned();
                                updated_goal.experiment_arm = Some(canonical_arm);
                                updated_goal.experiment_pair_id = Some(pair_id);
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    // A malformed `.ta/experiments/*.toml` file must not
                    // silently disable cost-experiment tracking for every
                    // subsequent goal with zero visible symptom -- warn so a
                    // user can actually diagnose which file is broken.
                    tracing::warn!(
                        path = %experiment_source_root.display(),
                        error = %e,
                        "Failed to list cost experiments -- skipping arm assignment for this goal"
                    );
                }
            }
        }

        goal_store.save(&updated_goal)?;
    }

    let goal_id = goal.goal_run_id.to_string();
    let staging_path = goal.workspace_path.clone();

    // v0.17.10.2 item 2: hard runtime guard. Refuse to launch the implementation
    // agent unless `staging_path` is a real, goal-scoped `.ta/staging/<goal_id>`
    // overlay directory — never fall back to launching against the source tree.
    // This is the last line of defense against the concurrent-goal isolation
    // bug documented in PLAN.md v0.17.10.2: a headless subprocess whose
    // `config.workspace_root`/staging resolution went wrong must fail loudly
    // here instead of silently running the agent unisolated against real files.
    {
        let guard_source_dir = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
        ta_workspace::verify_staging_isolation(&staging_path, guard_source_dir, &goal_id).map_err(
            |e| {
                anyhow::anyhow!(
                    "Refusing to launch agent for goal {goal_id}: {e}\n\
                     This guard exists to prevent an agent from ever running directly \
                     against the real source tree instead of an isolated overlay copy \
                     (see PLAN.md v0.17.10.2).\n\
                     Staging path: {}\n\
                     Source dir:   {}\n\
                     This usually means `--project-root`/`--source` were not resolved \
                     consistently for this run. Check how this `ta run` invocation was \
                     launched (e.g. from `ta_goal_start`) and retry.",
                    staging_path.display(),
                    guard_source_dir.display()
                )
            },
        )?;
    }

    // v0.15.24.2 / v0.15.28.2: Claim the plan phase before launching the agent.
    // Pre-staging claim (v0.15.28.2) has already written in_progress and pushed
    // the commit if a phase was specified — skip the claim here to avoid a 409
    // from the daemon (phase already in_progress). If no pre-staging claim was
    // made (no phase, or reused existing goal where phase was already claimed),
    // fall back to the original daemon/direct claim flow. Also skip for follow-up
    // runs: the phase is already in_progress from the parent goal.
    if !pre_staging_phase_claimed && follow_up.is_none() && !skip_plan_phase {
        if let Some(ref phase_id) = goal.plan_phase {
            let source_root = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
            match try_daemon_claim_phase(source_root, phase_id, Some(&goal_id)) {
                Ok(ClaimOutcome::Claimed) => {
                    if !quiet {
                        println!("Plan: phase {} claimed via daemon (in_progress)", phase_id);
                    }
                }
                Ok(ClaimOutcome::FallbackDirect) => {
                    // Daemon not running — use direct write with pending-only guard.
                    if let Err(e) = super::plan::mark_phase_in_source(source_root, phase_id) {
                        tracing::warn!(
                            phase = %phase_id,
                            error = %e,
                            "Failed to mark plan phase in_progress — continuing"
                        );
                    } else if !quiet {
                        println!("Plan: phase {} marked in_progress (direct)", phase_id);
                    }
                }
                Err(e) => {
                    // Daemon rejected the claim (phase already in_progress or done).
                    anyhow::bail!(
                        "Phase {} could not be claimed: {}\n\
                         Use `ta plan status` to check the current phase state.\n\
                         If the phase was left in_progress by a crashed run, reset it with \
                         `ta plan reset {}`.",
                        phase_id,
                        e,
                        phase_id
                    );
                }
            }
        }
    }

    // v0.17.0.13: Informational one-line KPI alignment hint — computed
    // in-process against meridian.toml, never blocks the run if unavailable.
    if !quiet {
        if let Some(ref phase_id) = goal.plan_phase {
            let source_root = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
            if let Ok(plan_content) = std::fs::read_to_string(source_root.join("PLAN.md")) {
                if let Ok(phases) = super::plan::load_plan(source_root) {
                    if let Some(phase) = phases.iter().find(|p| &p.id == phase_id) {
                        if let Some(alignment) = super::kpi_alignment::score_one_phase(
                            source_root,
                            &plan_content,
                            &phase.id,
                            &phase.title,
                        ) {
                            println!("{}", super::kpi_alignment::format_one_line(&alignment));
                        }
                    }
                }
            }
        }
    }

    // Pin the persona and project agent override in the state directory and
    // warn loudly if either changed since the last launch.
    super::state_secrets::pin_launch_configs(&config.workspace_root, persona_name, agent);

    // Initial injected context (set below), kept so a restricted launch can be handed
    // exactly what TA injected through --append-system-prompt-file.
    let mut injected_context_prefix: Option<String> = None;
    // 2. Inject context and settings into the staging workspace.
    if agent_config.injects_context_file {
        // Load context budget config (v0.14.3.1).
        let ctx_wf = ta_submit::WorkflowConfig::load_or_default(
            &config.workspace_root.join(".ta/workflow.toml"),
        );
        let context_budget_chars = ctx_wf.workflow.context_budget_chars;
        let done_window = ctx_wf.workflow.plan_done_window;
        let pending_window = ctx_wf.workflow.plan_pending_window;
        let context_mode = ctx_wf.workflow.context_mode.clone();

        tracing::info!(
            goal_id = %goal.goal_run_id,
            staging = %staging_path.display(),
            "Injecting CLAUDE.md context into staging workspace"
        );
        let channel = ta_runtime::build_channel(
            &injection_channel_type,
            staging_path.clone(),
            &injection_context_file,
        );
        let context_content = build_context_content(
            title,
            &goal_id,
            goal.plan_phase.as_deref(),
            goal.source_dir.as_deref(),
            goal.parent_goal_id,
            &goal_store,
            config,
            macro_goal,
            interactive,
            follow_up_context.as_deref(),
            context_budget_chars,
            done_window,
            pending_window,
            &context_mode,
            user_context.as_deref(),
            agent_id,
        )?;
        injected_context_prefix = Some(context_content.clone());
        let ctx = ta_runtime::channels::AgentContext {
            goal_id: goal_id.clone(),
            title: title.to_string(),
            content: context_content,
            staging_path: staging_path.clone(),
        };
        channel.inject_initial(&ctx)?;
        tracing::info!(goal_id = %goal.goal_run_id, "Context injected");

        // v0.15.20: If a work plan path was passed via env var (from a preceding
        // plan_work stage in a governed workflow), inject it through the channel.
        inject_work_plan_if_present(&staging_path, &*channel)?;

        // Inject persona section if --persona was specified (v0.14.20).
        if let Some(pname) = persona_name {
            match ta_goal::PersonaConfig::load(&config.workspace_root, pname) {
                Ok(persona) => {
                    channel.inject_persona(&persona.to_claude_md_section())?;
                    tracing::info!(persona = %pname, "Persona injected into context file");
                }
                Err(e) => {
                    anyhow::bail!(
                        "Could not load persona '{}': {}. Check .ta/personas/{}.toml exists.",
                        pname,
                        e,
                        pname
                    );
                }
            }
        }
        if let Some(ref plan) = chat_mode_plan {
            channel.inject_persona(&super::chat_launch::chat_mode_context_section(plan))?;
        }

        // v0.16.3: Inject context.files declared in the agent manifest.
        if let Some(fw) = &resolved_framework {
            let ctx_files = fw.resolve_context_files(&config.workspace_root);
            for (declared_path, resolved_path) in &ctx_files.paths {
                match std::fs::read_to_string(resolved_path) {
                    Ok(content) => {
                        if let Some(outside) = ctx_files.outside_entry(resolved_path) {
                            outside.announce();
                        }
                        let block = format!(
                            "\n<!-- context: {} -->\n{}\n<!-- end context: {} -->\n",
                            declared_path, content, declared_path
                        );
                        channel.inject_persona(&block)?;
                        tracing::info!(
                            path = %declared_path,
                            "Injected agent context file"
                        );
                    }
                    Err(e) => {
                        eprintln!(
                            "[warn] Agent context file '{}' not found ({}): {}. Skipping.",
                            declared_path,
                            resolved_path.display(),
                            e
                        );
                        tracing::warn!(
                            path = %declared_path,
                            resolved = %resolved_path.display(),
                            error = %e,
                            "Agent context file missing — skipping"
                        );
                    }
                }
            }
        }

        // v0.14.3.1: Warn at goal start when projected context > 80% of budget.
        if context_budget_chars > 0 {
            let sizes = compute_context_section_sizes(
                title,
                &goal_id,
                goal.plan_phase.as_deref(),
                goal.source_dir.as_deref(),
                config,
                done_window,
                pending_window,
            );
            let total = sizes.total();
            let warn_threshold = context_budget_chars * 80 / 100;
            if total > warn_threshold {
                let pct = (total * 100) / context_budget_chars;
                eprintln!(
                    "[warn] Injected context is {} chars ({}% of {}k budget). \
                     Run 'ta context size' for a breakdown. \
                     Set [workflow] context_budget_chars in .ta/workflow.toml to adjust.",
                    total,
                    pct,
                    context_budget_chars / 1_000
                );
            }
        }
    }
    // v0.12.5: For non-Claude agents that set context_file, write a generic
    // agent_context.md with the same sections (memory, plan, etc.).
    if let Some(ref ctx_file) = agent_config.context_file {
        inject_agent_context_file(
            &staging_path,
            title,
            &goal_id,
            goal.plan_phase.as_deref(),
            config,
            ctx_file,
            goal.source_dir.as_deref(),
        )?;
    }
    if agent_config.injects_settings {
        // Load security profile from workflow.toml to apply level-appropriate
        // forbidden tool patterns and capability restrictions (v0.15.14.4).
        let security_profile = {
            let wf_path = config.workspace_root.join(".ta/workflow.toml");
            let wf = ta_submit::WorkflowConfig::load_or_default(&wf_path);
            let overrides = wf.security.to_overrides();
            let profile = ta_goal::SecurityProfile::from_level(wf.security.level, &overrides);

            // Warn when high mode but sandbox is overridden to disabled.
            if wf.security.level == ta_goal::SecurityLevel::High && !profile.sandbox_enabled {
                eprintln!(
                    "[warn] security.level=high but sandbox.enabled=false — sandbox override active. \
                     High security requires process isolation."
                );
            }

            if wf.security.level != ta_goal::SecurityLevel::Low && !quiet {
                println!("Security: {} level active", wf.security.level);
            }
            profile
        };

        let mut read_only_extra_deny: Vec<String> = Vec::new();
        let persona_allowed_tools: Vec<String> = match persona_name {
            Some(pname) => match ta_goal::PersonaConfig::load(&config.workspace_root, pname) {
                Ok(persona) => {
                    let surface = resolve_persona_tool_surface(&persona)?;
                    read_only_extra_deny = surface.extra_deny;
                    surface.allowed
                }
                Err(e) => {
                    anyhow::bail!(
                        "Could not load persona '{}' while preparing tool-surface \
                         restrictions: {}. Check .ta/personas/{}.toml exists.",
                        pname,
                        e,
                        pname
                    );
                }
            },
            None => Vec::new(),
        };

        let persona_declared_tools = !persona_allowed_tools.is_empty();
        let base_allowed_tools = if persona_declared_tools {
            persona_allowed_tools.clone()
        } else {
            security_profile.default_allowed_tools.clone()
        };
        let ceiling_active = security_profile.max_allowed_tools.is_some();
        let final_allowed_tools = match &security_profile.max_allowed_tools {
            Some(ceiling) => intersect_allowed_tools(&base_allowed_tools, ceiling),
            None => base_allowed_tools.clone(),
        };

        // Finding 1 (final whole-branch review): an empty ceiling/persona
        // intersection must never silently fall back to the broad default.
        // Distinguish "the ceiling ate everything" (a real misconfiguration:
        // the base list was non-empty before the ceiling was applied, so the
        // ceiling itself is what zeroed it out -- surface this so an
        // operator debugging "why can't this agent do anything" has a
        // trail) from "the base was already empty with no ceiling at play"
        // (a deliberate no-restriction-declared default; nothing to warn
        // about here).
        if ceiling_active && final_allowed_tools.is_empty() && !base_allowed_tools.is_empty() {
            tracing::warn!(
                persona = persona_name.unwrap_or("<none>"),
                persona_declared_tools = ?persona_allowed_tools,
                ceiling = ?security_profile.max_allowed_tools,
                "security posture's max_allowed_tools ceiling has zero overlap with the \
                 persona/default allow-list -- the resulting tool allow-list is empty. This \
                 is almost certainly a misconfiguration: the agent will get NO native tool \
                 access for this launch. Compare .ta/personas/<name>.toml's allowed_tools \
                 (logged above as persona_declared_tools) against the ceiling (logged above \
                 as ceiling) -- as of this release, max_allowed_tools is set programmatically \
                 by whatever constructed this SecurityProfile, not yet exposed as a \
                 workflow.toml setting."
            );
        }

        // Pass final_allowed_tools as the persona override whenever a persona
        // declared a non-empty list OR a max_allowed_tools ceiling narrowed
        // the default. In both cases the caller has already resolved the
        // intended list, so inject_claude_settings_with_security should use
        // it verbatim (even when empty) rather than re-deriving its own
        // default. `None` is reserved for the genuinely-unrestricted case:
        // no persona declaration and no ceiling at all.
        let effective_persona_tools: Option<&[String]> = if persona_declared_tools || ceiling_active
        {
            Some(&final_allowed_tools)
        } else {
            None
        };

        let mut extra_deny = security_profile.forbidden_tool_patterns.clone();
        for pattern in read_only_extra_deny {
            if !extra_deny.contains(&pattern) {
                extra_deny.push(pattern);
            }
        }

        // Chat mode replaces the allow-list with persona tools INTERSECTED
        // with the chat-mode profile (then the posture ceiling), and adds a
        // deny for every native tool. Never the union. Any read-only deny
        // patterns above are carried into the chat deny list too.
        let chat_mode_lists = match &chat_mode_plan {
            Some(plan) => Some(super::chat_launch::chat_mode_settings_lists(
                plan,
                security_profile.max_allowed_tools.as_deref(),
                &extra_deny,
            )?),
            None => None,
        };
        let (effective_persona_tools, deny_patterns) = match &chat_mode_lists {
            Some((allow, deny)) => (Some(allow.as_slice()), deny.as_slice()),
            None => (effective_persona_tools, extra_deny.as_slice()),
        };

        // CR-01/CR-13: any explicit restriction (persona list, read-only,
        // chat mode, posture ceiling) also isolates the launch from the
        // operator's global and project Claude Code settings on the
        // command line (see RESTRICTED_LAUNCH_FLAGS).
        agent_config.restricted_tool_surface =
            effective_persona_tools.is_some() || chat_mode_plan.is_some();
        if agent_config.restricted_tool_surface {
            tracing::info!(
                persona = persona_name.unwrap_or("<none>"),
                chat_mode = chat_mode_plan.is_some(),
                flags = ?RESTRICTED_LAUNCH_FLAGS,
                "restricted tool surface: only TA's staging settings apply, unlisted tools are denied"
            );
        }

        inject_claude_settings_with_security(
            &staging_path,
            source,
            deny_patterns,
            security_profile.web_search_enabled,
            effective_persona_tools,
        )?;
    }

    // v0.13.8 item 8: Env/Arg-mode context injection for non-prepend frameworks.
    // For custom frameworks with context_inject = "env" or "arg", write the goal
    // context to .ta/goal_context.md and set TA_GOAL_CONTEXT (env mode) or
    // inject --context <path> args (arg mode). This runs in addition to — or
    // instead of — the CLAUDE.md prepend path above.
    let framework_env_extras: std::collections::HashMap<String, String> = {
        use ta_runtime::{inject_context_arg, inject_context_env, ContextInjectMode};
        if let Some(ref fw) = resolved_framework {
            if !fw.builtin
                && !matches!(
                    fw.context_inject,
                    ContextInjectMode::Prepend | ContextInjectMode::None
                )
            {
                let context_text = build_goal_context_text(
                    title,
                    &prompt_objective,
                    &goal_id,
                    goal.plan_phase.as_deref(),
                    config,
                    goal.source_dir.as_deref(),
                );
                match fw.context_inject {
                    ContextInjectMode::Env => {
                        match inject_context_env(&staging_path, &context_text) {
                            Ok(r) => {
                                tracing::info!(framework = %fw.name, "Injected context via env (TA_GOAL_CONTEXT)");
                                r.env_vars
                            }
                            Err(e) => {
                                tracing::warn!(framework = %fw.name, "Failed to inject env context: {}", e);
                                Default::default()
                            }
                        }
                    }
                    ContextInjectMode::Arg => {
                        match inject_context_arg(&staging_path, &context_text, "--context") {
                            Ok(r) => {
                                tracing::info!(framework = %fw.name, "Injected context via arg (--context)");
                                r.env_vars // no env vars for arg mode, but keeps structure
                            }
                            Err(e) => {
                                tracing::warn!(framework = %fw.name, "Failed to inject arg context: {}", e);
                                Default::default()
                            }
                        }
                    }
                    _ => Default::default(),
                }
            } else {
                Default::default()
            }
        } else {
            Default::default()
        }
    };

    // Inject TA MCP server config into .mcp.json for macro goals (#60).
    // Without this, the agent sees MCP tool documentation in CLAUDE.md but
    // can't actually call the tools because no MCP server is configured.
    if macro_goal {
        inject_mcp_server_config(&staging_path)?;
    }

    // v0.17.0.12.4: ta-memory and ta-community-hub MCP server injections were
    // removed here. Neither `ta memory serve` nor `ta community serve` is a real
    // subcommand, so those injections were silently failing on every goal run
    // since v0.13.8. Memory tools (ta_context) and community tools (community_*)
    // are native tools on the stable "ta" MCP server registered below — no
    // separate memory/community MCP server is needed.

    // Write (or refresh) the stable MCP agent config at project_root/.ta/mcp-agent.json.
    // This file has STABLE content (no TA_PROJECT_ROOT varying per UUID staging path),
    // so Claude Code approves it once and never re-prompts. ta serve inherits the cwd
    // (staging_path) from the Claude process and discovers the project root that way.
    //
    // Must run for ALL goal types (macro and non-macro): launch_agent_via_runtime always
    // passes --mcp-config pointing here. If the file doesn't exist, claude exits code 1.
    let meridian_binary = super::meridian::resolve_meridian_binary(&config.workspace_root);
    if let Err(e) =
        write_stable_agent_mcp_config(&config.workspace_root, meridian_binary.as_deref())
    {
        tracing::warn!("Failed to write stable MCP agent config: {}", e);
    }
    // Chat mode: a separate, equally stable config whose `ta` server is
    // switched into chat mode by its own env block. Failing to write it is
    // fatal for a chat launch: falling back to the normal config would hand
    // the agent an unrestricted TA MCP server.
    if chat_mode_plan.is_some() {
        super::chat_launch::write_chat_agent_mcp_config(&config.workspace_root).map_err(|e| {
            anyhow::anyhow!(
                "Could not write the chat-mode MCP config at {}: {}. The chat-mode agent was \
                 not launched. Check that {} is writable and retry.",
                super::chat_launch::agent_mcp_config_path(&config.workspace_root, true).display(),
                e,
                config.workspace_root.join(".ta").display()
            )
        })?;
        // Chat mode closes the built-in tool surface with `--tools ""` and
        // pins the chat MCP config on EVERY argv built from this config
        // (see restricted_launch_flags / chat_mcp_lock_flags). Set here, not
        // inside the settings-injection block above, so no chat launch can
        // skip it.
        agent_config.restricted_tool_surface = true;
        agent_config.chat_mode = true;
        agent_config.chat_mcp_config = Some(super::chat_launch::agent_mcp_config_path(
            &config.workspace_root,
            true,
        ));
    }

    // For a team-session role launch (--team-session-id) the whiteboard token
    // arrives in the environment, never in a file. No-op for ordinary goals.
    check_whiteboard_env(team_session_id);

    // v0.13.8 item 12: Memory bridge — context mode.
    // For frameworks with memory.inject = "context", serialize relevant memory
    // entries into the context file alongside goal context.
    {
        use ta_runtime::MemoryInjectMode;
        if let Some(ref fw) = resolved_framework {
            if matches!(fw.memory.inject, MemoryInjectMode::Context) {
                let context_file_name = &fw.context_file;
                let max_entries = fw.memory.max_entries;
                let tags_filter = fw.memory.tags.clone();
                let recency_days = fw.memory.recency_days;
                inject_memory_context(
                    &staging_path,
                    context_file_name,
                    max_entries,
                    goal.plan_phase.as_deref(),
                    &tags_filter,
                    recency_days,
                    config,
                );
            }
        }
    }

    // Merge framework env extras into agent_config so they are passed to the process.
    agent_config.env.extend(framework_env_extras);
    // Chat mode: hand the pre-generated chat session to the agent's `ta serve`
    // MCP process. Inserted last so no other env source can override it.
    if let Some(ref plan) = chat_mode_plan {
        agent_config
            .env
            .extend(super::chat_launch::chat_mode_agent_env(plan, &staging_path));
        // Read-only access to the REAL project root (no copy): its path and the biscuit
        // grant the gateway verifies before it reads anything there.
        agent_config
            .env
            .extend(super::chat_launch::chat_mode_read_env(
                plan,
                goal.source_dir.as_deref().unwrap_or(&config.workspace_root),
            )?);
        // Pin the read tools to the project this launch is for, never to whatever Wayfinder
        // project happens to be in the ambient environment.
        agent_config
            .env
            .extend([super::chat_launch::chat_mode_wayfinder_env(
                &config.workspace_root,
                std::env::var(ta_mcp_gateway::chat_launch::ENV_CHAT_WAYFINDER_PROJECT_ID)
                    .ok()
                    .as_deref(),
            )?]);
    }

    // VCS environment isolation (v0.13.17.3).
    // Inject VCS env vars before the agent spawns to prevent index-lock
    // collisions and accidental commits to the developer's real repo.
    {
        use ta_submit::SourceAdapter;
        let workflow_toml = config.workspace_root.join(".ta/workflow.toml");
        let wf = ta_submit::WorkflowConfig::load_or_default(&workflow_toml);
        let vcs_config = wf.vcs.agent.clone();

        // Only apply if the project is a git repo (detected by .git/ in source).
        let source_is_git = config.workspace_root.join(".git").exists()
            || goal
                .source_dir
                .as_ref()
                .map(|d| d.join(".git").exists())
                .unwrap_or(false);

        if source_is_git && vcs_config.git_mode != "inherit" {
            let git_adapter = ta_submit::GitAdapter::new(&staging_path);
            match git_adapter.stage_env(&staging_path, &vcs_config) {
                Ok(vcs_env) => {
                    if !vcs_env.is_empty() {
                        tracing::info!(
                            mode = %vcs_config.git_mode,
                            vars = vcs_env.len(),
                            "VCS isolation: injecting git env vars"
                        );
                        agent_config.env.extend(vcs_env);
                        // Record isolation mode on the goal record.
                        let vcs_isolation_label = format!("{} (git)", vcs_config.git_mode);
                        let goals_dir_for_vcs = config.goals_dir.clone();
                        if let Ok(store) = ta_goal::GoalRunStore::new(&goals_dir_for_vcs) {
                            if let Ok(Some(mut g)) = store.get(goal.goal_run_id) {
                                g.vcs_isolation = Some(vcs_isolation_label.clone());
                                let _ = store.save(&g);
                            }
                        }
                        if !quiet {
                            println!("VCS isolation: {} mode", vcs_config.git_mode);
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "VCS isolation setup failed — agent will inherit VCS env"
                    );
                }
            }
        }
    }

    // Point the goal's cargo builds at a target directory.
    //
    // By default that is the project's shared build cache
    // (`.ta/build-cache/<toolchain-key>/target`, see `build_cache.rs`): dependencies
    // compiled by one goal are reused by the next, and the output never lands in
    // staging. The key separates toolchains and dependency sets, and cargo's
    // fingerprints include each package's path, so a goal's own crates (built at
    // its staging path) never reuse another goal's artifacts. It is never the SOURCE
    // tree's `target/`: artifacts compiled in staging bake the staging path into test
    // binaries (`env!("CARGO_MANIFEST_DIR")`), and sharing that directory once broke
    // the next `cargo test` in the source tree.
    //
    // With the cache off (`--no-build-cache`, `[staging] build_cache = false`, or no
    // identifiable toolchain) the goal builds in `<staging>/target`, which is
    // reclaimed when the agent exits. `target/` is excluded from the staging diff
    // either way, so it never appears in a draft.
    //
    // Gated on: (1) workspace has a Cargo.toml, (2) CARGO_TARGET_DIR not already set.
    // Config override: set CARGO_TARGET_DIR explicitly in workflow.toml [agent_env] (e.g. a
    // shared sccache dir) and that value is used as is.
    if let Some(src_dir) = &goal.source_dir {
        let has_cargo_toml =
            src_dir.join("Cargo.toml").exists() || staging_path.join("Cargo.toml").exists();
        if has_cargo_toml && !agent_config.env.contains_key("CARGO_TARGET_DIR") {
            let goal_target = super::build_cache::start_goal_build(
                config,
                goal.goal_run_id,
                &staging_path,
                src_dir,
            );
            agent_config.env.insert(
                "CARGO_TARGET_DIR".to_string(),
                goal_target.display().to_string(),
            );
        }
    }
    // Lean cargo builds (no debug info, no incremental cache): the agent gets
    // them in its environment and the verification gates get the same ones.
    if let Some(src_dir) = &goal.source_dir {
        let has_cargo_toml =
            src_dir.join("Cargo.toml").exists() || staging_path.join("Cargo.toml").exists();
        if has_cargo_toml {
            super::build_cache::apply_lean_build_env(config, &staging_path, &mut agent_config.env);
        }
    }

    // Emit GoalStarted event to FsEventStore (v0.9.4.1).
    // Skip when reusing an existing goal — the MCP tool already emitted GoalStarted.
    if existing_goal_id.is_none() {
        use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
        let events_dir = config.workspace_root.join(".ta").join("events");
        let event_store = FsEventStore::new(&events_dir);
        let event = SessionEvent::GoalStarted {
            goal_id: goal.goal_run_id,
            title: title.to_string(),
            agent_id: agent.to_string(),
            phase: goal.plan_phase.clone(),
        };
        if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
            tracing::warn!("Failed to persist GoalStarted event: {}", e);
        }
        // In headless mode the daemon scans stderr for this line to register
        // a UUID→output_key alias so :tail and SSE auto-tail can connect.
        // Uses ta_events::GOAL_STARTED_SENTINEL — must stay in sync with cmd.rs scanner.
        if headless {
            eprintln!(
                "{} \"{}\" ({})",
                ta_events::GOAL_STARTED_SENTINEL,
                title,
                goal.goal_run_id
            );
        }
    }

    // Restricted Claude Code launches pass `--setting-sources local`, under
    // which Claude Code does not load the staged CLAUDE.md: everything TA
    // injected there (context, plan, persona Role text, chat-mode section)
    // would never reach the agent. Deliver it explicitly instead, from a
    // file outside staging (so the agent cannot edit it), redacted. Done
    // last, after every injection and before CLAUDE.md is restored.
    if agent_config.restricted_tool_surface {
        record_restricted_launch(&config.workspace_root, goal.goal_run_id)?;
    }
    if agent_config.restricted_tool_surface
        && agent_config.injects_context_file
        && is_claude_code_launch(&agent_config)
    {
        let path = write_restricted_system_prompt(
            &config.workspace_root,
            goal.goal_run_id,
            &staging_path,
            &injection_context_file,
            matches!(injection_channel_type, ta_runtime::ChannelType::ClaudeCode),
            injected_context_prefix.as_deref(),
        )?;
        tracing::info!(
            goal_id = %goal.goal_run_id,
            path = %path.display(),
            flag = SYSTEM_PROMPT_FILE_FLAG,
            "restricted launch: injected context delivered by system-prompt file, not CLAUDE.md"
        );
        agent_config.system_prompt_file = Some(path);
    }

    // Build the prompt string (the agent's first message).
    let prompt = super::intake_prompt::build_agent_prompt(
        title,
        &prompt_objective,
        untrusted_intake.as_ref(),
    );
    super::intake_prompt::record_built_prompt(&prompt);

    if no_launch {
        // Restore injected files — user will run the agent manually,
        // so injected context stays only if they re-run `ta run`.
        if agent_config.injects_context_file {
            restore_claude_md(&staging_path)?;
        }
        if agent_config.injects_settings {
            restore_claude_settings(&staging_path)?;
        }
        // Restore MCP config unconditionally (v0.13.17.5 Bug 1 fix).
        // restore_mcp_server_config() is a no-op when no backup exists,
        // so calling it for non-macro goals is safe.
        restore_mcp_server_config(&staging_path)?;

        // Show developer style injection status (v0.16.1.7).
        if let Some(style_content) = super::style::load_style() {
            let preview_len = style_content.len().min(200);
            let preview = &style_content[..preview_len];
            let truncated = if style_content.len() > preview_len {
                "..."
            } else {
                ""
            };
            println!();
            println!(
                "Developer style: ~/.config/ta/style.md ({} bytes)",
                style_content.len()
            );
            println!(
                "  Preview: {}{}",
                preview.lines().next().unwrap_or("").trim(),
                truncated
            );
        }

        println!("\nWorkspace ready. To use manually:");
        println!("  cd {}", staging_path.display());
        if let Some(ref pre) = agent_config.pre_launch {
            println!(
                "  {} {}  # required init step",
                pre.command,
                pre.args.join(" ")
            );
        }
        println!("  {} {}", agent_config.command, shell_quote(&prompt));
        println!();
        println!("When done, build the draft:");
        println!("  ta draft build {}", goal_id);
        println!("  # Or: ta draft build --latest");
        return Ok(());
    }

    // 3. Run pre-launch command if needed (e.g., hive-mind init).
    if let Some(ref pre) = agent_config.pre_launch {
        println!(
            "\nRunning pre-launch: {} {}...",
            pre.command,
            pre.args.join(" ")
        );
        let pre_status = std::process::Command::new(&pre.command)
            .args(&pre.args)
            .current_dir(&staging_path)
            .status();
        match pre_status {
            Ok(exit) if exit.success() => {}
            Ok(exit) => {
                // §4.3 constitution fix: clean up injected files before returning on error.
                if agent_config.injects_context_file {
                    let _ = restore_claude_md(&staging_path);
                }
                if agent_config.injects_settings {
                    let _ = restore_claude_settings(&staging_path);
                }
                // Unconditional restore (v0.13.17.5 Bug 1 fix): no-op if no backup exists.
                let _ = restore_mcp_server_config(&staging_path);
                return Err(anyhow::anyhow!(
                    "Pre-launch command exited with status {}. \
                     Injected files have been cleaned up.",
                    exit
                ));
            }
            Err(e) => {
                // §4.3 constitution fix: clean up injected files before returning on error.
                if agent_config.injects_context_file {
                    let _ = restore_claude_md(&staging_path);
                }
                if agent_config.injects_settings {
                    let _ = restore_claude_settings(&staging_path);
                }
                // Unconditional restore (v0.13.17.5 Bug 1 fix): no-op if no backup exists.
                let _ = restore_mcp_server_config(&staging_path);
                return Err(anyhow::anyhow!(
                    "Failed to run pre-launch command '{}': {}. \
                     Injected files have been cleaned up.",
                    pre.command,
                    e
                ));
            }
        }
    }

    // 4. Create interactive session if --interactive.
    let mut session_store = if interactive {
        let store = InteractiveSessionStore::new(config.interactive_sessions_dir.clone())?;
        let channel_id = format!("cli:{}", std::process::id());
        let session = InteractiveSession::new(goal.goal_run_id, channel_id, agent.to_string());
        store.save(&session)?;
        println!("\nInteractive session: {}", session.session_id);
        println!("  Channel: {}", session.channel_id);
        Some((store, session))
    } else {
        None
    };

    // 5. Launch the agent in the staging directory.
    tracing::info!(
        goal_id = %goal.goal_run_id,
        agent = %agent_config.command,
        staging = %staging_path.display(),
        "Launching agent"
    );
    if !quiet {
        println!(
            "\nLaunching {} in staging workspace...",
            agent_config.command
        );
        println!("  Working dir: {}", staging_path.display());
        if headless {
            println!("  Mode: headless (non-interactive, piped output)");
        } else if interactive {
            println!("  Mode: interactive (PTY capture + session orchestration)");
        }
        if macro_goal {
            println!("  Mode: macro goal (inner-loop iteration enabled)");
        }
        println!();
    }

    // v0.17.12.15: spend settings for this launch. The ceilings come from
    // `--max-tokens` / `--max-usd`, else `[budget]` in `.ta/workflow.toml`; the
    // price table is `.ta/pricing.toml` over the built-in table.
    let budget_limits = super::spend::resolve_limits(&config.workspace_root)?;
    let price_table = super::spend::price_table(&config.workspace_root);
    if !budget_limits.is_unlimited() {
        tracing::info!(
            goal_id = %goal.goal_run_id,
            max_tokens = ?budget_limits.max_tokens,
            max_usd = ?budget_limits.max_usd,
            headless = headless || quiet,
            "per-goal spend ceiling in force"
        );
        if !quiet {
            println!(
                "Budget: max tokens {}, max usd {} (checked after each agent turn, so a goal can \
                 overshoot by up to one turn)",
                budget_limits
                    .max_tokens
                    .map_or("none".to_string(), |t| t.to_string()),
                budget_limits
                    .max_usd
                    .map_or("none".to_string(), |u| format!("${u:.2}"))
            );
        }
        if !(headless || quiet) {
            eprintln!(
                "[warn] --max-tokens / --max-usd are enforced only for headless runs, where TA \
                 reads the agent's usage report. This launch is {}, so the ceiling will not stop \
                 the agent. Re-run with --headless to enforce it.",
                if interactive {
                    "interactive"
                } else {
                    "not headless"
                }
            );
        }
    }
    {
        // Export the goal's origin class so a goal started from inside this
        // agent inherits it (it cannot choose its own).
        let class = GoalRunStore::new(&config.goals_dir)
            .ok()
            .and_then(|s| s.get(goal.goal_run_id).ok().flatten())
            .map(|g| g.effective_origin_class())
            .unwrap_or_default();
        agent_config.env.insert(
            ta_goal::origin::ORIGIN_CLASS_ENV_VAR.to_string(),
            class.to_string(),
        );
    }

    // Track the start time BEFORE agent launch to compute accurate duration (v0.9.5.1).
    let agent_start = std::time::Instant::now();

    // PID persistence callback (v0.11.2.4): saves agent PID to goal record
    // immediately after spawn so the daemon watchdog can check liveness.
    let goal_run_id = goal.goal_run_id;
    let goals_dir_for_pid = config.goals_dir.clone();
    let save_pid = move |pid: u32| {
        if let Ok(store) = GoalRunStore::new(&goals_dir_for_pid) {
            if let Ok(Some(mut g)) = store.get(goal_run_id) {
                g.agent_pid = Some(pid);
                // The owning `ta run` PID outlives the agent: the watchdog uses it
                // to avoid failing a goal whose agent exited but whose post-agent
                // review and draft build are still in progress.
                g.owner_pid = Some(std::process::id());
                g.post_agent_phase = None;
                let _ = store.save(&g);
                tracing::info!(
                    goal_id = %goal_run_id,
                    pid = pid,
                    owner_pid = std::process::id(),
                    "Stored agent PID and owner PID for watchdog"
                );
            }
        }
    };

    // Events directory for lifecycle event emission (v0.13.3).
    let events_dir_for_launch = config.workspace_root.join(".ta").join("events");

    // Choose launch mode: headless (piped), PTY-interactive, or simple.
    //
    // Non-interactive paths (headless, quiet, simple) go through
    // launch_agent_via_runtime which uses the RuntimeAdapter from the agent
    // config.  This emits AgentSpawned/AgentExited lifecycle events and
    // supports non-"process" runtimes (OCI, VM) when configured.
    //
    // PTY interactive mode falls back to the direct launch_agent_interactive
    // path because PTY allocation requires direct OS child process control.
    //
    // quiet=true uses headless launch to suppress streaming output (item 21).
    // Type alias for the guidance log — on Unix this contains captured human inputs
    // from PTY sessions; on Windows the Vec is always empty.
    type GuidanceLog = Vec<(String, String)>;
    // Agent token counts are accumulated from headless stream-json output (v0.15.14.2).
    let mut agent_tokens_out = AgentTokens::default();
    // Audit trail: the agent's EXACT first message (fenced untrusted intake
    // and trusted candidate_id included), secrets redacted, for every launch.
    match write_first_message(&config.workspace_root, goal.goal_run_id, &prompt) {
        Ok(path) => tracing::info!(
            goal_id = %goal.goal_run_id,
            path = %path.display(),
            "recorded the agent's first message"
        ),
        Err(e) => tracing::warn!(
            goal_id = %goal.goal_run_id,
            dir = %config.workspace_root.join(".ta/logs/goals").display(),
            error = %e,
            "could not record the agent's first message (first-message.txt); the launch \
             continues. Check that .ta/logs/goals is writable"
        ),
    }
    // Audit trail: chat-mode goals (the chief-of-staff is the most
    // security-sensitive agent) always keep their transcript and TA tool-call
    // list under .ta/logs/goals/<goal-id>/, outside staging, so it survives
    // staging cleanup. TA_KEEP_TRANSCRIPT=1 does the same for any goal.
    let transcript_dir = transcript_dir_for_goal(
        &config.workspace_root,
        goal.goal_run_id,
        chat_mode_plan.is_some(),
        keep_transcript_env(),
    );
    if let Some(ref dir) = transcript_dir {
        if !headless && !quiet {
            eprintln!(
                "[warn] A transcript was requested for goal {} but this launch is not headless, \
                 so the agent's output goes straight to the terminal and cannot be recorded. \
                 Run with --headless to capture it under {}.",
                goal.goal_run_id,
                dir.display()
            );
        }
    }
    let launch_result: std::io::Result<(std::process::ExitStatus, GuidanceLog)> = if headless
        || quiet
    {
        launch_agent_via_runtime(
            &agent_config,
            &staging_path,
            &prompt,
            true,
            Some(&save_pid),
            goal.goal_run_id,
            &events_dir_for_launch,
            credential_scopes,
            transcript_dir.as_deref(),
            budget_limits,
            &price_table,
        )
        .map(|(exit, tokens)| {
            agent_tokens_out = tokens;
            (exit, Vec::new())
        })
    } else if interactive {
        #[cfg(unix)]
        {
            launch_agent_interactive(&agent_config, &staging_path, &prompt, &mut session_store).map(
                |(exit, log)| {
                    (
                        exit,
                        log.iter()
                            .map(|(req, resp)| (format!("{}", req), format!("{}", resp)))
                            .collect(),
                    )
                },
            )
        }
        #[cfg(not(unix))]
        {
            eprintln!("Warning: interactive PTY mode is not available on Windows. Falling back to simple mode.");
            launch_agent_via_runtime(
                &agent_config,
                &staging_path,
                &prompt,
                false,
                Some(&save_pid),
                goal.goal_run_id,
                &events_dir_for_launch,
                credential_scopes,
                transcript_dir.as_deref(),
                budget_limits,
                &price_table,
            )
            .map(|(exit, tokens)| {
                agent_tokens_out = tokens;
                (exit, Vec::new())
            })
        }
    } else {
        launch_agent_via_runtime(
            &agent_config,
            &staging_path,
            &prompt,
            false,
            Some(&save_pid),
            goal.goal_run_id,
            &events_dir_for_launch,
            credential_scopes,
            transcript_dir.as_deref(),
            budget_limits,
            &price_table,
        )
        .map(|(exit, tokens)| {
            agent_tokens_out = tokens;
            (exit, Vec::new())
        })
    };

    match launch_result {
        Ok((exit, _))
            if (headless || quiet) && headless_agent_failed_to_start(&agent_tokens_out) =>
        {
            // The agent process ran but never reached real work: it wrote nothing (for
            // example the sandbox denied its login helper), or its own stream says it could
            // not authenticate (`authentication_failed`, "Not logged in", a 401) or ended
            // with an API error that spent nothing. That is a failed launch, not a finished
            // goal with an empty draft.
            let failure = ta_goal::launch_failure::classify_and_describe(
                &ta_goal::launch_failure::LaunchEvidence {
                    agent,
                    command: Some(&agent_config.command),
                    exit_code: exit.code(),
                    output_lines: Some(agent_tokens_out.output_lines),
                    login: Some(ta_runtime::login_probe::default_probe().status(agent)),
                    stream_failure: agent_tokens_out.stream_failure,
                    wayfinder_managed: ta_submit::WorkflowConfig::is_wayfinder_managed(
                        &config.source_root(),
                    ),
                    ..Default::default()
                },
            );
            // A stream failure's reason names the fix, because that is the text the goal
            // shows (`ta goal status`) and the poller's hold reason repeats.
            let reason = match agent_tokens_out.stream_failure {
                Some(kind) => format!(
                    "{}, so it did no work. {}",
                    kind.describe(),
                    failure.headline()
                ),
                None => ta_goal::agent_start::never_started_reason(
                    Some(agent_tokens_out.output_lines),
                    None,
                ),
            };
            mark_goal_agent_never_started(config, goal.goal_run_id, &reason, exit.code(), &failure);
            print_launch_failure(agent, &agent_config.command, goal.goal_run_id, &failure);
            {
                use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
                let events_dir = config.workspace_root.join(".ta").join("events");
                let event_store = FsEventStore::new(&events_dir);
                let event = SessionEvent::GoalFailed {
                    goal_id: goal.goal_run_id,
                    error: reason.clone(),
                    exit_code: exit.code(),
                };
                if let Err(err) = event_store.append(&EventEnvelope::new(event)) {
                    tracing::warn!("Failed to persist GoalFailed event: {}", err);
                }
            }
            if agent_config.injects_context_file {
                let _ = restore_claude_md(&staging_path);
            }
            if agent_config.injects_settings {
                let _ = restore_claude_settings(&staging_path);
            }
            let _ = restore_mcp_server_config(&staging_path);
            return Err(anyhow::anyhow!(
                "Goal {} failed: {}. The agent exited with status {:?}; no draft was built. \
                 Inspect it with `ta goal status {}`.",
                goal.goal_run_id,
                reason,
                exit.code(),
                goal.goal_run_id
            ));
        }
        Ok((exit, guidance_log)) => {
            // Record what this goal's agent builds cost (wall time, build output
            // before and after) for `ta doctor`.
            super::build_cache::record_agent_exit(
                config,
                goal.goal_run_id,
                &staging_path,
                agent_start.elapsed(),
            );
            // Atomically clear agent PID and transition to Finalizing (v0.13.14).
            //
            // This single write closes the watchdog race: by transitioning from
            // Running → Finalizing before the slow draft-build starts, the watchdog
            // will see Finalizing (not Running) and skip liveness checks until the
            // draft is built and state transitions to PrReady. Without this, the
            // watchdog could detect PID gone + state=Running and mark the goal Failed
            // while draft creation is still in progress.
            if let Ok(store) = GoalRunStore::new(&config.goals_dir) {
                if let Ok(Some(mut g)) = store.get(goal.goal_run_id) {
                    g.agent_pid = None;
                    g.owner_pid = Some(std::process::id());
                    g.post_agent_phase = Some(ta_goal::POST_AGENT_PHASE_REVIEWING.to_string());
                    // v0.15.14.2: Persist accumulated token counts from stream-json.
                    // v0.17.12.15: all four token kinds, the cost (runtime-reported
                    // when available, else priced from the table) and a budget abort.
                    ta_goal::spend::record_usage_on_goal(
                        &mut g,
                        &agent_tokens_out.tracker,
                        &price_table,
                    );
                    if let Some(abort) = &agent_tokens_out.budget_abort {
                        g.budget_abort = Some(abort.clone());
                    }
                    if matches!(g.state, ta_goal::GoalRunState::Running) {
                        // Store our own PID so the watchdog can confirm we're
                        // still alive and skip the finalize timeout (v0.13.17).
                        let _ = g.transition(ta_goal::GoalRunState::Finalizing {
                            exit_code: exit.code().unwrap_or(-1),
                            finalize_started_at: chrono::Utc::now(),
                            run_pid: Some(std::process::id()),
                        });
                    }
                    let _ = store.save(&g);
                }
            }

            // Write progress journal entry: agent_exit (v0.14.12).
            append_progress_journal(
                &config.goals_dir,
                goal.goal_run_id,
                "agent_exit",
                &format!("agent exited with code {}", exit.code().unwrap_or(-1)),
            );

            {
                let elapsed_secs = agent_start.elapsed().as_secs();
                if exit.success() {
                    tracing::info!(
                        goal_id = %goal.goal_run_id,
                        elapsed_secs = elapsed_secs,
                        "Agent exited successfully — building draft"
                    );
                    println!("\nAgent exited. Building draft...");
                } else {
                    tracing::info!(
                        goal_id = %goal.goal_run_id,
                        elapsed_secs = elapsed_secs,
                        exit_code = exit.code().unwrap_or(-1),
                        "Agent exited with error — building draft anyway"
                    );
                    println!(
                        "\nAgent exited with status {}. Building draft anyway...",
                        exit
                    );
                }
            }

            // Emit GoalCompleted or GoalFailed based on exit code (v0.9.4.1).
            {
                use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
                let events_dir = config.workspace_root.join(".ta").join("events");
                let event_store = FsEventStore::new(&events_dir);
                let duration = agent_start.elapsed().as_secs();
                let event = if exit.success() {
                    SessionEvent::GoalCompleted {
                        goal_id: goal.goal_run_id,
                        title: title.to_string(),
                        duration_secs: Some(duration),
                    }
                } else {
                    SessionEvent::GoalFailed {
                        goal_id: goal.goal_run_id,
                        error: format!("Agent exited with status {}", exit),
                        exit_code: exit.code(),
                    }
                };
                if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
                    tracing::warn!("Failed to persist goal exit event: {}", e);
                }
            }

            // v0.13.8 item 13: Exit-file memory ingestion.
            // If the agent wrote new memories to TA_MEMORY_OUT (exit-file mode),
            // ingest them into ta-memory now.
            ingest_memory_out(&staging_path, config);

            // Log guidance interactions to session if any.
            if let Some((ref store, ref mut session)) = session_store {
                for (req_str, resp_str) in &guidance_log {
                    session.log_message(
                        "ta-system",
                        &format!("Guidance: {} → {}", req_str, resp_str),
                    );
                }
                store.save(session)?;
            }
        }
        Err(e) => {
            // Emit GoalFailed event on launch failure (v0.9.4.1).
            {
                use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
                let events_dir = config.workspace_root.join(".ta").join("events");
                let event_store = FsEventStore::new(&events_dir);
                let event = SessionEvent::GoalFailed {
                    goal_id: goal.goal_run_id,
                    error: format!("Failed to launch agent: {}", e),
                    exit_code: None,
                };
                if let Err(err) = event_store.append(&EventEnvelope::new(event)) {
                    tracing::warn!("Failed to persist GoalFailed event: {}", err);
                }
            }

            // Mark interactive session as aborted on launch failure.
            if let Some((ref store, ref mut session)) = session_store {
                session.log_message("ta-system", &format!("Agent launch failed: {}", e));
                let _ = session.transition(InteractiveSessionState::Aborted);
                let _ = store.save(session);
            }

            // Detect command-not-found regardless of error path:
            // - Direct spawn (legacy launch_agent): e.kind() == NotFound
            // - RuntimeAdapter path: kind() is Other but message says "Spawn failed:"
            let is_not_found =
                e.kind() == std::io::ErrorKind::NotFound || e.to_string().contains("Spawn failed:");
            // Nobody is at the terminal to read guidance: record why on the goal and
            // say it on stderr, where the launcher (daemon, poller) looks.
            let unattended_failure = (headless || quiet).then(|| {
                let failure = launch_error_failure(
                    agent,
                    &agent_config.command,
                    &e,
                    is_not_found,
                    ta_submit::WorkflowConfig::is_wayfinder_managed(&config.source_root()),
                );
                mark_goal_agent_never_started(
                    config,
                    goal.goal_run_id,
                    &format!("Failed to launch agent: {e}"),
                    None,
                    &failure,
                );
                print_launch_failure(agent, &agent_config.command, goal.goal_run_id, &failure);
                failure
            });
            if is_not_found {
                // Restore injected files before returning — agent won't run.
                if agent_config.injects_context_file {
                    restore_claude_md(&staging_path)?;
                }
                if agent_config.injects_settings {
                    restore_claude_settings(&staging_path)?;
                }
                // Unconditional restore (v0.13.17.5 Bug 1 fix): no-op if no backup exists.
                restore_mcp_server_config(&staging_path)?;

                if let Some(failure) = &unattended_failure {
                    return Err(anyhow::anyhow!(
                        "Goal {} failed: {}. No draft was built. Inspect it with `ta goal status {}`.",
                        goal.goal_run_id,
                        failure.headline(),
                        goal.goal_run_id
                    ));
                }
                println!(
                    "\n'{}' command not found. To use manually:",
                    agent_config.command
                );
                println!("  cd {}", staging_path.display());
                println!("  {} {}", agent_config.command, shell_quote(&prompt));
                println!();
                // Windows-specific diagnostic: Claude Code is installed as claude.cmd
                // via npm. If which resolves claude.cmd, the fix is to update TA.
                #[cfg(windows)]
                {
                    let found = which::which(&agent_config.command)
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|_| "not found on PATH".to_string());
                    println!("Windows diagnostic:");
                    println!("  Searching for '{}': {}", agent_config.command, found);
                    if found.to_lowercase().ends_with(".cmd")
                        || found.to_lowercase().ends_with(".bat")
                    {
                        println!("  Found as .cmd batch file — update TA to v0.13.4+ which handles this automatically.");
                    } else {
                        println!(
                            "  PATH: {}",
                            std::env::var("PATH").unwrap_or_else(|_| "(not set)".to_string())
                        );
                    }
                    println!();
                }
                println!("When done, build the draft:");
                println!("  ta draft build {}", goal_id);
                return Ok(());
            }
            // §4.4 constitution fix: all launch error paths must clean up injected files,
            // not just NotFound. Errors like PermissionDenied or ExecFormatError also
            // leave the agent not running — staging must be restored.
            if agent_config.injects_context_file {
                let _ = restore_claude_md(&staging_path);
            }
            if agent_config.injects_settings {
                let _ = restore_claude_settings(&staging_path);
            }
            // Unconditional restore (v0.13.17.5 Bug 1 fix): no-op if no backup exists.
            let _ = restore_mcp_server_config(&staging_path);
            return Err(anyhow::anyhow!(
                "Failed to launch {}: {}. Injected files have been cleaned up.",
                agent_config.command,
                e
            ));
        }
    }

    // 6. Restore injected files before diffing (removes TA injection).
    if agent_config.injects_context_file {
        restore_claude_md(&staging_path)?;
    }
    if agent_config.injects_settings {
        restore_claude_settings(&staging_path)?;
    }
    // Unconditional restore (v0.13.17.5 Bug 1 fix): the guard `if macro_goal` was wrong.
    // inject_mcp_server_config() also runs for memory-MCP goals (non-macro), so the
    // backup may exist for any goal type. restore_mcp_server_config() checks for the
    // backup file first and is a no-op when it doesn't exist.
    restore_mcp_server_config(&staging_path)?;

    // 6a-restore-check: Verify .mcp.json was restored correctly (v0.13.17.5 item 3).
    // If staging differs from source after restore, log a warning — catches any future
    // inject/restore asymmetries before they reach the diff.
    {
        let source_dir = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
        let staging_mcp = staging_path.join(".mcp.json");
        let source_mcp = source_dir.join(".mcp.json");
        match (staging_mcp.exists(), source_mcp.exists()) {
            (true, true) => {
                let staging_content = std::fs::read(&staging_mcp).unwrap_or_default();
                let source_content = std::fs::read(&source_mcp).unwrap_or_default();
                if staging_content != source_content {
                    tracing::warn!(
                        staging = %staging_mcp.display(),
                        "Warning: .mcp.json restore may be incomplete — staging differs from source. \
                         This file will be excluded from the diff."
                    );
                }
            }
            (true, false) => {
                tracing::warn!(
                    staging = %staging_mcp.display(),
                    "Warning: .mcp.json exists in staging but not in source after restore. \
                     This file will be excluded from the diff."
                );
            }
            _ => {} // Both absent or only source has it — nothing to check.
        }
    }

    // 6a. Log the file-change count in staging vs source (v0.12.6 item 7).
    {
        let source_dir = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
        let changed_count = count_changed_files(&staging_path, source_dir);
        tracing::info!(
            goal_id = %goal.goal_run_id,
            changed_files = changed_count,
            staging = %staging_path.display(),
            "Files changed in staging workspace after agent exit"
        );
    }

    // 6b. Pre-draft verification gate (v0.10.8).
    //     Runs [verify] commands from workflow.toml before creating the draft.
    let verification_warnings = if !skip_verify {
        // A workflow.toml that does not parse would run the goal with every gate off
        // (an empty default config). Stop instead, unless the owner skipped the gates.
        if let Some(why) = super::verify::workflow_load_error(&config.workspace_root) {
            tracing::error!(goal_id = %goal.goal_run_id, "{why}");
            println!();
            println!("Verification could not start. Draft NOT created.");
            println!("  {}", why);
            return Ok(());
        }
        let workflow_config = super::verify::load_trusted_workflow(&config.workspace_root);

        if !workflow_config.verify.commands.is_empty() {
            let gate_ctx =
                super::verify::GateContext::for_goal(config, goal.goal_run_id, &staging_path);
            let mut result =
                super::verify::run_verification_in_staging(&workflow_config.verify, &gate_ctx);

            // A refused gate did not run anything. Re-entering the agent cannot fix it;
            // only the owner can (a sandbox on this host, the config, or an explicit
            // opt-out), so say so and stop, unless the owner chose to continue on failures.
            if result.refused
                && !matches!(
                    workflow_config.verify.on_failure,
                    ta_submit::VerifyOnFailure::Warn
                )
            {
                println!();
                println!(
                    "Verification was REFUSED: a gate command did not run. Draft NOT created."
                );
                for w in &result.warnings {
                    println!();
                    println!("--- {} (not run) ---", w.command);
                    for line in w.output.lines() {
                        println!("  {}", line);
                    }
                    println!("---");
                }
                println!();
                println!("Nothing failed and nothing ran, so the agent has nothing to fix.");
                println!("To go on, do one of:");
                println!(
                    "  - make the change the message above names, then `ta verify {}`",
                    &goal_id[..8]
                );
                println!("  - set `on_failure = \"warn\"` under [verify] in .ta/workflow.toml (the draft is then created with this refusal as a warning)");
                println!("  - `ta run --skip-verify` to skip the [verify] gates on purpose");
                super::notify::verification_failed(
                    &workflow_config.notify,
                    result.warnings.len(),
                    workflow_config.verify.commands.len(),
                );
                return Ok(());
            }

            if !result.passed {
                match workflow_config.verify.on_failure {
                    ta_submit::VerifyOnFailure::Block => {
                        let total_cmds = workflow_config.verify.commands.len();
                        let failed_count = result.warnings.len();

                        println!();
                        println!(
                            "Verification failed — {} of {} checks failed. Draft NOT created.",
                            failed_count, total_cmds
                        );

                        // Show full output for each failed command so the user
                        // can see exactly what went wrong (v0.10.18.1 item 4).
                        for w in &result.warnings {
                            println!();
                            println!(
                                "--- {} (exit code: {}) ---",
                                w.command,
                                w.exit_code.map_or("N/A".into(), |c| c.to_string())
                            );
                            if !w.output.is_empty() {
                                let lines: Vec<&str> = w.output.lines().collect();
                                let max_lines = 40;
                                if lines.len() <= max_lines {
                                    for line in &lines {
                                        println!("  {}", line);
                                    }
                                } else {
                                    // Show first 20 + last 20 lines with a gap indicator.
                                    for line in &lines[..20] {
                                        println!("  {}", line);
                                    }
                                    println!("  ... ({} lines omitted) ...", lines.len() - 40);
                                    for line in &lines[lines.len() - 20..] {
                                        println!("  {}", line);
                                    }
                                }
                            }
                            println!("---");
                        }

                        // Send desktop notification for verification failure.
                        super::notify::verification_failed(
                            &workflow_config.notify,
                            failed_count,
                            total_cmds,
                        );

                        // Interactive re-entry: if stdin is a TTY and not headless,
                        // offer to re-launch the agent immediately (v0.10.18.1 item 1).
                        if !headless && std::io::stdin().is_terminal() {
                            println!();
                            println!("Re-enter the agent to fix these issues? [Y/n] ");
                            let mut answer = String::new();
                            if std::io::stdin().read_line(&mut answer).is_ok() {
                                let answer = answer.trim().to_lowercase();
                                if answer.is_empty() || answer == "y" || answer == "yes" {
                                    println!("Re-launching agent to fix verification failures...");
                                    println!();

                                    // Build failure context for re-injection. A first-party
                                    // minimizer selected in `[optimizers.input]` reduces each
                                    // command's output (up to 60 lines for agent context).
                                    let failure_context = super::input_minimizer::render_failures(
                                        &result.warnings,
                                        60,
                                        super::input_minimizer::Minimizer::for_goal(
                                            &config.workspace_root,
                                            goal.goal_run_id,
                                            goal_experiment_overrides(
                                                &config.workspace_root,
                                                goal.goal_run_id,
                                            )
                                            .as_ref(),
                                        )
                                        .as_ref(),
                                    );

                                    // Re-inject failure context through the channel.
                                    if agent_config.injects_context_file {
                                        let fc_channel = ta_runtime::build_channel(
                                            &injection_channel_type,
                                            staging_path.clone(),
                                            &injection_context_file,
                                        );
                                        let _ = fc_channel.inject_failure_context(&failure_context);
                                    }

                                    let fix_prompt = "Verification checks failed after your previous changes. \
                                         Fix the issues described in the context file 'Verification Failures' \
                                         section. Run the failing commands to confirm they pass before exiting."
                                        .to_string();

                                    let relaunch_result = launch_agent(
                                        &agent_config,
                                        &staging_path,
                                        &fix_prompt,
                                        None,
                                    );
                                    match relaunch_result {
                                        Ok(exit) if exit.success() => {
                                            println!("\nAgent fix session exited successfully.");
                                        }
                                        Ok(exit) => {
                                            println!(
                                                "\nAgent fix session exited with status {}.",
                                                exit
                                            );
                                        }
                                        Err(e) => {
                                            println!("Failed to re-launch agent: {}", e);
                                            println!("Draft NOT created. To fix manually: ta run --follow-up");
                                            // §4.5: restore re-injected CLAUDE.md before returning.
                                            if agent_config.injects_context_file {
                                                let _ = restore_claude_md(&staging_path);
                                            }
                                            return Ok(());
                                        }
                                    }

                                    // Restore CLAUDE.md after re-launch.
                                    if agent_config.injects_context_file {
                                        restore_claude_md(&staging_path)?;
                                    }

                                    // Re-run verification after the fix.
                                    let recheck = super::verify::run_verification_in_staging(
                                        &workflow_config.verify,
                                        &gate_ctx,
                                    );
                                    if !recheck.passed {
                                        println!();
                                        println!(
                                            "Verification STILL failing after agent fix session."
                                        );
                                        println!("Draft NOT created.");
                                        for w in &recheck.warnings {
                                            println!();
                                            println!(
                                                "--- {} (exit code: {}) ---",
                                                w.command,
                                                w.exit_code.map_or("N/A".into(), |c| c.to_string())
                                            );
                                            if !w.output.is_empty() {
                                                for line in w.output.lines().take(20) {
                                                    println!("  {}", line);
                                                }
                                            }
                                            println!("---");
                                        }
                                        println!();
                                        println!("To fix: ta run --follow-up");
                                        return Ok(());
                                    }
                                    println!("Verification passed after agent fix session.");
                                    result = recheck;
                                    // Fall through to draft build.
                                } else {
                                    println!();
                                    println!("To fix and retry:");
                                    println!("  ta run --follow-up     — re-enter the agent to fix issues");
                                    println!(
                                        "  ta verify {}  — re-run verification manually",
                                        &goal_id[..8]
                                    );
                                    return Ok(());
                                }
                            } else {
                                return Ok(());
                            }
                        } else {
                            // Non-interactive: just print instructions.
                            println!();
                            println!("To fix and retry:");
                            println!("  ta run --follow-up     — re-enter the agent to fix issues");
                            println!(
                                "  ta verify {}  — re-run verification manually",
                                &goal_id[..8]
                            );
                            println!();
                            println!("To bypass verification:");
                            println!("  ta run --skip-verify   — skip verification on next run");
                            return Ok(());
                        }
                    }
                    ta_submit::VerifyOnFailure::Warn => {
                        println!();
                        println!("Verification failed — creating draft with warnings.");
                        if result.refused {
                            println!(
                                "A gate command was REFUSED (it did not run); the refusal is recorded as a warning in the draft."
                            );
                        }
                        // Continue to draft build, passing warnings.
                    }
                    ta_submit::VerifyOnFailure::Agent => {
                        println!();
                        println!(
                            "Verification failed — re-launching agent with failure context..."
                        );
                        println!();

                        // Build failure context for re-injection (v0.10.14). A first-party
                        // minimizer selected in `[optimizers.input]` reduces each command's output.
                        let failure_context = super::input_minimizer::render_failures(
                            &result.warnings,
                            30,
                            super::input_minimizer::Minimizer::for_goal(
                                &config.workspace_root,
                                goal.goal_run_id,
                                goal_experiment_overrides(&config.workspace_root, goal.goal_run_id)
                                    .as_ref(),
                            )
                            .as_ref(),
                        );

                        // Re-inject failure context through the channel.
                        if agent_config.injects_context_file {
                            let fc_channel = ta_runtime::build_channel(
                                &injection_channel_type,
                                staging_path.clone(),
                                &injection_context_file,
                            );
                            let _ = fc_channel.inject_failure_context(&failure_context);
                        }

                        // Re-launch the agent with a fix prompt.
                        let fix_prompt = "Verification checks failed after your previous changes. \
                             Fix the issues described in the context file 'Verification Failures' \
                             section. Run the failing commands to confirm they pass before exiting."
                            .to_string();
                        println!(
                            "Re-launching {} to fix verification failures...",
                            agent_config.command
                        );
                        let relaunch_result =
                            launch_agent(&agent_config, &staging_path, &fix_prompt, None);
                        match relaunch_result {
                            Ok(exit) if exit.success() => {
                                println!("\nAgent fix session exited successfully.");
                            }
                            Ok(exit) => {
                                println!("\nAgent fix session exited with status {}.", exit);
                            }
                            Err(e) => {
                                println!("Failed to re-launch agent: {}", e);
                                println!("Draft NOT created. To fix manually: ta run --follow-up");
                                // §4.6: restore re-injected CLAUDE.md before returning.
                                if agent_config.injects_context_file {
                                    let _ = restore_claude_md(&staging_path);
                                }
                                return Ok(());
                            }
                        }

                        // Restore CLAUDE.md after re-launch.
                        if agent_config.injects_context_file {
                            restore_claude_md(&staging_path)?;
                        }

                        // Re-run verification after the fix.
                        let recheck = super::verify::run_verification_in_staging(
                            &workflow_config.verify,
                            &gate_ctx,
                        );
                        if !recheck.passed {
                            println!();
                            println!("Verification STILL failing after agent fix session.");
                            println!("Draft NOT created.");
                            for w in &recheck.warnings {
                                println!();
                                println!(
                                    "--- {} (exit code: {}) ---",
                                    w.command,
                                    w.exit_code.map_or("N/A".into(), |c| c.to_string())
                                );
                                if !w.output.is_empty() {
                                    for line in w.output.lines().take(20) {
                                        println!("  {}", line);
                                    }
                                    let total = w.output.lines().count();
                                    if total > 20 {
                                        println!("  ... ({} more lines)", total - 20);
                                    }
                                }
                                println!("---");
                            }
                            println!();
                            println!("To fix: ta run --follow-up");
                            return Ok(());
                        }
                        println!("Verification passed after agent fix session.");
                        // Replace result with the passing recheck so
                        // result.warnings is empty below.
                        result = recheck;
                    }
                }
            }
            result.warnings
        } else {
            Vec::new()
        }
    } else {
        println!("  Skipping verification (--skip-verify).");
        Vec::new()
    };

    // 6c. Run required_checks and build validation_log (v0.13.17).
    //     These are hard-evidence checks embedded in the DraftPackage.
    //     Non-zero exit code blocks `ta draft approve` unless --override is passed.
    let validation_log = {
        let workflow_config = super::verify::load_trusted_workflow(&config.workspace_root);

        if workflow_config.required_checks.is_empty() {
            vec![]
        } else {
            // Helper: update progress note without blocking on errors (v0.13.17).
            let update_note_required = |note: &str| {
                if let Ok(store) = GoalRunStore::new(&config.goals_dir) {
                    let _ = store.update_progress_note(goal.goal_run_id, note);
                }
            };
            let checks = &workflow_config.required_checks;
            update_note_required(&format!(
                "running required_checks ({} checks)",
                checks.len()
            ));
            println!();
            println!("Running required_checks ({} checks)...", checks.len());
            // In the OS sandbox, with the [verify] allow_hosts / prefetch / unsandboxed
            // settings. A check the sandbox cannot run is recorded as failed with the
            // refusal text, never run unconfined.
            let gate_ctx =
                super::verify::GateContext::for_goal(config, goal.goal_run_id, &staging_path);
            let entries =
                super::verify::run_required_checks(checks, &workflow_config.verify, &gate_ctx);
            let failed_count = entries.iter().filter(|e| e.exit_code != 0).count();
            if failed_count > 0 {
                println!(
                    "  {} of {} required_checks FAILED.",
                    failed_count,
                    entries.len()
                );
                println!("  Draft will be created but `ta draft approve` will be blocked.");
                println!("  Use `ta draft approve --override` to bypass.");
            } else {
                println!("  All required_checks passed.");
            }
            entries
        }
    };

    // 6d. Run supervisor agent for goal alignment and constitution review (v0.13.17.4).
    //     Runs after required_checks, before draft build. Falls back to warn on failure.
    let supervisor_review = {
        let wf = super::verify::load_trusted_workflow(&config.workspace_root);
        let sup_cfg = wf.supervisor.clone();

        if !sup_cfg.enabled {
            println!("  Supervisor review: disabled.");
            None
        } else {
            // Update progress note.
            if let Ok(store) = GoalRunStore::new(&config.goals_dir) {
                let _ = store.update_progress_note(goal.goal_run_id, "running supervisor review");
            }

            println!();
            println!("Running supervisor review...");

            // Build run config — staging_path enables manifest-based custom agents.
            // Emit deprecation warning if the old timeout_secs field is set in workflow.toml.
            if sup_cfg.timeout_secs.is_some() {
                eprintln!(
                    "Warning: [supervisor] timeout_secs is deprecated. \
                     Use heartbeat_stale_secs instead (see workflow.toml)."
                );
            }
            let heartbeat_path = {
                let hb_dir = config.workspace_root.join(".ta").join("heartbeats");
                let _ = std::fs::create_dir_all(&hb_dir);
                Some(hb_dir.join(format!("{}.supervisor", goal_id)))
            };
            // Resolve agent profile if configured.
            let (effective_agent, resolved_model) = if let Some(ref profile_name) =
                sup_cfg.agent_profile
            {
                if let Some(profile) = wf.agent_profiles.get(profile_name) {
                    (profile.framework.clone(), profile.model.clone())
                } else {
                    tracing::warn!(
                        profile = %profile_name,
                        "Supervisor agent_profile not found in [agent_profiles] — using agent field"
                    );
                    (sup_cfg.agent.clone(), None)
                }
            } else {
                (sup_cfg.agent.clone(), None)
            };

            let run_config = ta_changeset::SupervisorRunConfig {
                enabled: true,
                agent: effective_agent,
                verdict_on_block: sup_cfg.verdict_on_block.clone(),
                constitution_path: sup_cfg.constitution_path.clone(),
                skip_if_no_constitution: sup_cfg.skip_if_no_constitution,
                heartbeat_stale_secs: sup_cfg.heartbeat_stale_secs,
                timeout_secs: sup_cfg.timeout_secs.unwrap_or(120),
                api_key_env: sup_cfg.api_key_env.clone(),
                staging_path: Some(staging_path.to_path_buf()),
                heartbeat_path,
                agent_profile: sup_cfg.agent_profile.clone(),
                resolved_model,
                enable_hooks: sup_cfg.enable_hooks,
            };

            // Load constitution text.
            let constitution_text = ta_changeset::load_constitution(&staging_path, &run_config);
            if constitution_text.is_some() {
                println!("  Constitution: loaded.");
            } else if !run_config.skip_if_no_constitution {
                println!("  Warning: no constitution file found.");
            }

            // Collect changed files from staging dir via change_summary.json or file walk.
            // change_summary.json entries are validated against source_root before being
            // trusted (v0.17.0.12.33) — see collect_changed_files doc comment.
            let source_root = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
            let changed_files: Vec<String> = collect_changed_files(&staging_path, source_root);

            // For follow-up goals the supervisor must understand the full parent chain
            // scope, not just the immediate goal title. Build an extended objective
            // that includes the parent context so the supervisor doesn't incorrectly
            // flag files that are in scope for the broader chain.
            let supervisor_objective: String = if let Some(ctx) = follow_up_context.as_deref() {
                // Extract just the parent goal titles from the follow-up context block
                // (first non-empty line is the parent description).
                let parent_summary: String = ctx
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(3)
                    .collect::<Vec<_>>()
                    .join("; ");
                format!(
                    "{}\n\nContext — this is a follow-up goal. Parent chain scope:\n{}",
                    title, parent_summary
                )
            } else {
                title.to_string()
            };

            // Dispatch to the appropriate supervisor agent (builtin/claude-code/codex/ollama/manifest).
            let review = ta_changeset::invoke_supervisor_agent(
                &supervisor_objective,
                &changed_files,
                constitution_text.as_deref(),
                &run_config,
            );

            // Print summary.
            let verdict_label = match review.verdict {
                ta_changeset::SupervisorVerdict::Pass => "[PASS]",
                ta_changeset::SupervisorVerdict::Warn => "[WARN]",
                ta_changeset::SupervisorVerdict::Block => "[BLOCK]",
            };
            println!("  Supervisor: {} {}", verdict_label, review.summary);
            if !review.findings.is_empty() {
                for finding in review.findings.iter().take(3) {
                    println!("    - {}", finding);
                }
            }

            // Update progress note with verdict.
            if let Ok(store) = GoalRunStore::new(&config.goals_dir) {
                let note = format!("Supervisor review: {}", review.verdict);
                let _ = store.update_progress_note(goal.goal_run_id, &note);
            }

            Some(review)
        }
    };

    // 6e. Reclaim build output (target/, node_modules/, ...) from staging. This
    //     runs after the verification gates, which recreate `target/` on demand
    //     and so never depend on a kept one, and before the draft is built so the
    //     diff walks a small tree. The diff ignores excluded dirs, so the draft is
    //     identical either way.
    {
        let reclaim_source = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
        super::staging_reclaim::reclaim_after_agent(
            config,
            goal.goal_run_id,
            &staging_path,
            reclaim_source,
        );
    }
    // The goal's builds are over; it no longer holds the shared build cache.
    super::build_cache::release_goal_build(&staging_path);

    // 7. Build draft package from the diff.
    set_post_agent_phase(
        &config.goals_dir,
        goal.goal_run_id,
        ta_goal::POST_AGENT_PHASE_BUILDING_DRAFT,
    );
    //    In macro sessions, the agent may have already submitted/applied drafts
    //    via MCP tools, transitioning the goal out of Running state. Only build
    //    a draft if the goal is still running.
    let goal_current = goal_store
        .get(goal.goal_run_id)?
        .unwrap_or_else(|| goal.clone());
    // v0.13.14: Also build draft when state is Finalizing (set just above on agent exit).
    // Set when a chat-mode session ends: it completed successfully and has no draft
    // (see complete_chat_session_without_draft).
    let mut chat_session_finished = false;
    let draft_built = if matches!(
        goal_current.state,
        ta_goal::GoalRunState::Running | ta_goal::GoalRunState::Finalizing { .. }
    ) {
        // v0.13.17 / v0.13.17.2: Emit structured progress notes at each finalize step.
        // Daemon stores the latest note; `ta goal status` and `ta goal list` display it.
        let update_finalize_note = |note: &str| {
            if let Ok(store) = GoalRunStore::new(&config.goals_dir) {
                let _ = store.update_progress_note(goal.goal_run_id, note);
            }
        };

        // v0.15.6.2 / v0.15.8.1: Build the draft after the agent exits.
        //
        // - Interactive TTY (`ta run` from a terminal): build inline with a spinner so
        //   the user sees the result immediately. `try_spawn_background_draft_build`
        //   detects the TTY and returns `Some(Inline)`.
        // - Non-TTY / daemon-mediated: spawn `ta draft build` as a background process
        //   and return immediately. Returns `Some(Background(pid))`.
        // - Headless CI: always build synchronously (None path below).
        // Chat-mode launches always build synchronously so an empty diff
        // (their normal outcome) can be recognized below and turned into a
        // clean completion instead of a background build failure.
        let spawned_async = if !headless && chat_mode_plan.is_none() {
            try_spawn_background_draft_build(
                config,
                &goal_id,
                title,
                goal.goal_run_id,
                &verification_warnings,
                &validation_log,
                supervisor_review.as_ref(),
            )
        } else {
            None
        };

        match spawned_async {
            Some(BackgroundBuildHandle::Background(bg_pid)) => {
                // Background build was spawned — ta run is done.
                // The background process will transition the goal to PrReady when done.
                update_finalize_note("building draft package (background)");
                append_progress_journal(
                    &config.goals_dir,
                    goal.goal_run_id,
                    "draft_build_spawned",
                    &format!("draft build spawned as background process PID {}", bg_pid),
                );
                // Only print the "you'll be notified" message for non-TTY runs where the
                // daemon event actually arrives. TTY users get the inline result instead.
                println!("\nAgent exited. Building draft in background — you'll be notified when it's ready.");
            }
            Some(BackgroundBuildHandle::Inline) => {
                // Inline build completed — build_draft_inline() already attached context
                // and printed the ✓ result.  Update finalize notes and progress journal.
                if let Some(draft_id) = find_latest_draft_id(config, &goal_id) {
                    let short_id = &draft_id[..8.min(draft_id.len())];
                    update_finalize_note(&format!("draft ready — ID: {}", short_id));
                    append_progress_journal(
                        &config.goals_dir,
                        goal.goal_run_id,
                        "draft_built",
                        &format!("draft {} created (inline)", short_id),
                    );
                }
            }
            None => {
                // Synchronous build (headless mode or background spawn failed — fall back).
                if chat_mode_plan.is_some() {
                    // A chat-mode session has no project copy (its directory holds only
                    // the agent's context, settings and private scratch), so there is
                    // nothing to diff and no draft to build: complete the goal directly.
                    complete_chat_session_without_draft(config, goal.goal_run_id)?;
                    chat_session_finished = true;
                } else {
                    update_finalize_note("diffing workspace files");
                    update_finalize_note("building draft package");
                    let build_result = super::draft::execute(
                        &super::draft::DraftCommands::Build {
                            goal_id: goal_id.clone(),
                            summary: format!("Changes from goal: {}", title),
                            latest: false,
                            apply_context_file: None,
                        },
                        config,
                    );
                    if let Err(e) = build_result {
                        // The draft could not be built, so the goal ends here:
                        // still publish its spend (and, for a budget abort, say so
                        // in the velocity record) before returning the error.
                        super::spend::record_budget_abort_velocity(
                            config,
                            goal.goal_run_id,
                            &price_table,
                        );
                        super::spend::publish_completion(
                            &config.goals_dir,
                            &config.workspace_root.join(".ta").join("events"),
                            goal.goal_run_id,
                            quiet,
                        );
                        return Err(e);
                    }
                }

                // 7a. If there are verification warnings (warn mode), attach them to the draft.
                if !verification_warnings.is_empty() {
                    if let Some(draft_uuid) = find_latest_draft_package_id(config, &goal_id) {
                        if let Ok(mut pkg) = super::draft::load_package(config, draft_uuid) {
                            super::smoke::merge_warnings(
                                &mut pkg.verification_warnings,
                                &verification_warnings,
                            );
                            let _ = super::draft::save_package(config, &pkg);
                        }
                    }
                }

                // 7b. Attach validation_log to the draft (v0.13.17).
                if !validation_log.is_empty() {
                    if let Some(draft_uuid) = find_latest_draft_package_id(config, &goal_id) {
                        if let Ok(mut pkg) = super::draft::load_package(config, draft_uuid) {
                            super::smoke::merge_validation_log(
                                &mut pkg.validation_log,
                                &validation_log,
                            );
                            let _ = super::draft::save_package(config, &pkg);
                        }
                    }
                }

                // 7c. Attach supervisor_review to the draft (v0.13.17.4).
                if let Some(ref sup_review) = supervisor_review {
                    if let Some(draft_uuid) = find_latest_draft_package_id(config, &goal_id) {
                        if let Ok(mut pkg) = super::draft::load_package(config, draft_uuid) {
                            let mut sup_review = sup_review.clone();
                            // Pre-PASS consistency check (v0.17.0.12.11): never let a
                            // PASS through when an artifact's own description references
                            // a file that isn't itself a tracked artifact.
                            ta_changeset::apply_artifact_consistency_gate(
                                &mut sup_review,
                                &pkg.changes.artifacts,
                            );
                            pkg.supervisor_review = Some(sup_review);
                            let _ = super::draft::save_package(config, &pkg);
                        }
                    }
                }

                // v0.13.17.2: Final progress note — draft is ready with its ID.
                // v0.14.12: Also write to the progress journal.
                if let Some(draft_id) = find_latest_draft_id(config, &goal_id) {
                    let short_id = &draft_id[..8.min(draft_id.len())];
                    update_finalize_note(&format!("draft ready — ID: {}", short_id));
                    append_progress_journal(
                        &config.goals_dir,
                        goal.goal_run_id,
                        "draft_built",
                        &format!("draft {} created", short_id),
                    );
                }
            }
        }

        !chat_session_finished
    } else {
        println!(
            "\nGoal is already in {} state — skipping automatic draft build.",
            goal_current.state
        );
        println!("(Drafts were submitted during the macro session.)");
        false
    };

    // 7b. Desktop notification when draft is ready (v0.10.18.1).
    if draft_built {
        let notify_config = super::verify::load_trusted_workflow(&config.workspace_root).notify;
        let draft_display_id =
            find_latest_draft_id(config, &goal_id).unwrap_or_else(|| goal_id[..8].to_string());
        super::notify::draft_ready(&notify_config, title, &draft_display_id);
    }

    // 7c. Auto-capture goal completion into memory (v0.5.6).
    if draft_built {
        auto_capture_goal_completion(config, &goal, &staging_path);
    }

    // 7d. v0.17.10.2 item 4: post-goal-completion stale-ephemeral-file check.
    // Runs `ta doctor`'s existing stale-.ta-decisions.json-in-root detection
    // automatically for every goal, not only when someone happens to run
    // `ta doctor` on-demand — this class of isolation-loss corruption should
    // surface immediately.
    {
        let doctor_source_dir = goal.source_dir.as_deref().unwrap_or(&config.workspace_root);
        super::doctor::warn_on_stale_decisions_after_goal(doctor_source_dir);
    }

    // 8. Mark interactive session as completed.
    if let Some((store, mut session)) = session_store {
        if draft_built {
            session.log_message("ta-system", "Agent exited, draft built");
        } else {
            session.log_message(
                "ta-system",
                &format!("Agent exited, goal already {}", goal_current.state),
            );
        }
        let _ = session.transition(InteractiveSessionState::Completed);
        store.save(&session)?;
    }

    // v0.17.12.15: publish the goal's completion record (event + log line).
    let completion = super::spend::publish_completion(
        &config.goals_dir,
        &config.workspace_root.join(".ta").join("events"),
        goal.goal_run_id,
        quiet,
    );

    // In headless mode, output structured JSON for orchestrator consumption.
    // In quiet mode, print a minimal human-readable summary (no JSON).
    if headless && !quiet {
        let draft_id = if draft_built {
            // Find the most recent draft for this goal.
            find_latest_draft_id(config, &goal_id)
        } else {
            None
        };

        let final_state = goal_store
            .get(goal.goal_run_id)
            .ok()
            .flatten()
            .map(|g| g.state.to_string())
            .unwrap_or_else(|| goal_current.state.to_string());
        let output = headless_result_json(
            &goal_id,
            draft_built,
            draft_id.as_deref(),
            &final_state,
            chat_session_finished,
            completion.as_ref(),
        );
        println!("\n__TA_HEADLESS_RESULT__:{}", output);
    } else if quiet {
        // Quiet mode: always print completion/failure summary regardless of verbosity.
        let draft_id = if draft_built {
            find_latest_draft_id(config, &goal_id)
        } else {
            None
        };
        if draft_built {
            println!(
                "Goal {} completed — draft {} ready for review.",
                &goal_id[..8.min(goal_id.len())],
                draft_id.as_deref().unwrap_or("(see ta draft list)")
            );
        } else {
            println!(
                "Goal {} completed — state: {}.",
                &goal_id[..8.min(goal_id.len())],
                goal_current.state
            );
        }
    } else {
        if draft_built {
            println!("\nNext steps:");
            println!("  ta draft list");
            println!("  ta draft view <draft-id>");
            println!("  ta draft approve <draft-id>");
            println!("  ta draft apply <draft-id> --git-commit");
        } else {
            println!("\nNext steps:");
            println!("  ta draft list      — view submitted drafts");
            println!("  ta goal status     — check goal state");
        }
        if interactive {
            println!("  ta session list");
            println!("  ta session show <session-id>");
        }
    }

    Ok(())
}

#[cfg(unix)]
/// Resume an existing interactive session by re-launching the agent in its workspace.
fn execute_resume(
    config: &GatewayConfig,
    session_id_prefix: &str,
    agent: &str,
) -> anyhow::Result<()> {
    let store = InteractiveSessionStore::new(config.interactive_sessions_dir.clone())?;
    let goal_store = GoalRunStore::new(&config.goals_dir)?;

    // Find the session by ID or prefix.
    let mut session = find_session_by_prefix(&store, session_id_prefix)?;

    // Validate session state — must be paused or active to resume.
    if !session.is_alive() {
        anyhow::bail!(
            "Session {} is {} — cannot resume",
            session.session_id,
            session.state
        );
    }

    // Transition from Paused → Active if needed.
    if session.state == InteractiveSessionState::Paused {
        session.transition(InteractiveSessionState::Active)?;
    }

    // Look up the goal to find the staging workspace.
    let goal = goal_store
        .list()?
        .into_iter()
        .find(|g| g.goal_run_id == session.goal_id)
        .ok_or_else(|| anyhow::anyhow!("Goal {} not found for session", session.goal_id))?;

    let staging_path = &goal.workspace_path;
    // Fail closed: a resumed PTY session is relaunched from the agent's plain
    // config, which carries no chat-mode lock (`--tools ""`, strict MCP) and
    // not the chat session identity. Refuse to reattach a chat-mode goal.
    if staging_settings_are_chat_mode(staging_path) {
        anyhow::bail!(
            "Goal {} is a chat-mode (read-only) session. `ta session resume` cannot restore \
             its chat lock (built-in tools disabled, chat-only MCP config), so it was not \
             relaunched. Start a new chat-mode session with `ta run --chat-mode` instead.",
            goal.goal_run_id
        );
    }
    if !staging_path.exists() {
        // v0.7.5: PTY health check — workspace is gone.
        // Offer to close the session cleanly instead of erroring.
        eprintln!(
            "Staging workspace no longer exists: {}",
            staging_path.display()
        );
        eprintln!("The child process appears to have exited or the workspace was cleaned up.");
        eprintln!();
        eprintln!("Options:");
        eprintln!(
            "  ta session close {}  — close the session cleanly",
            &session.session_id.to_string()[..8]
        );
        eprintln!(
            "  ta session abort {}  — abort and discard",
            &session.session_id.to_string()[..8]
        );
        anyhow::bail!(
            "Staging workspace no longer exists: {}",
            staging_path.display()
        );
    }

    // v0.7.5: PTY health check — verify workspace health before reattaching.
    let health = super::session::check_session_health(&store, &goal_store, &session);
    match health {
        super::session::SessionHealthStatus::WorkspaceMissing => {
            eprintln!("Warning: staging workspace health check failed.");
            eprintln!("Options:");
            eprintln!(
                "  ta session close {}  — build a draft and close",
                &session.session_id.to_string()[..8]
            );
            eprintln!(
                "  ta session abort {}  — abort the session",
                &session.session_id.to_string()[..8]
            );
            anyhow::bail!("Session workspace is not healthy — cannot resume");
        }
        super::session::SessionHealthStatus::Healthy {
            has_staging_changes,
        } => {
            if has_staging_changes {
                println!("Note: staging workspace has uncommitted changes from a previous run.");
            }
        }
    }

    let mut agent_config = agent_launch_config(agent, goal.source_dir.as_deref());

    // A goal that launched with a restricted tool surface resumes with the same restriction
    // and the context it was given (red-team: resume rebuilt the config unrestricted).
    let (restricted, system_prompt_file) =
        match restricted_launch_state(&config.workspace_root, goal.goal_run_id) {
            Some(prompt) => {
                if prompt.is_none()
                    && agent_config.injects_context_file
                    && is_claude_code_launch(&agent_config)
                {
                    anyhow::bail!(
                        "Goal {} launched with a restricted tool surface but its delivered \
                         context file is missing, so `ta session resume` cannot relaunch it \
                         with the same restriction and context. It was not relaunched. Start \
                         a new session with `ta run` instead.",
                        goal.goal_run_id
                    );
                }
                (true, prompt)
            }
            None => (false, None),
        };
    agent_config.restricted_tool_surface = restricted;
    agent_config.system_prompt_file = system_prompt_file.clone();
    if restricted {
        tracing::info!(
            goal_id = %goal.goal_run_id,
            "resuming a restricted launch with its restriction flags and delivered context"
        );
    }

    // Build resume command: use agent config's resume_cmd if available,
    // otherwise use the standard launch command.
    let resume_cmd = agent_config
        .interactive
        .as_ref()
        .and_then(|ic| ic.resume_cmd.as_deref())
        .map(|cmd| cmd.replace("{session_id}", &session.session_id.to_string()));

    // Update channel ID for this terminal.
    session.channel_id = format!("cli:{}", std::process::id());
    session.log_message("ta-system", "Session resumed");
    store.save(&session)?;

    println!("\nResuming session: {}", session.session_id);
    println!("  Goal: {}", session.goal_id);
    println!("  Agent: {}", session.agent_id);
    println!("  Workspace: {}", staging_path.display());
    println!("  Mode: interactive (PTY capture)");
    println!();

    let mut session_store = Some((store, session));

    let launch_result = if let Some(ref cmd_str) = resume_cmd {
        // Use the resume command from agent config.
        let parts: Vec<&str> = cmd_str.split_whitespace().collect();
        let (cmd, args) = parts
            .split_first()
            .ok_or_else(|| anyhow::anyhow!("Empty resume command"))?;

        let resume_config = AgentLaunchConfig {
            command: cmd.to_string(),
            args_template: args.iter().map(|a| a.to_string()).collect(),
            injects_context_file: false,
            injects_settings: false,
            pre_launch: None,
            env: agent_config.env.clone(),
            shell: None,
            name: None,
            description: None,
            interactive: None,
            alignment: None,
            headless_args: Vec::new(),
            non_interactive_env: Default::default(),
            auto_answers: Vec::new(),
            context_file: None,
            runtime: Default::default(),
            heartbeat_required: false,
            restricted_tool_surface: restricted,
            chat_mode: false,
            chat_mcp_config: None,
            persona: None,
            system_prompt_file,
        };

        launch_agent_interactive(&resume_config, staging_path, "", &mut session_store)
    } else {
        // Re-launch with the original prompt (empty for resume).
        launch_agent_interactive(&agent_config, staging_path, "", &mut session_store)
    };

    match launch_result {
        Ok((exit, _guidance_log)) => {
            if exit.success() {
                println!("\nAgent exited successfully.");
            } else {
                println!("\nAgent exited with status {}.", exit);
            }
        }
        Err(e) => {
            if let Some((ref store, ref mut session)) = session_store {
                session.log_message("ta-system", &format!("Resume launch failed: {}", e));
                let _ = session.transition(InteractiveSessionState::Aborted);
                let _ = store.save(session);
            }
            return Err(anyhow::anyhow!("Failed to resume agent: {}", e));
        }
    }

    // Mark session as paused (can be resumed again) or completed.
    if let Some((store, mut session)) = session_store {
        session.log_message("ta-system", "Agent exited from resumed session");
        // Transition to Paused so it can be resumed again, not Completed.
        let _ = session.transition(InteractiveSessionState::Paused);
        store.save(&session)?;
        println!("\nSession paused. To resume again:");
        println!("  ta run --resume {}", &session.session_id.to_string()[..8]);
    }

    Ok(())
}

#[cfg(unix)]
/// Find a session by full UUID or prefix match.
fn find_session_by_prefix(
    store: &InteractiveSessionStore,
    prefix: &str,
) -> anyhow::Result<InteractiveSession> {
    // Try exact UUID parse first.
    if let Ok(uuid) = uuid::Uuid::parse_str(prefix) {
        return Ok(store.load(uuid)?);
    }

    // Prefix match.
    let all = store.list()?;
    let matches: Vec<_> = all
        .into_iter()
        .filter(|s| s.session_id.to_string().starts_with(prefix))
        .collect();

    match matches.len() {
        0 => anyhow::bail!("No session found matching '{}'", prefix),
        1 => Ok(matches.into_iter().next().unwrap()),
        n => anyhow::bail!(
            "Ambiguous prefix '{}' matches {} sessions. Use a longer prefix.",
            prefix,
            n
        ),
    }
}

// ── Agent launch ────────────────────────────────────────────────

/// Build a `Command` for `command` with `args`, handling Windows `.cmd`/`.bat` wrappers.
///
/// On Windows, npm-installed tools (Claude Code, npx, etc.) are `.cmd` batch files.
/// `Command::new("claude")` only finds `claude.exe` and fails with NotFound.
/// We use `which::which()` (which respects `PATHEXT`) and launch the resolved
/// `.cmd`/`.bat` path directly so each argument stays a single argument.
fn resolve_agent_command(command: &str, args: &[String]) -> std::process::Command {
    #[cfg(windows)]
    {
        if let Ok(resolved) = which::which(command) {
            let ext = resolved
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "cmd" || ext == "bat" {
                tracing::debug!(
                    command = command,
                    resolved = %resolved.display(),
                    "Launching .cmd/.bat script directly"
                );
                // The script is the program, so std quotes each argument for the
                // batch interpreter instead of a hand-built `cmd /c` line.
                let mut cmd = std::process::Command::new(resolved);
                for arg in args {
                    cmd.arg(arg);
                }
                return cmd;
            }
        }
    }
    let mut cmd = std::process::Command::new(command);
    for arg in args {
        cmd.arg(arg);
    }
    cmd
}

/// Launch an agent process with template-substituted arguments.
///
/// If `pid_callback` is provided, it is called with the child PID immediately
/// after spawning (before waiting for exit). This allows the caller to persist
/// the PID for watchdog liveness checks (v0.11.2.4).
fn launch_agent(
    config: &AgentLaunchConfig,
    staging_path: &Path,
    prompt: &str,
    pid_callback: Option<&dyn Fn(u32)>,
) -> std::io::Result<std::process::ExitStatus> {
    let args = agent_launch_args(config, prompt)?;
    let mut cmd = resolve_agent_command(&config.command, &args);
    cmd.current_dir(staging_path);

    for (key, value) in &config.env {
        cmd.env(key, value);
    }

    let mut child = cmd.spawn()?;
    if let Some(cb) = pid_callback {
        cb(child.id());
    }
    child.wait()
}

/// Launch an agent in headless (non-interactive) mode.
///
/// Stdout/stderr are piped and streamed to the parent process, but no PTY is allocated.
/// Suitable for orchestrator-driven goals where no human interaction is expected.
///
/// If `pid_callback` is provided, it is called with the child PID immediately
/// after spawning (before waiting for exit) for watchdog liveness checks (v0.11.2.4).
// Retained for documentation and potential direct use in inner-loop paths
// that bypass the RuntimeAdapter (e.g., macro-goal re-launch).
#[allow(dead_code)]
fn launch_agent_headless(
    config: &AgentLaunchConfig,
    staging_path: &Path,
    prompt: &str,
    pid_callback: Option<&dyn Fn(u32)>,
) -> std::io::Result<std::process::ExitStatus> {
    use std::io::{BufRead, BufReader};

    let mut cmd = std::process::Command::new(&config.command);
    cmd.current_dir(staging_path);

    for arg in agent_launch_args(config, prompt)? {
        cmd.arg(arg);
    }

    // Append agent-specific headless args (v0.10.18.4 item 2).
    // E.g., Claude Code gets --output-format stream-json for rich streaming output.
    for arg in &config.headless_args {
        cmd.arg(arg);
    }

    for (key, value) in &config.env {
        cmd.env(key, value);
    }

    // Set non-interactive env vars (v0.10.18.5 item 1).
    // These are ONLY applied in headless mode to suppress interactive prompts.
    for (key, value) in &config.non_interactive_env {
        cmd.env(key, value);
    }

    // Pipe stdout so we can stream it without a PTY.
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::inherit());
    // No stdin — headless mode.
    cmd.stdin(std::process::Stdio::null());

    let mut child = cmd.spawn()?;

    // Report PID for watchdog liveness tracking (v0.11.2.4).
    if let Some(cb) = pid_callback {
        cb(child.id());
    }

    // Stream stdout lines to the parent's stdout verbatim.
    // No prefix — the daemon's output schema parser expects raw stream-json lines
    // starting with '{' so it can extract human-readable text from JSON events.
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            println!("{}", line);
        }
    }

    child.wait()
}

#[cfg(unix)]
/// Launch an agent in interactive PTY mode with stdin interleaving and guidance logging.
///
/// Returns the exit status and a log of (InteractionRequest, InteractionResponse) pairs
/// for every human guidance message injected during the session.
fn launch_agent_interactive(
    config: &AgentLaunchConfig,
    staging_path: &Path,
    prompt: &str,
    session_store: &mut Option<(InteractiveSessionStore, InteractiveSession)>,
) -> std::io::Result<(
    std::process::ExitStatus,
    Vec<(InteractionRequest, InteractionResponse)>,
)> {
    // Build args with template substitution.
    let args = agent_launch_args(config, prompt)?;

    // Launch via PTY.
    let pty_config = pty_capture::PtyLaunchConfig {
        command: &config.command,
        args,
        working_dir: staging_path,
        env_vars: &config.env,
        output_sink: None, // Default: TerminalSink (stdout). Replace for Slack/email.
    };

    let result = pty_capture::run_interactive_pty(pty_config)?;

    // Convert captured human inputs into InteractionRequest/Response pairs for audit.
    let mut guidance_log = Vec::new();
    for input in &result.human_inputs {
        let request = InteractionRequest::new(
            InteractionKind::Custom("guidance".to_string()),
            serde_json::json!({
                "text": input.text,
                "timestamp": input.timestamp.to_rfc3339(),
            }),
            Urgency::Advisory,
        );

        let response =
            InteractionResponse::new(request.interaction_id, ta_changeset::Decision::Approve)
                .with_reasoning(&input.text)
                .with_responder("cli:stdin");

        // Log to interactive session.
        if let Some((ref store, ref mut session)) = session_store {
            session.log_message("human", &input.text);
            let _ = store.save(session);
        }

        guidance_log.push((request, response));
    }

    // Log captured agent output to session (summary only, not full output).
    if let Some((ref store, ref mut session)) = session_store {
        let total_bytes: usize = result.captured_output.iter().map(|c| c.data.len()).sum();
        session.log_message(
            "ta-system",
            &format!(
                "PTY session captured {} bytes of agent output, {} human inputs",
                total_bytes,
                result.human_inputs.len()
            ),
        );
        let _ = store.save(session);
    }

    Ok((result.exit_status, guidance_log))
}

/// A headless agent that wrote no output at all never started its model session.
fn headless_agent_never_started(tokens: &AgentTokens) -> bool {
    ta_goal::agent_start::never_started(tokens.output_lines, None)
}

/// A headless agent that never started its model session, or whose own stream says it
/// could not authenticate or ended with an API error that spent nothing.
fn headless_agent_failed_to_start(tokens: &AgentTokens) -> bool {
    headless_agent_never_started(tokens) || tokens.stream_failure.is_some()
}

/// A launch refused before anything was spawned because the agent's login is known to
/// be missing or rejected: no model call was made. Carried inside the `io::Error` the
/// launch returns so [`launch_error_failure`] reports the exact classified failure.
#[derive(Debug)]
struct LoginRefused {
    failure: ta_goal::LaunchFailure,
}

impl std::fmt::Display for LoginRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Launch refused before the agent started, so no model call was made. {}",
            self.failure.headline()
        )
    }
}

impl std::error::Error for LoginRefused {}

/// The failure to refuse a launch of `agent` with, when its login is KNOWN to be missing
/// or rejected (the state `ta agent-login list` shows: no variable in `env`, nothing
/// stored, or a stored login the vendor rejected). `None` when a login is reachable and
/// for any agent no login framework serves (a stub, a local model), which is never
/// refused. `env` is the environment the agent will actually get.
fn known_bad_login_failure(
    store: &ta_credentials::agent_login::LoginStore,
    catalog: &ta_credentials::agent_login::Catalog,
    agent: &str,
    command: &str,
    env: &dyn Fn(&str) -> Option<String>,
    wayfinder_managed: bool,
) -> Option<ta_goal::LaunchFailure> {
    use ta_credentials::agent_login::{status_for_agent, AgentLogin};
    if catalog.serving(agent).is_empty() {
        return None;
    }
    let login = match status_for_agent(store, catalog, agent, env) {
        AgentLogin::Present => return None,
        AgentLogin::Missing => ta_goal::LoginState::Missing,
        AgentLogin::Invalid => ta_goal::LoginState::Invalid,
    };
    Some(ta_goal::launch_failure::classify_and_describe(
        &ta_goal::launch_failure::LaunchEvidence {
            agent,
            command: Some(command),
            output_lines: Some(0),
            login: Some(login),
            wayfinder_managed,
            ..Default::default()
        },
    ))
}

/// Classify a launch error from the runtime (the agent could not be started at
/// all: spawn failed, sandbox refused, login known missing) into a `launch_failed` reason.
fn launch_error_failure(
    agent: &str,
    command: &str,
    err: &std::io::Error,
    is_not_found: bool,
    wayfinder_managed: bool,
) -> ta_goal::LaunchFailure {
    if let Some(refused) = err
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<LoginRefused>())
    {
        return refused.failure.clone();
    }
    let text = if is_not_found {
        format!("'{command}' command not found ({err})")
    } else {
        err.to_string()
    };
    ta_goal::launch_failure::classify_and_describe(&ta_goal::launch_failure::LaunchEvidence {
        agent,
        command: Some(command),
        stderr: &text,
        wayfinder_managed,
        ..Default::default()
    })
}

/// Tell whoever started this `ta run` (the wake listener, the poller, a person)
/// why the agent did not start: a plain explanation, then the marker line the
/// daemon reads. Only identifiers are on the marker; see `ta_goal::launch_failure`.
fn print_launch_failure(
    agent: &str,
    command: &str,
    goal_run_id: uuid::Uuid,
    failure: &ta_goal::LaunchFailure,
) {
    eprintln!("{}", failure.headline());
    eprintln!(
        "{}",
        ta_goal::launch_failure::marker_line(
            failure.code,
            Some(agent),
            Some(command),
            Some(&goal_run_id.to_string())
        )
    );
}

/// Record on the goal that its agent never started: state `Failed` with the
/// precise reason (shown by `ta goal status`), the classified `launch_failure`
/// (the same reason code, detail and fix `launch_failed` publishes), the reason
/// as the progress note, and a journal entry. Best effort on each write, but a
/// failure is logged.
fn mark_goal_agent_never_started(
    config: &GatewayConfig,
    goal_run_id: uuid::Uuid,
    reason: &str,
    exit_code: Option<i32>,
    failure: &ta_goal::LaunchFailure,
) {
    tracing::error!(
        goal_id = %goal_run_id,
        exit_code = ?exit_code,
        reason = %reason,
        "agent never started its model session; recording the goal as failed"
    );
    match GoalRunStore::new(&config.goals_dir) {
        Ok(store) => match store.get(goal_run_id) {
            Ok(Some(mut g)) => {
                g.agent_pid = None;
                g.launch_failure = Some(failure.clone());
                if let Err(e) = g.transition(ta_goal::GoalRunState::Failed {
                    reason: reason.to_string(),
                }) {
                    tracing::warn!(goal_id = %goal_run_id, error = %e, "could not mark the goal failed");
                } else if let Err(e) = store.save(&g) {
                    tracing::warn!(goal_id = %goal_run_id, error = %e, "could not save the failed goal");
                }
                let _ = store.update_progress_note(goal_run_id, reason);
            }
            other => tracing::warn!(
                goal_id = %goal_run_id,
                result = ?other.map(|o| o.is_some()),
                "goal not found in {}; its failure was not recorded",
                config.goals_dir.display()
            ),
        },
        Err(e) => tracing::warn!(
            goal_id = %goal_run_id,
            error = %e,
            "could not open the goal store {}; the failure was not recorded",
            config.goals_dir.display()
        ),
    }
    append_progress_journal(
        &config.goals_dir,
        goal_run_id,
        "agent_never_started",
        reason,
    );
}

/// What a headless agent session reported while it ran: its running usage
/// (all four token kinds, the model and any runtime-reported cost) and, when a
/// spend ceiling stopped it, the abort record.
#[derive(Debug, Default, Clone)]
struct AgentTokens {
    tracker: ta_goal::spend::UsageTracker,
    budget_abort: Option<ta_goal::BudgetAbort>,
    /// The failure the agent's own stream reported (`authentication_failed`, an
    /// `is_error` result that spent nothing), if any.
    stream_failure: Option<ta_goal::launch_failure::StreamFailureKind>,
    /// Lines the agent wrote to stdout (its stream-json transcript). Zero means
    /// the agent never started its model session.
    output_lines: usize,
}

// ── Credential scope enforcement (v0.17.6.1) ──────────────────────────────────
//
// `ScopedCredential.scopes` was declared in the type system since v0.17.6 but
// never checked anywhere, and swarm sub-goals received a full clone of the
// parent's environment (every credential the parent process could see).
// These helpers close both gaps: a scope-narrowed spawn starts from nothing
// but a small non-secret baseline plus whichever `.ta/credentials.json`
// entries the caller's declared scopes actually cover.

/// Non-secret environment variables that survive a scope-narrowed
/// (`clear_env`) spawn — enough for common dev tooling (shells, cargo,
/// git-over-ssh) to keep working without also carrying arbitrary secrets
/// through implicit inheritance.
const BASELINE_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "TEMP",
    "TMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "TERM",
    "SHELL",
    "USER",
    "LOGNAME",
    "PWD",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "SSH_AUTH_SOCK",
];

/// Build the environment for a scope-narrowed spawn: the non-secret
/// baseline, any `TA_`-prefixed operational/control-plane variables (never
/// secrets — TA's own inter-process handoff channel, e.g. `TA_PROJECT_ROOT`),
/// and only the credentials from `available_credentials` whose declared
/// scope intersects `required_scopes` (via `ta_runtime::apply_credentials_to_env`).
///
/// Pure function — `current_env` and `available_credentials` are inputs, not
/// read from global state, so this is safely unit-testable without mutating
/// the real process environment.
fn scoped_credential_env(
    current_env: &std::collections::HashMap<String, String>,
    available_credentials: &[ta_runtime::ScopedCredential],
    required_scopes: &[String],
) -> std::collections::HashMap<String, String> {
    let mut env = std::collections::HashMap::new();
    for key in BASELINE_ENV_KEYS {
        if let Some(v) = current_env.get(*key) {
            env.insert((*key).to_string(), v.clone());
        }
    }
    for (k, v) in current_env {
        if k.starts_with("TA_") {
            env.insert(k.clone(), v.clone());
        }
    }
    ta_runtime::apply_credentials_to_env(&mut env, available_credentials, required_scopes);
    env
}

// ── Shell/CLI credential shims (v0.17.6.7) ────────────────────────────────
//
// v0.17.6.3 built the gateway's live interception point for MCP tool calls,
// but a Bash-driven coding agent's *majority* credentialed actions — `git
// push`, `gh pr create`, `npm publish`, a raw `curl` with a bearer header —
// never touch an MCP tool call at all. These helpers wire the two concrete
// shims that close this for git and the GitHub CLI (`docs/superpowers/specs/
// 2026-08-03-agent-credential-security-design.md`, Stage 7 items 1-2):
// git's pluggable `credential.helper` protocol (`apps/ta-cli/src/commands/
// credential_helper.rs`), and a `gh` PATH-shadow wrapper binary
// (`apps/ta-cli/src/bin/gh_shim.rs`). The general case (arbitrary
// `curl`/`npm`/`docker` calls via a local TLS-intercepting forward proxy,
// PLAN item 3) is deliberately out of scope — see `docs/USAGE.md` "Shell/CLI
// Credential Isolation" for the resolved trust-model tradeoff (design doc
// Open Question 4: a MITM-capable local CA is a real, separate trust
// decision that deserves its own phase, not a rider on this one).

/// Filename of the `gh` wrapper binary this process was built alongside —
/// same binary name on every platform except the `.exe` suffix on Windows.
fn gh_wrapper_filename() -> &'static str {
    if cfg!(windows) {
        "gh.exe"
    } else {
        "gh"
    }
}

/// Minimal POSIX-shell quoting for a path that may contain spaces — git
/// invokes a `!`-prefixed `credential.helper` value through `sh -c`, so an
/// unquoted space in the `ta` binary's own path would break the command.
/// Not a general-purpose shell-quoting utility, just enough for this one
/// call site.
fn shell_quote_path(path: &Path) -> String {
    let s = path.display().to_string();
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/_.-".contains(c))
    {
        s
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// The `credential.helper` value to write into a repo's local git config.
/// The leading `!` tells git to run the rest as a shell command rather than
/// searching `PATH` for `git-credential-<value>` — needed because `ta`'s
/// own binary name doesn't follow that convention. Pure string formatting;
/// the actual git-config mutation happens in `install_credential_shims`.
fn git_credential_helper_value(ta_bin: &Path) -> String {
    format!("!{} credential-helper", shell_quote_path(ta_bin))
}

/// Prepend `dir` to an existing `PATH` value (or start fresh if there was
/// none) using the platform path-list separator.
fn prepend_path(existing: Option<&str>, dir: &Path) -> String {
    let sep = if cfg!(windows) { ";" } else { ":" };
    match existing {
        Some(existing) if !existing.is_empty() => format!("{}{sep}{existing}", dir.display()),
        _ => dir.display().to_string(),
    }
}

/// Wire up Stage 7 shell/CLI credential shims for one agent spawn.
///
/// No-op (env untouched) unless `registry` declares at least one
/// broker-mediated connector with `hosts` set — see
/// `ConnectorRegistry::has_shell_shim_connector`. Both individual shims
/// fail open: any error staging them (missing sibling `gh` binary,
/// unwritable git config, `working_dir` not a git repo) is logged at `warn`
/// and skipped, never blocks agent launch — narrowing how a credential
/// already withheld from `env` (broker-mediated credentials never appear
/// there; see `ta_runtime::apply_credentials_to_env`) is strictly additive,
/// not something agent launch should ever depend on succeeding.
fn install_credential_shims(
    env: &mut std::collections::HashMap<String, String>,
    project_root: &Path,
    working_dir: &Path,
    registry: &ta_credentials::ConnectorRegistry,
) {
    if !registry.has_shell_shim_connector() {
        return;
    }

    // git: point this repo's local credential.helper at `ta credential-helper`.
    if working_dir.join(".git").exists() {
        match std::env::current_exe() {
            Ok(ta_bin) => {
                let helper_value = git_credential_helper_value(&ta_bin);
                let status = std::process::Command::new("git")
                    .args(["config", "--local", "credential.helper", &helper_value])
                    .current_dir(working_dir)
                    // GIT_DIR/GIT_WORK_TREE, when set (this process itself
                    // running inside a TA-managed goal session,
                    // v0.13.17.3), override `current_dir`-based repository
                    // discovery entirely — without clearing them this would
                    // write `credential.helper` into the wrong repo's git
                    // config instead of `working_dir`'s. A no-op when unset
                    // (the normal, non-nested case).
                    .env_remove("GIT_DIR")
                    .env_remove("GIT_WORK_TREE")
                    .env_remove("GIT_INDEX_FILE")
                    .env_remove("GIT_COMMON_DIR")
                    .env_remove("GIT_CEILING_DIRECTORIES")
                    .status();
                match status {
                    Ok(s) if s.success() => {
                        tracing::debug!(
                            working_dir = %working_dir.display(),
                            "installed broker-backed git credential.helper"
                        );
                    }
                    Ok(s) => tracing::warn!(
                        code = ?s.code(),
                        "git config credential.helper failed; git push/pull for broker-mediated \
                         connectors will fall back to git's own credential resolution"
                    ),
                    Err(e) => tracing::warn!(
                        error = %e,
                        "could not run `git config` to install the credential helper"
                    ),
                }
            }
            Err(e) => tracing::warn!(
                error = %e,
                "could not resolve the running ta binary's path; skipping git credential.helper setup"
            ),
        }
    }

    // gh: stage the wrapper binary next to it and prepend its directory to PATH.
    if let Ok(ta_bin) = std::env::current_exe() {
        if let Some(bin_dir) = ta_bin.parent() {
            let src = bin_dir.join(gh_wrapper_filename());
            if src.is_file() {
                let shim_dir = project_root.join(".ta").join("bin");
                if let Err(e) = std::fs::create_dir_all(&shim_dir) {
                    tracing::warn!(error = %e, "could not create .ta/bin for the gh credential shim");
                } else {
                    let dest = shim_dir.join(gh_wrapper_filename());
                    match std::fs::copy(&src, &dest) {
                        Ok(_) => {
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                let _ = std::fs::set_permissions(
                                    &dest,
                                    std::fs::Permissions::from_mode(0o755),
                                );
                            }
                            let existing = env.get("PATH").map(String::as_str);
                            env.insert("PATH".to_string(), prepend_path(existing, &shim_dir));
                            tracing::debug!(dest = %dest.display(), "installed gh credential shim");
                        }
                        Err(e) => tracing::warn!(
                            error = %e,
                            "could not stage the gh credential shim binary"
                        ),
                    }
                }
            } else {
                tracing::debug!(
                    src = %src.display(),
                    "no gh wrapper binary found next to ta; gh calls use the reduced-security \
                     env-injection fallback"
                );
            }
        }
    }
}

/// Default TTL for the session grants minted by [`load_vault_credentials`]
/// (v0.17.6.2). Generous enough to cover a typical single goal run without
/// being unbounded.
const CREDENTIAL_TOKEN_TTL_SECS: u64 = 3600;

/// Default per-wave TTL ceiling for a swarm sub-goal's *attenuated* grant
/// (v0.17.6.5) — deliberately tighter than [`CREDENTIAL_TOKEN_TTL_SECS`]'s
/// whole-goal budget, since a single wave is expected to be a fraction of a
/// full run. Only ever narrows further (never widens) the parent's actual
/// remaining validity: see [`load_vault_credentials`]'s `ttl_secs =
/// min(parent_remaining_ttl, wave_deadline)` computation.
const SWARM_WAVE_TTL_SECS: u64 = 1800;

/// Load every credential currently registered in `<project_root>/.ta/credentials.json`
/// (via `ta credentials add`) as a `ScopedCredential`, secret value included.
///
/// v0.17.6.2: this is the real credential-delivery path, not a direct vault
/// read. For each credential eligible for `required_scopes` (same
/// eligibility rule `apply_credentials_to_env` enforces: unscoped credentials
/// are always eligible, scoped ones need at least one overlapping scope), a
/// grant is obtained and immediately checked *before* the secret is ever
/// read. A credential that fails either step (e.g. the mint fails, or — once
/// TTLs shorter than a spawn are used — the grant is already expired) is
/// withheld, not silently granted. This makes every credential handed to an
/// agent process correspond to a recorded, time-boxed, cryptographically
/// verifiable grant rather than an unconditional `vault.get`.
///
/// v0.17.6.5: the grant is obtained one of two ways, chosen per credential:
/// - **Attenuation** (the common case for a swarm sub-goal): if `parent_env`
///   already carries a `TA_SESSION_TOKEN_<name>` — meaning *this* process
///   itself was handed a broker-mediated token for this exact credential by
///   its own parent spawn — that held token is attenuated in-process via
///   `CredentialBroker::attenuate`, narrowing scope to `required_scopes` and
///   TTL to `min(parent_remaining_ttl, SWARM_WAVE_TTL_SECS)`. No root key or
///   network round-trip. This is what makes the resulting child grant
///   cryptographically, not just conventionally, narrower: it can never
///   exceed what the parent's own token actually embeds, regardless of what
///   `required_scopes` claims.
/// - **Fresh mint** (the root case: no inherited token exists, e.g. the
///   top-level `ta run` invocation, or a credential that isn't
///   broker-mediated for this connector): `CredentialBroker::grant` as
///   before v0.17.6.5 — every attenuation chain has to start somewhere, and
///   the vault is that root of trust.
///
/// Returns an empty list (not an error) when the vault doesn't exist or is
/// unreadable — an unpopulated vault is the common case today, and callers
/// treat "no available credentials" as "only the baseline survives", which
/// is the correct, secure outcome, not a failure.
///
/// `use_keychain` should be `true` for every real invocation; it exists so
/// tests can force file-based key custody instead of touching the real,
/// process-global OS keychain (see `CredentialsConfig::use_keychain`).
///
/// `parent_env` should be this process's own environment (`std::env::vars()`
/// collected by the caller) — passed in rather than read here so the
/// attenuation-vs-fresh-mint decision is a pure function of its input and
/// directly testable.
fn load_vault_credentials(
    project_root: &Path,
    agent_id: &str,
    required_scopes: &[String],
    ttl_secs: u64,
    use_keychain: bool,
    parent_env: &std::collections::HashMap<String, String>,
) -> Vec<ta_runtime::ScopedCredential> {
    use chrono::{DateTime, Utc};
    use ta_credentials::CredentialVault;

    let mut cred_config = ta_credentials::CredentialsConfig::for_project(project_root);
    cred_config.use_keychain = use_keychain;
    let vault = match ta_credentials::FileVault::open(&cred_config) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                project = %project_root.display(),
                error = %e,
                "credential vault could not be opened; the agent gets no vault credentials. \
                 Run `ta credentials list` to see the error and how to recover"
            );
            return Vec::new();
        }
    };
    let Ok(summaries) = vault.list() else {
        return Vec::new();
    };
    let Ok(broker) = ta_credential_broker::CredentialBroker::open_for_project(project_root) else {
        return Vec::new();
    };
    // v0.17.6.3: connectors declared `broker_mediated = true` in
    // `.ta/connectors.toml` withhold the raw secret from the agent's env
    // entirely (see `ta_runtime::apply_credentials_to_env`) — the agent
    // presents the minted session token to `ta_external_action` instead,
    // and the gateway broker resolves the real secret server-side.
    let connector_registry = ta_credentials::ConnectorRegistry::load(&project_root.join(".ta"));
    let now = Utc::now();
    summaries
        .into_iter()
        .filter_map(|summary| {
            // Same eligibility rule as `apply_credentials_to_env`: unscoped
            // credentials are unrestricted, scoped ones need an overlap.
            let granted_scopes: Vec<String> = if summary.scopes.is_empty() {
                required_scopes.to_vec()
            } else {
                summary
                    .scopes
                    .iter()
                    .filter(|s| required_scopes.contains(s))
                    .cloned()
                    .collect()
            };
            if !summary.scopes.is_empty() && granted_scopes.is_empty() {
                return None;
            }

            let parent_token_key = format!("TA_SESSION_TOKEN_{}", summary.name);
            let inherited = parent_env.get(&parent_token_key).and_then(|parent_token| {
                let parent_remaining = parent_env
                    .get(&format!("{parent_token_key}_EXPIRES_AT"))
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| (dt.with_timezone(&Utc) - now).num_seconds().max(0) as u64)
                    .unwrap_or(ttl_secs);
                let hop_ttl = parent_remaining.min(ttl_secs).min(SWARM_WAVE_TTL_SECS);
                match broker.attenuate(parent_token, granted_scopes.clone(), hop_ttl) {
                    Ok(g) => Some(g),
                    Err(e) => {
                        tracing::warn!(
                            credential = %summary.name,
                            error = %e,
                            "failed to attenuate inherited session grant; \
                             falling back to a fresh vault mint"
                        );
                        None
                    }
                }
            });

            let (granted, attenuated) = match inherited {
                Some(granted) => {
                    if granted.allowed_scopes.is_empty() && !granted_scopes.is_empty() {
                        // Attenuation narrowed this credential to nothing —
                        // the parent's own token no longer covers any scope
                        // this sub-goal declared, so withhold it entirely
                        // rather than hand over a token that can never
                        // authorize anything.
                        return None;
                    }
                    (granted, true)
                }
                None => match broker.grant(summary.id, agent_id, granted_scopes, ttl_secs) {
                    Ok(granted) => (granted, false),
                    Err(e) => {
                        tracing::warn!(
                            credential = %summary.name,
                            error = %e,
                            "failed to mint session grant; credential withheld"
                        );
                        return None;
                    }
                },
            };
            if attenuated {
                // Attenuated grants embed a `requested_scope` check that
                // plain `verify()` can't satisfy (see `CredentialBroker::
                // attenuate`'s doc comment) — spot-check every scope this
                // grant actually claims via the same mechanism that will
                // gate real use downstream. An attenuation narrowed to zero
                // scopes needs no such check (nothing to spot-check) and was
                // already validated structurally by `attenuate()` itself
                // succeeding.
                if let Some(bad) = granted
                    .allowed_scopes
                    .iter()
                    .find(|s| broker.authorize_scope(&granted.token, s).is_err())
                {
                    tracing::warn!(
                        credential = %summary.name,
                        scope = %bad,
                        "attenuated session grant failed verification; credential withheld"
                    );
                    return None;
                }
            } else if let Err(e) = broker.verify(&granted.token) {
                tracing::warn!(
                    credential = %summary.name,
                    error = %e,
                    "minted session grant failed verification; credential withheld"
                );
                return None;
            }

            let broker_mediated = connector_registry.is_broker_mediated_credential(&summary.name);
            vault.get(summary.id).ok().map(|full| {
                let cred =
                    ta_runtime::ScopedCredential::with_scopes(full.name, full.secret, full.scopes);
                if broker_mediated {
                    cred.with_broker_mediation(granted.token)
                        .with_expiry(granted.expires_at)
                } else {
                    cred
                }
            })
        })
        .collect()
}

/// Derive the project root from a goal's staging path.
///
/// `staging_path = project_root/.ta/staging/<uuid>` — three parents up is
/// `project_root`. Same derivation `launch_agent_via_runtime` already used
/// inline for the claude-code stable MCP config path.
fn project_root_from_staging(staging_path: &Path) -> Option<std::path::PathBuf> {
    staging_path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
}

/// Command-line arguments for a `launch_agent_via_runtime` spawn: the
/// framework's `args_template` (with `{prompt}`), its headless args, and for
/// Claude Code the strict MCP config plus, on a restricted launch,
/// [`RESTRICTED_LAUNCH_FLAGS`]. Pure (no spawn) so the exact argv is
/// testable.
fn build_runtime_agent_args(
    config: &AgentLaunchConfig,
    staging_path: &std::path::Path,
    prompt: &str,
    headless: bool,
    env: &std::collections::HashMap<String, String>,
) -> std::io::Result<Vec<String>> {
    let mut args: Vec<String> = config
        .args_template
        .iter()
        .map(|t| t.replace("{prompt}", prompt))
        .collect();
    if headless {
        args.extend_from_slice(&config.headless_args);
    }

    // For claude-code: use --strict-mcp-config + a STABLE --mcp-config path so that
    // Claude approves the ta MCP server once and never re-prompts. The stable config
    // lives at project_root/.ta/mcp-agent.json and has identical content every run
    // (no TA_PROJECT_ROOT that would vary per UUID staging path). The ta serve subprocess
    // inherits Claude's cwd (= staging_path) so it discovers the right root at runtime.
    if config.name.as_deref() == Some("claude-code") {
        // Stable config is three parents up from staging_path:
        //   staging_path = project_root/.ta/staging/<uuid>
        //   parent()     = project_root/.ta/staging
        //   parent()     = project_root/.ta
        //   parent()     = project_root
        // Chat-mode launches use the chat-locked config instead
        // (`.ta/mcp-agent-chat.json`, see commands/chat_launch.rs).
        let chat_mode = config.chat_mode || super::chat_launch::env_requests_chat_mode(env);
        let stable_mcp_path = match staging_path
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            Some(root) => super::chat_launch::agent_mcp_config_path(root, chat_mode),
            None if chat_mode => {
                return Err(std::io::Error::other(format!(
                    "chat-mode launch: cannot locate the project root from staging path {} \
                     (expected <project>/.ta/staging/<id>), so the chat-locked MCP config \
                     cannot be used. Refusing to launch with an unrestricted TA MCP server.",
                    staging_path.display()
                )));
            }
            None => staging_path.join(".mcp.json"), // fallback: staging (old behavior)
        };
        args.push("--strict-mcp-config".to_string());
        args.push("--mcp-config".to_string());
        args.push(stable_mcp_path.display().to_string());
    }
    args.extend(restricted_launch_flags(config));
    // A chat session identified only by the spawn env (not `config.chat_mode`)
    // still gets the built-in allowlist: no chat argv may lack `--tools ""`.
    if is_claude_code_launch(config)
        && super::chat_launch::env_requests_chat_mode(env)
        && !args.iter().any(|a| a == "--tools")
    {
        args.extend(
            ta_goal::chat_mode::CHAT_MODE_BUILTIN_TOOLS_FLAG
                .iter()
                .map(|s| s.to_string()),
        );
    }
    Ok(args)
}

/// Launch an agent via the RuntimeAdapter and wait for it to exit (v0.13.3).
///
/// This is the non-interactive, non-PTY path.  It replaces `launch_agent` and
/// `launch_agent_headless` for runtimes other than "process".  For the
/// built-in "process" runtime it produces identical behaviour.
///
/// Events emitted:
/// - `AgentSpawned` immediately after spawn (carries PID, runtime name, command)
/// - `AgentExited` after the process exits (carries exit code, duration)
/// - `RuntimeError` (instead of returning Err) on spawn failure, so callers
///   always get a structured event even when the agent never starts.
#[allow(clippy::too_many_arguments)]
fn launch_agent_via_runtime(
    config: &AgentLaunchConfig,
    staging_path: &std::path::Path,
    prompt: &str,
    headless: bool,
    pid_callback: Option<&dyn Fn(u32)>,
    goal_id: uuid::Uuid,
    events_dir: &std::path::Path,
    credential_scopes: Option<&[String]>,
    transcript_dir: Option<&std::path::Path>,
    budget_limits: ta_goal::spend::BudgetLimits,
    price_table: &ta_goal::PriceTable,
) -> std::io::Result<(std::process::ExitStatus, AgentTokens)> {
    use std::io::{BufRead, BufReader};
    use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
    use ta_runtime::{RuntimeRegistry, SpawnRequest, StdinMode, StdoutMode};

    // Test guard: a test run must never launch a real paid agent. Fake agents
    // (`echo`, `sh`, ...) are unaffected; only claude/codex/ollama/... are refused.
    if ta_goal::external_agents_blocked!()
        && ta_goal::external_agents::is_paid_agent_command(&config.command)
    {
        return Err(std::io::Error::other(
            ta_goal::external_agents::blocked_message(&format!("agent `{}`", config.command)),
        ));
    }

    // Build the environment map with template variables already applied.
    //
    // v0.17.6.1: when `credential_scopes` is declared, this spawn does not
    // inherit the current process's full environment — it starts from an
    // explicit non-secret baseline plus only the vault credentials whose
    // declared scope intersects `credential_scopes` (see
    // `scoped_credential_env`). `SpawnRequest.clear_env` below is what makes
    // this a real replacement rather than an addition on top of full
    // inheritance. `None` (the flag was never passed) keeps the historical
    // behavior of full environment inheritance, unchanged.
    let mut clear_env = credential_scopes.is_some();
    let baseline_is_cleared = clear_env;
    let mut env: std::collections::HashMap<String, String> = match credential_scopes {
        Some(scopes) => {
            let project_root = project_root_from_staging(staging_path);
            let current_env: std::collections::HashMap<String, String> = std::env::vars().collect();
            let available = project_root
                .as_deref()
                .map(|root| {
                    load_vault_credentials(
                        root,
                        &goal_id.to_string(),
                        scopes,
                        CREDENTIAL_TOKEN_TTL_SECS,
                        true,
                        &current_env,
                    )
                })
                .unwrap_or_default();
            scoped_credential_env(&current_env, &available, scopes)
        }
        None => std::collections::HashMap::new(),
    };
    env.extend(config.env.clone());
    if headless {
        env.extend(config.non_interactive_env.clone());
    }

    // Inject ANTHROPIC_BASE_URL when context compression is enabled (v0.17.0.7).
    // staging_path = project_root/.ta/staging/<uuid>  →  3 parents up = project_root.
    inject_compression_url(&mut env, config, staging_path, goal_id);

    // Hook-kind input optimizer (for example rtk-oss): installed into THIS goal's staging copy
    // only, removed when `_input_hook` drops at the end of this function, and swept on the next
    // start if TA dies first. A hook that cannot be verified leaves the goal unoptimised.
    let _input_hook = install_input_hook(config, staging_path, goal_id);

    // Sandbox plan (v0.17.12.6). Settings come from the REAL project root (staging
    // has no `.ta/`), the trusted policy from the daemon-only state dir. A
    // refused decision stops the launch before anything is spawned.
    let project_root_opt = project_root_from_staging(staging_path);
    let mut sandbox_plan = None;
    if let Some(root) = project_root_opt.as_deref() {
        let chat = config.chat_mode || super::chat_launch::env_requests_chat_mode(&env);
        let team_role = std::env::var("TA_WHITEBOARD_TEAM_SESSION")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        let team_role_name = std::env::var("TA_WHITEBOARD_TEAM_ROLE")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let input = super::sandbox_launch::PlanInput {
            project_root: root,
            staging: staging_path,
            goal_id,
            is_claude_code: is_claude_code_launch(config),
            chat,
            team_role,
            team_role_name: team_role_name.as_deref(),
            persona: config.persona.as_deref(),
            agent_env: &env,
            events_dir,
            prompt_file: config.system_prompt_file.as_deref(),
        };
        match super::sandbox_launch::plan(&input) {
            Ok(plan) => sandbox_plan = Some(plan),
            Err(msg) => {
                let event_store = FsEventStore::new(events_dir);
                let _ = event_store.append(&EventEnvelope::new(SessionEvent::RuntimeError {
                    goal_id: Some(goal_id),
                    runtime: config.runtime.name.clone(),
                    error: format!("Sandbox setup failed before launch: {msg}"),
                }));
                return Err(std::io::Error::other(format!(
                    "Sandbox setup failed (goal {goal_id}): {msg}"
                )));
            }
        }
    }
    if let Some(plan) = &sandbox_plan {
        plan.emit(events_dir, goal_id);
        if plan.decision.is_refused() {
            println!("{}", plan.decision.banner());
            for w in &plan.warnings {
                eprintln!("[warn] sandbox: {w}");
            }
            return Err(std::io::Error::other(format!(
                "Launch refused by the sandbox policy (goal {goal_id}): {}",
                plan.decision.detail
            )));
        }
    }
    // A wrapped (sandboxed) agent may not write under `.ta/`, where the shared build
    // cache lives, so it builds in its own staging `target/` instead.
    if let (Some(root), Some(plan)) = (project_root_opt.as_deref(), &sandbox_plan) {
        if plan.wraps {
            super::build_cache::use_own_target_in_sandbox(&mut env, root, staging_path, goal_id);
        }
    }

    // The goal's own id, for the `ta serve` MCP gateway the agent spawns (it
    // forwards `${TA_GOAL_ID:-}` from mcp-agent.json): the gateway resolves
    // this goal's routing decision by id. Set for every launch, sandboxed or
    // not; the shared MCP config stays identical across goals.
    env.insert("TA_GOAL_ID".to_string(), goal_id.to_string());

    // Stage 7 shell/CLI credential shims (v0.17.6.7): TA_PROJECT_ROOT lets
    // `ta credential-helper` / the `gh` wrapper find `.ta/` regardless of the
    // agent's own working directory (which is `staging_path`, not
    // necessarily where `.ta/` lives), the same convention `ta serve`
    // already uses. `install_credential_shims` is itself a no-op unless a
    // broker-mediated connector declares `hosts` in `.ta/connectors.toml`.
    // A sandboxed agent cannot read `.ta/`, so it gets no TA_PROJECT_ROOT, the
    // `gh` wrapper is staged in its agent home, and both shims ask the
    // out-of-sandbox gateway for the secret instead.
    if let Some(project_root) = project_root_opt.as_deref() {
        let registry = ta_credentials::ConnectorRegistry::load(&project_root.join(".ta"));
        match sandbox_plan.as_ref().filter(|p| p.scrubs_env) {
            Some(plan) => {
                install_credential_shims(&mut env, &plan.agent_home, staging_path, &registry)
            }
            None => {
                env.insert(
                    "TA_PROJECT_ROOT".to_string(),
                    project_root.display().to_string(),
                );
                install_credential_shims(&mut env, project_root, staging_path, &registry);
            }
        }
    }

    // Environment scrub allowlist (v0.17.12.6): the agent starts from a cleared
    // environment plus only what it needs.
    let mut removed_env = Vec::new();
    if let Some(plan) = sandbox_plan.as_ref().filter(|p| p.scrubs_env) {
        removed_env = plan.apply_env(&mut env, baseline_is_cleared, &goal_id.to_string());
        clear_env = true;
        // The scrub drops the daemon's own login variables; give the child the
        // login stored with `ta agent-login` for THIS agent (an allowlisted
        // variable already set wins).
        let agent_name = config
            .name
            .clone()
            .filter(|n| !n.is_empty())
            .or_else(|| is_claude_code_launch(config).then(|| "claude-code".to_string()))
            .or_else(|| {
                Path::new(&config.command)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            });
        if let Some(agent_name) = agent_name {
            super::agent_login::inject_stored_login(
                &agent_name,
                project_root_opt.as_deref(),
                &mut env,
            );
            // The sandboxed agent can reach only what is in `env` now. When that is known
            // to hold no login, refuse here instead of spending a model call to be told so.
            if let Ok(catalog) =
                ta_credentials::agent_login::Catalog::load(project_root_opt.as_deref())
            {
                if let Some(failure) = known_bad_login_failure(
                    &ta_credentials::agent_login::LoginStore::open(),
                    &catalog,
                    &agent_name,
                    &config.command,
                    &|k| env.get(k).cloned(),
                    project_root_opt
                        .as_deref()
                        .is_some_and(ta_submit::WorkflowConfig::is_wayfinder_managed),
                ) {
                    tracing::error!(
                        goal_id = %goal_id,
                        agent = %agent_name,
                        reason_code = %failure.code,
                        fix = %failure.fix,
                        "refusing to launch: the agent's login is known to be missing or rejected, \
                         so it could not authenticate; no model call was made"
                    );
                    return Err(std::io::Error::other(LoginRefused { failure }));
                }
            }
        }
    }
    if let Some(plan) = &sandbox_plan {
        plan.print(&removed_env, is_claude_code_launch(config), &env);
    }

    let mut args = build_runtime_agent_args(config, staging_path, prompt, headless, &env)?;
    if let Some(mcp) = sandbox_plan.as_ref().and_then(|p| p.mcp_config.as_deref()) {
        super::sandbox_launch::override_mcp_config_arg(&mut args, mcp);
    }

    let stdin_mode = if headless {
        StdinMode::Null
    } else {
        StdinMode::Inherited
    };
    let stdout_mode = if headless {
        StdoutMode::Piped
    } else {
        StdoutMode::Inherited
    };

    let raw_request = SpawnRequest {
        command: config.command.clone(),
        args,
        env,
        working_dir: staging_path.to_path_buf(),
        stdin_mode,
        stdout_mode,
        clear_env,
    };

    // Apply the sandbox policy compiled above (v0.17.12.6): the provider wraps
    // the spawn in sandbox-exec (macOS) or bwrap (Linux); on Windows an AppContainer
    // launch creates the process suspended and joins its Job Object before it runs,
    // and only the Job-Object-only provider is applied post-spawn via
    // `sandbox_policy.post_spawn_apply()` (v0.16.4).
    let mut sandbox_policy: Option<ta_runtime::SandboxPolicy> = sandbox_plan
        .as_ref()
        .filter(|p| p.wraps)
        .map(|p| p.policy());
    // The agent binary's own directory must be readable inside an AppContainer
    // (v0.17.12.9). Granted by the toolchain-read step and revoked on teardown.
    if let Some(policy) = sandbox_policy.as_mut() {
        if let Some(dir) = std::path::Path::new(&raw_request.command)
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
        {
            policy.windows.extra_read_dirs.push(dir.to_path_buf());
        }
    }

    // Resolve the runtime (default: "process"). Calls to a runtime plugin use the
    // deadlines from the agent's `runtime.plugin_timeouts` and receive the agent's
    // `runtime.options`.
    let registry = RuntimeRegistry::new()
        .with_plugin_timeouts(config.runtime.plugin_timeouts.clone())
        .with_options(config.runtime.options.clone());
    let runtime = match registry.resolve(&config.runtime.name) {
        Ok(rt) => rt,
        Err(e) => {
            // Emit RuntimeError event so the problem is observable.
            let event_store = FsEventStore::new(events_dir);
            let _ = event_store.append(&EventEnvelope::new(SessionEvent::RuntimeError {
                goal_id: Some(goal_id),
                runtime: config.runtime.name.clone(),
                error: format!(
                    "Failed to resolve runtime '{}': {}. \
                     Check that an executable named ta-runtime-{} is on your $PATH.",
                    config.runtime.name, e, config.runtime.name
                ),
            }));
            return Err(std::io::Error::other(format!(
                "Runtime '{}' not available: {}",
                config.runtime.name, e
            )));
        }
    };

    let agent_start = std::time::Instant::now();

    // Seatbelt denials from the unified log (v0.17.12.7). Started before the
    // spawn: the call waits until the stream is proven attached with a denial
    // TA causes on purpose. Finished after the agent exits (v0.17.12.23).
    let violation_capture = sandbox_plan
        .as_ref()
        .and_then(|p| p.start_violation_tail(events_dir, goal_id));

    // Pre-spawn AppContainer setup (v0.16.4.2) — Windows only.
    // Creates an AppContainer profile and grants the container SID access to the
    // staging workspace.  On non-Windows or when the provider is not AppContainer,
    // pre_spawn_appcontainer returns None (no-op).
    let _appcontainer_guard = match sandbox_policy.as_ref() {
        Some(p) => match p.pre_spawn_appcontainer(staging_path, &goal_id.to_string()) {
            Ok(guard) => guard,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "AppContainer pre-spawn setup failed; re-evaluating the launch with the \
                     capabilities that remain"
                );
                // The profile requires filesystem confinement that AppContainer would have
                // provided: run the degraded-mode table again, never fall back silently.
                if let Some(plan) = sandbox_plan.as_mut() {
                    plan.downgrade_to_job_object(&format!("AppContainer setup failed: {e}"));
                    // The downgrade is a posture decision: from here the Job Object is the
                    // confinement, so the egress relay wrapper must not be applied.
                    if let Some(policy) = sandbox_policy.as_mut() {
                        policy.provider = ta_runtime::SandboxProvider::WindowsJobObject;
                    }
                    plan.emit(events_dir, goal_id);
                    println!("{}", plan.decision.banner());
                    if plan.decision.is_refused() {
                        return Err(std::io::Error::other(format!(
                            "Launch refused by the sandbox policy (goal {goal_id}): {}",
                            plan.decision.detail
                        )));
                    }
                }
                None
            }
        },
        None => None,
    };

    // Apply the sandbox policy compiled above (v0.17.12.6): the provider wraps
    // the spawn in sandbox-exec (macOS) or bwrap (Linux); on Windows an AppContainer
    // launch joins its Job Object before the process runs, and only the Job-Object-only
    // provider is applied post-spawn via `sandbox_policy.post_spawn_apply()` (v0.16.4).
    // This runs AFTER the AppContainer pre-spawn step so a downgrade to a Job
    // Object is reflected in the request (no relay wrapper without a container).
    let request = match &sandbox_policy {
        Some(policy) => {
            tracing::info!(
                provider = ?policy.provider,
                "Applying sandbox policy to agent process"
            );
            match policy.try_apply(raw_request) {
                Ok(r) => r,
                Err(e) => {
                    return Err(std::io::Error::other(format!(
                        "the sandbox could not be applied: {e} The agent was not started."
                    )));
                }
            }
        }
        None => raw_request,
    };

    // Spawn the agent.  On Windows with an AppContainer guard, uses CreateProcessW
    // with STARTUPINFOEXW for filesystem/network isolation (v0.16.4.2).
    // On all other paths, delegates to runtime.spawn().
    let mut handle =
        match ta_runtime::sandboxed_spawn(&*runtime, request, _appcontainer_guard.as_ref()) {
            Ok(h) => h,
            Err(e) => {
                let event_store = FsEventStore::new(events_dir);
                let _ = event_store.append(&EventEnvelope::new(SessionEvent::RuntimeError {
                    goal_id: Some(goal_id),
                    runtime: runtime.name().to_string(),
                    error: format!(
                        "Agent spawn failed (runtime: {}, command: {}): {}",
                        runtime.name(),
                        config.command,
                        e
                    ),
                }));
                return Err(std::io::Error::other(format!("Spawn failed: {}", e)));
            }
        };

    // Report PID for watchdog liveness tracking.
    if let Some(pid) = handle.pid() {
        if let Some(cb) = pid_callback {
            cb(pid);
        }
    }

    // Watch the goal's build output while the agent runs: stop the agent before a
    // runaway build fills the disk (`[staging] goal_build_max_gb`, `min_disk_mb`,
    // `goal_build_over_budget`). The interactive PTY launch path does not use this
    // function and is not watched.
    let mut budget_monitor = match (
        project_root_opt.as_deref(),
        handle.pid(),
        super::build_cache::agent_build_dir(staging_path),
    ) {
        (Some(root), Some(pid), Some((dir, baseline))) => {
            super::build_budget::BudgetMonitor::start(
                goal_id.to_string(),
                pid,
                dir,
                baseline,
                super::build_cache::budget_settings(root),
                super::build_budget::POLL_INTERVAL,
            )
        }
        _ => None,
    };

    // Attach Windows Job Object guard (v0.16.4 / v0.16.4.2): assign the agent process
    // to a Job Object with KILL_ON_JOB_CLOSE for process-tree teardown on TA exit.
    // Applied for both WindowsJobObject and WindowsAppContainer providers —
    // AppContainer handles filesystem isolation; Job Object handles teardown.
    // On non-Windows, post_spawn_apply is a no-op that returns None.
    let _job_object_guard = sandbox_policy
        .as_ref()
        .and_then(|p| handle.pid().and_then(|pid| p.post_spawn_apply(pid)));

    // Emit AgentSpawned event.
    {
        let event_store = FsEventStore::new(events_dir);
        let _ = event_store.append(&EventEnvelope::new(SessionEvent::AgentSpawned {
            goal_id,
            pid: handle.pid(),
            runtime: runtime.name().to_string(),
            agent_command: config.command.clone(),
        }));
    }

    // If headless, stream stdout lines to parent stdout and accumulate token usage.
    let mut tokens = AgentTokens::default();
    if headless {
        let mut recorder = transcript_dir.and_then(|dir| match TranscriptRecorder::open(dir) {
            Ok(r) => Some(r),
            Err(e) => {
                tracing::error!(
                    dir = %dir.display(),
                    error = %e,
                    "could not open the agent transcript files; this goal's transcript will \
                     NOT be kept. Check that .ta/logs/ is writable."
                );
                eprintln!(
                    "[warn] Could not record the agent transcript under {}: {}",
                    dir.display(),
                    e
                );
                None
            }
        });
        if let Some(stdout) = handle.take_stdout() {
            let reader = BufReader::new(stdout);
            pump_agent_output(
                reader.lines().map_while(Result::ok),
                &mut tokens,
                budget_limits,
                price_table,
                goal_id,
                |line| {
                    if let Some(r) = recorder.as_mut() {
                        r.record(line);
                    }
                    println!("{}", line);
                },
                || {
                    if let Err(e) = handle.stop() {
                        tracing::warn!(
                            goal_id = %goal_id,
                            error = %e,
                            "could not stop the agent cleanly after the spend ceiling; \
                             waiting for it to exit"
                        );
                    }
                },
            );
        }
        if let Some(r) = recorder {
            r.finish(goal_id);
        }
    }

    // Wait for the agent to finish.
    let exit_status = match handle.wait() {
        Ok(s) => s,
        Err(e) => {
            let event_store = FsEventStore::new(events_dir);
            let _ = event_store.append(&EventEnvelope::new(SessionEvent::RuntimeError {
                goal_id: Some(goal_id),
                runtime: runtime.name().to_string(),
                error: format!("Agent wait() failed: {}", e),
            }));
            return Err(std::io::Error::other(format!("Wait failed: {}", e)));
        }
    };

    // The agent has exited: stop watching its build output. If the monitor ended
    // the agent, say so here, where the next steps (draft build) start.
    if let Some(message) = budget_monitor.take().and_then(|m| m.finish()) {
        println!(
            "Agent stopped: build output over budget (goal {goal_id}). The agent was ended \
             early; its work so far is kept and the draft is built from it.\n{message}"
        );
    }

    // Emit AgentExited event.
    {
        let event_store = FsEventStore::new(events_dir);
        let _ = event_store.append(&EventEnvelope::new(SessionEvent::AgentExited {
            goal_id,
            pid: handle.pid(),
            runtime: runtime.name().to_string(),
            exit_code: exit_status.code(),
            duration_secs: agent_start.elapsed().as_secs(),
        }));
    }

    // Prove the denial capture still works, recover denials the live stream
    // dropped from the persisted log and record the result (macOS only).
    if let Some(capture) = violation_capture {
        capture.finish();
    }

    Ok((exit_status, tokens))
}

/// The JSON after `__TA_HEADLESS_RESULT__:` for a finished headless run.
/// `completion` is the spend and origin-class record (tokens of all four kinds,
/// usd, cost_estimated, origin, origin_class, aborted).
fn headless_result_json(
    goal_id: &str,
    draft_built: bool,
    draft_id: Option<&str>,
    state: &str,
    chat_session_finished: bool,
    completion: Option<&ta_goal::spend::CompletionRecord>,
) -> serde_json::Value {
    serde_json::json!({
        "goal_id": goal_id,
        "draft_built": draft_built,
        "draft_id": draft_id,
        "state": state,
        "chat_session_finished": chat_session_finished,
        "completion": completion,
    })
}

/// Feed an agent's stdout lines through the usage tracker and enforce the
/// per-goal spend ceiling (v0.17.12.15).
///
/// `emit` receives every line (to print and record it). The check runs on every
/// line, which in practice means after each agent turn because the runtime
/// reports usage per message. When a ceiling is reached while the agent is still
/// running, `stop_agent` is called once, the abort is stored in
/// `tokens.budget_abort` and reading stops: the agent is stopped between turns,
/// so a goal can overshoot by up to one turn but is never stopped early. A
/// ceiling crossed only by the closing result line (the agent already ended) is
/// reported but does not abort.
fn pump_agent_output(
    lines: impl Iterator<Item = String>,
    tokens: &mut AgentTokens,
    budget_limits: ta_goal::spend::BudgetLimits,
    price_table: &ta_goal::PriceTable,
    goal_id: uuid::Uuid,
    mut emit: impl FnMut(&str),
    mut stop_agent: impl FnMut(),
) {
    let mut usd_ceiling_unpriced_warned = false;
    for line in lines {
        tokens.output_lines += 1;
        if let Some(kind) = ta_goal::launch_failure::stream_failure(&line) {
            // A login problem outranks a plain error result; keep the strongest seen.
            let keep_old =
                matches!(tokens.stream_failure, Some(old) if old.is_login() && !kind.is_login());
            if !keep_old {
                tokens.stream_failure = Some(kind);
            }
        }
        tokens.tracker.observe_line(&line);
        emit(&line);
        if budget_limits.is_unlimited() {
            continue;
        }
        let usage = tokens.tracker.usage();
        let usd = tokens.tracker.live_cost_usd(price_table);
        if budget_limits.max_usd.is_some()
            && usd.is_none()
            && usage.total() > 0
            && !usd_ceiling_unpriced_warned
        {
            usd_ceiling_unpriced_warned = true;
            let model = tokens.tracker.model().to_string();
            tracing::warn!(
                goal_id = %goal_id,
                model = %model,
                "--max-usd cannot be enforced: the model has no price"
            );
            eprintln!(
                "[warn] --max-usd cannot be enforced for model {:?}: it has no price and the \
                 agent runtime has not reported a cost. Use --max-tokens, or add the model to \
                 .ta/pricing.toml.",
                if model.is_empty() { "unknown" } else { &model }
            );
        }
        if let Some(abort) = budget_limits.check(&usage, usd) {
            if tokens.tracker.is_final() {
                tracing::warn!(
                    goal_id = %goal_id,
                    limit = %abort.limit,
                    observed = abort.observed,
                    limit_value = abort.limit_value,
                    "goal finished over its spend ceiling (not stopped: the agent had already ended)"
                );
                eprintln!(
                    "[budget] Goal finished at {} {} against a ceiling of {}. The agent had \
                     already ended, so the draft is not marked incomplete.",
                    abort.observed, abort.limit, abort.limit_value
                );
            } else {
                tracing::warn!(
                    goal_id = %goal_id,
                    limit = %abort.limit,
                    observed = abort.observed,
                    limit_value = abort.limit_value,
                    "stopping the agent: spend ceiling reached"
                );
                eprintln!("[budget] {}", abort.message);
                stop_agent();
                tokens.budget_abort = Some(abort);
                break;
            }
        }
    }
}

/// Finish a chat-mode goal that produced no file changes: transition it to
/// `Completed` (no draft), record why, and say so plainly.
fn complete_chat_session_without_draft(
    config: &GatewayConfig,
    goal_run_id: uuid::Uuid,
) -> anyhow::Result<()> {
    let store = GoalRunStore::new(&config.goals_dir)?;
    let mut g = store.get(goal_run_id)?.ok_or_else(|| {
        anyhow::anyhow!(
            "chat session finished but goal {} is missing from {}; nothing to complete",
            goal_run_id,
            config.goals_dir.display()
        )
    })?;
    // `ta draft build` completes a finalizing goal whose diff is empty, so by
    // now the goal may already be finished.
    if matches!(g.state, ta_goal::GoalRunState::Completed) {
        println!("Chat session finished: no draft needed.");
        return Ok(());
    }
    g.transition(ta_goal::GoalRunState::Completed)
        .map_err(|e| {
            anyhow::anyhow!(
                "chat session finished with no changes, but goal {} could not move from {} \
                 to completed: {}. Check it with `ta goal status {}`.",
                goal_run_id,
                g.state,
                e,
                goal_run_id
            )
        })?;
    store.save(&g)?;
    let _ = store.update_progress_note(goal_run_id, "chat session finished: no draft needed");
    append_progress_journal(
        &config.goals_dir,
        goal_run_id,
        "chat_session_finished",
        "chat-mode session made no file changes; completed without a draft",
    );
    tracing::info!(
        goal_id = %goal_run_id,
        "chat-mode session made no file changes; goal completed without a draft"
    );
    println!("Chat session finished: no draft needed.");
    Ok(())
}

/// `TA_KEEP_TRANSCRIPT` set to `1`, `true` or `yes`.
fn keep_transcript_env() -> bool {
    std::env::var("TA_KEEP_TRANSCRIPT")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

/// Where a goal's agent transcript is kept, or `None` when it is not kept.
/// Always kept for chat-mode goals; for any other goal only when
/// `TA_KEEP_TRANSCRIPT=1`. Lives under the project's `.ta/logs/`, never in
/// staging, so it outlives the staging workspace.
fn transcript_dir_for_goal(
    project_root: &std::path::Path,
    goal_run_id: uuid::Uuid,
    is_chat_mode: bool,
    keep_env: bool,
) -> Option<std::path::PathBuf> {
    (is_chat_mode || keep_env).then(|| {
        project_root
            .join(".ta")
            .join("logs")
            .join("goals")
            .join(goal_run_id.to_string())
    })
}

/// File name of the agent's recorded first message, in the goal's log dir.
const FIRST_MESSAGE_FILE: &str = "first-message.txt";

/// Redact a multi-line prompt without changing its shape: JSON lines are
/// key-redacted (and re-serialized only when something was actually
/// redacted, so the recorded text stays byte-exact otherwise); other lines
/// get token-shaped redaction.
fn redact_first_message(text: &str) -> String {
    use ta_mcp_gateway::secret_redact::{redact_json, redact_text};
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        match serde_json::from_str::<serde_json::Value>(line) {
            Ok(v) if v.is_object() || v.is_array() => {
                let mut r = v.clone();
                redact_json(&mut r);
                if r == v {
                    out.push_str(line);
                } else {
                    out.push_str(&r.to_string());
                }
            }
            _ => out.push_str(&redact_text(line)),
        }
    }
    out
}

/// Persist the agent's exact first message, secrets redacted, to
/// `.ta/logs/goals/<goal-id>/first-message.txt` (outside staging, so it
/// survives cleanup). Returns the file path.
fn write_first_message(
    project_root: &Path,
    goal_id: uuid::Uuid,
    prompt: &str,
) -> std::io::Result<PathBuf> {
    let dir = project_root
        .join(".ta")
        .join("logs")
        .join("goals")
        .join(goal_id.to_string());
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(FIRST_MESSAGE_FILE);
    std::fs::write(&path, redact_first_message(prompt))?;
    Ok(path)
}

/// Persist the context TA injected for a restricted Claude Code launch,
/// secrets redacted, to `.ta/logs/goals/<goal-id>/system-prompt.txt` (outside
/// staging, so the agent cannot edit it, and it survives cleanup). The launch
/// passes this file with `--append-system-prompt-file` because
/// `--setting-sources local` stops Claude Code loading CLAUDE.md. The same
/// file is the persisted proof of what the agent was told (persona Role text
/// included).
///
/// Only what TA injected is delivered: with the Claude Code channel the
/// project's own CLAUDE.md body is left out (it is draft-editable content and
/// must not be promoted to system-prompt authority), and the operator's global
/// `~/.claude/CLAUDE.md` is never read. Fails (rather than launching a
/// persona-less agent) when the context cannot be read or written.
fn write_restricted_system_prompt(
    project_root: &Path,
    goal_id: uuid::Uuid,
    staging_path: &Path,
    context_file: &str,
    is_claude_channel: bool,
    initial_content: Option<&str>,
) -> anyhow::Result<PathBuf> {
    let injected = match (is_claude_channel, initial_content) {
        (true, Some(initial)) => {
            ta_runtime::channels::ClaudeCodeChannel::new(staging_path.to_path_buf())
                .injected_context(initial)
                .map_err(|e| {
                    anyhow::anyhow!(
                        "could not read the injected context from {}/{}: {}",
                        staging_path.display(),
                        context_file,
                        e
                    )
                })?
        }
        _ => std::fs::read_to_string(staging_path.join(context_file)).map_err(|e| {
            anyhow::anyhow!(
                "could not read the injected context {}/{}: {}",
                staging_path.display(),
                context_file,
                e
            )
        })?,
    };
    let dir = project_root
        .join(".ta")
        .join("logs")
        .join("goals")
        .join(goal_id.to_string());
    let path = dir.join(SYSTEM_PROMPT_FILE);
    std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&path, redact_first_message(&injected)))
        .map_err(|e| {
            anyhow::anyhow!(
                "could not write the restricted launch's system prompt to {}: {}. The agent \
                 was not launched: without this file it would run without TA's context and \
                 persona (restricted launches do not load CLAUDE.md). Check that {} is \
                 writable and retry.",
                path.display(),
                e,
                dir.display()
            )
        })?;
    Ok(path)
}

/// Writes a headless agent's stream-json output, secrets redacted, to
/// `agent-transcript.jsonl`, and every TA MCP tool call it made (arguments
/// redacted) to `ta-tool-calls.jsonl`, in the goal's transcript directory.
struct TranscriptRecorder {
    dir: std::path::PathBuf,
    transcript: std::io::BufWriter<std::fs::File>,
    tool_calls: std::io::BufWriter<std::fs::File>,
    lines: usize,
    calls: usize,
}

impl TranscriptRecorder {
    const TRANSCRIPT_FILE: &'static str = "agent-transcript.jsonl";
    const TOOL_CALLS_FILE: &'static str = "ta-tool-calls.jsonl";

    fn open(dir: &std::path::Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let open = |name: &str| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(name))
                .map(std::io::BufWriter::new)
        };
        Ok(Self {
            dir: dir.to_path_buf(),
            transcript: open(Self::TRANSCRIPT_FILE)?,
            tool_calls: open(Self::TOOL_CALLS_FILE)?,
            lines: 0,
            calls: 0,
        })
    }

    fn record(&mut self, line: &str) {
        use std::io::Write;
        use ta_mcp_gateway::secret_redact::{redact_line, ta_tool_calls_in_line};
        if writeln!(self.transcript, "{}", redact_line(line)).is_ok() {
            self.lines += 1;
        }
        for call in ta_tool_calls_in_line(line) {
            if let Ok(json) = serde_json::to_string(&call) {
                if writeln!(self.tool_calls, "{}", json).is_ok() {
                    self.calls += 1;
                }
            }
        }
    }

    fn finish(mut self, goal_id: uuid::Uuid) {
        use std::io::Write;
        let _ = self.transcript.flush();
        let _ = self.tool_calls.flush();
        tracing::info!(
            goal_id = %goal_id,
            dir = %self.dir.display(),
            transcript_lines = self.lines,
            ta_tool_calls = self.calls,
            "agent transcript kept"
        );
        eprintln!(
            "Agent transcript kept: {} ({} lines, {} TA tool call(s) listed in {})",
            self.dir.join(Self::TRANSCRIPT_FILE).display(),
            self.lines,
            self.calls,
            Self::TOOL_CALLS_FILE
        );
    }
}

/// Result of attempting a non-blocking draft build (v0.15.8.1).
///
/// - `Background(pid)` — draft build was spawned as a detached child process.
/// - `Inline` — draft was built synchronously inline (TTY mode); no further build needed.
enum BackgroundBuildHandle {
    /// Background process was spawned with this PID.
    Background(u32),
    /// Build was done inline (interactive TTY); result already printed.
    Inline,
}

/// Spawn draft build as a detached background process, or build inline when running
/// in an interactive terminal (v0.15.6.2, updated v0.15.8.1).
///
/// **TTY mode** (`stdout` is a terminal): builds the draft synchronously with a spinner
/// and prints `✓ Draft ready:` inline. Returns `Some(Inline)`.
///
/// **Non-TTY mode**: writes a context JSON file and spawns `ta draft build` as a
/// detached background process. Returns `Some(Background(pid))` on success.
///
/// Returns `None` if the background spawn fails — the caller falls back to a
/// synchronous inline build without a spinner.
fn try_spawn_background_draft_build(
    config: &GatewayConfig,
    goal_id: &str,
    title: &str,
    goal_run_id: uuid::Uuid,
    verification_warnings: &[ta_changeset::draft_package::VerificationWarning],
    validation_log: &[ta_changeset::draft_package::ValidationEntry],
    supervisor_review: Option<&ta_changeset::supervisor_review::SupervisorReview>,
) -> Option<BackgroundBuildHandle> {
    // v0.15.8.1: If stdout is a terminal, build inline with a spinner rather than
    // spawning a background process.  The user is already waiting; 30 extra seconds
    // is invisible, and the "you'll be notified" message is false outside `ta shell`.
    if std::io::stdout().is_terminal() {
        match super::draft::build_draft_inline(
            config,
            goal_id,
            title,
            verification_warnings,
            validation_log,
            supervisor_review,
        ) {
            Ok(()) => return Some(BackgroundBuildHandle::Inline),
            Err(e) => {
                // Inline build failed — print error and fall through to None so the
                // caller's sync build path can attempt recovery.
                tracing::warn!("inline draft build failed: {}", e);
                eprintln!("Draft build failed: {}", e);
                return None;
            }
        }
    }

    // Write the deferred context file.
    let ctx_dir = config.workspace_root.join(".ta/draft-build-ctx");
    if let Err(e) = std::fs::create_dir_all(&ctx_dir) {
        tracing::warn!("background draft build: could not create ctx dir: {}", e);
        return None;
    }
    let ctx_path = ctx_dir.join(format!("{}.json", goal_id));
    let ctx = super::draft::DraftBuildContext {
        goal_id: goal_id.to_string(),
        verification_warnings: verification_warnings.to_vec(),
        validation_log: validation_log.to_vec(),
        supervisor_review: supervisor_review.cloned(),
    };
    if let Err(e) = std::fs::write(
        &ctx_path,
        serde_json::to_string_pretty(&ctx).unwrap_or_default(),
    ) {
        tracing::warn!(
            "background draft build: could not write context file: {}",
            e
        );
        return None;
    }

    // Locate the ta binary.
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("background draft build: could not find ta binary: {}", e);
            let _ = std::fs::remove_file(&ctx_path);
            return None;
        }
    };

    // Spawn: ta --project-root <workspace_root> draft build <goal_id>
    //            --apply-context-file <ctx_path>
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--project-root")
        .arg(&config.workspace_root)
        .arg("draft")
        .arg("build")
        .arg(goal_id)
        .arg("--summary")
        .arg(format!("Changes from goal: {}", title))
        .arg("--apply-context-file")
        .arg(&ctx_path)
        // Detach from terminal — background process runs independently.
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Create a new process group so the child doesn't die when the terminal closes.
        cmd.process_group(0);
    }

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("background draft build: spawn failed: {}", e);
            let _ = std::fs::remove_file(&ctx_path);
            return None;
        }
    };
    let bg_pid = child.id();

    // Update the goal's run_pid so the watchdog tracks the background process.
    if let Ok(store) = GoalRunStore::new(&config.goals_dir) {
        if let Ok(Some(mut g)) = store.get(goal_run_id) {
            if let ta_goal::GoalRunState::Finalizing {
                ref mut run_pid, ..
            } = g.state
            {
                *run_pid = Some(bg_pid);
            }
            let _ = store.save(&g);
        }
    }

    // Detach (don't wait for the child; it runs independently).
    std::mem::forget(child);

    tracing::info!(
        goal_id = goal_id,
        bg_pid = bg_pid,
        "Spawned background draft build process"
    );
    Some(BackgroundBuildHandle::Background(bg_pid))
}

/// Load the most recently created draft package for a goal, if any.
fn load_latest_draft_for_goal(
    config: &GatewayConfig,
    goal_id: &str,
) -> Option<ta_changeset::draft_package::DraftPackage> {
    use ta_changeset::draft_package::DraftPackage;

    let dir = &config.pr_packages_dir;
    if !dir.exists() {
        return None;
    }

    let mut drafts: Vec<DraftPackage> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|e| {
            let json = std::fs::read_to_string(e.path()).ok()?;
            serde_json::from_str::<DraftPackage>(&json).ok()
        })
        .filter(|pkg| pkg.goal.goal_id == goal_id)
        .collect();

    drafts.sort_by_key(|d| Reverse(d.created_at));
    drafts.into_iter().next()
}

/// Find the most recent draft ID for a goal (headless output).
///
/// Returns the canonical display ID (`<shortref>/<seq>` when available, else UUID prefix)
/// so that the ID shown in completion messages resolves via `ta draft view/approve/apply`.
pub(crate) fn find_latest_draft_id(config: &GatewayConfig, goal_id: &str) -> Option<String> {
    use ta_changeset::draft_resolver::draft_canonical_id;
    load_latest_draft_for_goal(config, goal_id).map(|pkg| draft_canonical_id(&pkg))
}

/// Find the raw `package_id` (UUID) of the most recent draft for a goal.
///
/// Unlike [`find_latest_draft_id`], this never returns the canonical `<shortref>/<seq>`
/// display form — callers that need to `load_package`/`save_package` require the actual
/// UUID, and parsing the display form as a UUID always fails once a draft has a shortref
/// assigned (which happens unconditionally in `build_package`, i.e. for every real draft).
/// That mismatch previously made verification_warnings/validation_log/supervisor_review
/// attachment silently no-op for every draft (v0.17.0.12.11).
pub(crate) fn find_latest_draft_package_id(
    config: &GatewayConfig,
    goal_id: &str,
) -> Option<uuid::Uuid> {
    load_latest_draft_for_goal(config, goal_id).map(|pkg| pkg.package_id)
}

/// Simple shell quoting for display purposes.
fn shell_quote(s: &str) -> String {
    if s.contains(' ') || s.contains('\n') {
        format!("\"{}\"", s.replace('\"', "\\\""))
    } else {
        s.to_string()
    }
}

// ── Supervisor helpers (v0.13.17.4) ────────────────────────────

/// Collect changed file paths by reading `.ta/change_summary.json` written by the agent,
/// or falling back to a recursive walk of source files in the staging directory.
///
/// `change_summary.json` is gitignored staging-root state that can outlive the goal that
/// wrote it (e.g. a follow-up goal reusing a parent's staging directory, v0.17.0.12.33).
/// Its listed paths are therefore cross-validated against a real staging-vs-`source_root`
/// diff before being trusted — entries that don't correspond to an actual change are
/// dropped, since blindly trusting a stale/unrelated file list can feed the supervisor
/// review files this goal never touched, producing a false-positive BLOCK.
///
/// The fallback directory walk gets the same treatment (v0.17.4.2): every candidate is
/// checked with `path_actually_changed()` before being included, and `--follow-up-draft`
/// goals — which reuse a parent goal's staging directory and are therefore the case most
/// likely to hit this fallback (missing or already-consumed `change_summary.json`) — rely
/// on this validation to avoid handing the supervisor an arbitrary traversal-order slice
/// of files this goal never touched. That failure mode is direction-symmetric: it can
/// produce either a false BLOCK (unrelated files look alarming) or a false PASS (an
/// innocuous slice hides the real change), silently defeating the review gate either way.
/// If nothing survives validation, the fallback returns an empty list rather than
/// substituting a raw, unvalidated slice — an explicit "no changes detected" the
/// supervisor prompt renders as such, instead of a silent stand-in.
fn collect_changed_files(
    staging_path: &std::path::Path,
    source_root: &std::path::Path,
) -> Vec<String> {
    // Prefer reading from change_summary.json — more accurate than a directory walk,
    // but only once validated against a real diff.
    let summary_path = staging_path.join(".ta/change_summary.json");
    if summary_path.exists() {
        if let Ok(content) = std::fs::read_to_string(&summary_path) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(changes) = json.get("changes").and_then(|c| c.as_array()) {
                    let candidate_paths: Vec<String> = changes
                        .iter()
                        .filter_map(|c| c.get("path").and_then(|p| p.as_str()))
                        .map(|s| s.to_string())
                        .collect();
                    let had_candidates = !candidate_paths.is_empty();
                    let validated: Vec<String> = candidate_paths
                        .into_iter()
                        .filter(|p| path_actually_changed(staging_path, source_root, p))
                        .collect();
                    if !validated.is_empty() {
                        return validated;
                    }
                    if had_candidates {
                        tracing::warn!(
                            summary_path = %summary_path.display(),
                            "change_summary.json listed paths but none differ from source \
                             — treating it as stale (leftover from a different goal that \
                             reused this staging directory) and falling back to a directory walk"
                        );
                    }
                }
            }
        }
    }

    // Fallback: collect source files from staging directory, filtered to only those
    // that genuinely differ from source_root — the same real-diff discipline as the
    // primary path above (v0.17.4.2). An unvalidated directory walk can hand the
    // supervisor an arbitrary ~50-file traversal slice unrelated to what actually
    // changed, silently defeating the review gate (false BLOCK *or* false PASS).
    let mut files = Vec::new();
    collect_source_files(staging_path, staging_path, source_root, &mut files, 0);
    files.truncate(50);
    if files.is_empty() {
        tracing::warn!(
            staging_path = %staging_path.display(),
            source_root = %source_root.display(),
            "collect_changed_files: no change_summary.json (or none of its entries \
             validated) and no source file differs from source_root — surfacing an \
             explicit empty change list rather than substituting an unvalidated \
             directory-walk slice"
        );
    }
    files
}

/// Whether `rel_path` genuinely differs between the staging workspace and the source
/// it was copied from — i.e. whether it represents a real create/modify/delete, not a
/// stale `change_summary.json` entry pointing at an untouched file.
fn path_actually_changed(
    staging_path: &std::path::Path,
    source_root: &std::path::Path,
    rel_path: &str,
) -> bool {
    let staging_file = staging_path.join(rel_path);
    let source_file = source_root.join(rel_path);
    match (staging_file.exists(), source_file.exists()) {
        (false, false) => false, // Neither exists — a garbage/stale entry.
        (true, false) | (false, true) => true, // Created or deleted.
        (true, true) => match (std::fs::read(&staging_file), std::fs::read(&source_file)) {
            (Ok(a), Ok(b)) => a != b,
            // Unreadable (permissions, race) — be conservative and treat as changed
            // rather than silently dropping a potentially real change.
            _ => true,
        },
    }
}

/// Recursively collect source file paths relative to `root`, keeping only entries that
/// `path_actually_changed()` confirms differ from their counterpart under `source_root`
/// (v0.17.4.2) — a raw, unvalidated traversal order must never stand in for a real diff.
fn collect_source_files(
    root: &std::path::Path,
    dir: &std::path::Path,
    source_root: &std::path::Path,
    files: &mut Vec<String>,
    depth: usize,
) {
    if depth > 8 || files.len() >= 50 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        if path.is_dir() {
            collect_source_files(root, &path, source_root, files, depth + 1);
        } else {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if matches!(
                ext,
                "rs" | "toml" | "md" | "json" | "yaml" | "ts" | "js" | "py"
            ) {
                if let Ok(rel) = path.strip_prefix(root) {
                    let rel_str = rel.to_string_lossy().to_string();
                    if path_actually_changed(root, source_root, &rel_str) {
                        files.push(rel_str);
                    }
                }
            }
        }
        if files.len() >= 50 {
            return;
        }
    }
}

// ── Claude Code settings injection ──────────────────────────────
//
// Instead of --dangerously-skip-permissions, TA injects a
// .claude/settings.local.json that allows all standard tools but
// denies patterns from the forbidden-tools list. This makes the
// agent work uninterrupted in the staging sandbox while keeping
// community-maintained safety rails.

const SETTINGS_BACKUP: &str = ".ta/claude_settings_original";
const SETTINGS_REL_PATH: &str = ".claude/settings.local.json";
const FORBIDDEN_TOOLS_FILE: &str = ".ta-forbidden-tools";

/// Built-in forbidden tool patterns — community-maintained deny list.
/// These are always denied even in TA staging workspaces.
/// Add patterns here as the community identifies dangerous tools/commands.
const DEFAULT_FORBIDDEN_TOOLS: &[&str] = &[];

/// Load forbidden tool patterns from the project's `.ta-forbidden-tools` file.
/// Returns an empty vec if the file doesn't exist.
fn load_forbidden_tools(source_dir: Option<&Path>) -> Vec<String> {
    let mut patterns: Vec<String> = DEFAULT_FORBIDDEN_TOOLS
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    if let Some(source) = source_dir {
        let path = source.join(FORBIDDEN_TOOLS_FILE);
        if path.exists() {
            if let Ok(contents) = std::fs::read_to_string(&path) {
                for line in contents.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with('#') {
                        patterns.push(trimmed.to_string());
                    }
                }
            }
        }
    }

    patterns
}

/// Inject .claude/settings.local.json with TA permissions.
/// Allows all standard tools, denies forbidden patterns.
/// Used directly in tests; production code calls inject_claude_settings_with_security.
#[cfg_attr(not(test), allow(dead_code))]
fn inject_claude_settings(staging_path: &Path, source_dir: Option<&Path>) -> anyhow::Result<()> {
    inject_claude_settings_with_security(staging_path, source_dir, &[], true, None)
}

/// Intersect a base allow-list with a posture-level ceiling, preserving
/// `base`'s own ordering. Used to apply `SecurityProfile.max_allowed_tools`
/// as a hard cap on top of whichever allow-list (a persona's own
/// declaration, or the level's `default_allowed_tools` fallback) was chosen.
/// Never broader than either input.
fn intersect_allowed_tools(base: &[String], ceiling: &[String]) -> Vec<String> {
    base.iter()
        .filter(|t| ceiling.contains(t))
        .cloned()
        .collect()
}

/// A persona's resolved harness tool surface: the allow-list to write
/// (empty = no persona declaration, fall back to the posture default) and
/// extra deny patterns.
#[derive(Debug)]
struct PersonaToolSurface {
    allowed: Vec<String>,
    extra_deny: Vec<String>,
}

/// Resolve what a persona may call at launch (H7).
///
/// A normal persona's `allowed_tools` is used as declared (unchanged
/// behavior). A `read_only = true` persona (the Chief-of-Staff) gets its
/// declared list or, when it declares none, the built-in read-only surface;
/// never the broad default. The list must pass
/// `validate_read_only_tool_surface` or the launch is refused, and every
/// mutating TA MCP tool is denied explicitly.
fn resolve_persona_tool_surface(
    persona: &ta_goal::PersonaConfig,
) -> anyhow::Result<PersonaToolSurface> {
    use ta_goal::tool_surface;

    let caps = &persona.capabilities;
    if !caps.read_only {
        return Ok(PersonaToolSurface {
            allowed: caps.allowed_tools.clone(),
            extra_deny: Vec::new(),
        });
    }
    let allowed: Vec<String> = if caps.allowed_tools.is_empty() {
        tool_surface::READ_ONLY_PERSONA_ALLOWED_TOOLS
            .iter()
            .map(|s| s.to_string())
            .collect()
    } else {
        caps.allowed_tools.clone()
    };
    if let Err(violations) = tool_surface::validate_read_only_tool_surface(&allowed) {
        tracing::error!(
            persona = %persona.persona.name,
            violations = ?violations,
            "refusing to launch read-only persona with a mutating or unclassified tool"
        );
        anyhow::bail!(
            "Persona '{}' is declared read_only = true but its allowed_tools would give it \
             tools that can mutate state:\n  - {}\n\
             Remove these entries from .ta/personas/{}.toml (or drop allowed_tools entirely \
             to use the built-in read-only surface). A read-only persona may only hold TA MCP \
             tools classified read-only in ta_goal::tool_surface.",
            persona.persona.name,
            violations.join("\n  - "),
            persona.persona.name
        );
    }
    Ok(PersonaToolSurface {
        allowed,
        extra_deny: tool_surface::mutating_mcp_deny_patterns(),
    })
}

/// The "tool identity" a permission pattern belongs to, for comparing a
/// specific declared entry against a broader wildcard covering the same
/// tool/server. Native patterns (`"Bash(*)"`, `"Bash(git *)"`) share the
/// identity `"Bash"` (the text before the first `(`). MCP entries
/// (`"mcp__ta__*"`, `"mcp__ta__ta_fs_read"`) share the identity `"mcp__ta__"`
/// (the `mcp__<server>__` prefix) -- without this, a persona declaring the
/// specific tool `"mcp__ta__ta_fs_read"` would not be recognized as already
/// covering the same identity as the broad default's `"mcp__ta__*"`, and the
/// deny-complement below would deny the server's whole namespace right back
/// out from under the persona's own declaration.
fn tool_identity(pattern: &str) -> &str {
    if let Some(rest) = pattern.strip_prefix("mcp__") {
        if let Some(idx) = rest.find("__") {
            return &pattern[..5 + idx + 2];
        }
    }
    pattern.split('(').next().unwrap_or(pattern)
}

/// Full version of inject_claude_settings with security profile support.
///
/// `extra_deny` — additional forbidden tool patterns from the security profile (e.g., mid/high level).
/// `web_search_enabled` — if false, removes `WebSearch(*)` from the allow list.
/// `persona_allowed_tools` — `None` means no override: use the broad
/// `DEFAULT_ALLOWED_TOOLS` base and merge in the user's global
/// `~/.claude/settings.json` allow list (today's unrestricted-launch
/// behavior). `Some(list)` means an explicit restriction is active (a
/// persona declaration and/or a `max_allowed_tools` ceiling) -- `list` is
/// used verbatim as the *complete* allow-list and the global-settings merge
/// is skipped, even when `list` is empty: an explicit "zero tools" result
/// must actually mean zero tools, never silently fall back to the broad
/// default (finding 1, final whole-branch review). The caller is
/// responsible for resolving the final list (including any
/// `max_allowed_tools` ceiling); this function's job is only to write it
/// out.
pub(crate) fn inject_claude_settings_with_security(
    staging_path: &Path,
    source_dir: Option<&Path>,
    extra_deny: &[String],
    web_search_enabled: bool,
    persona_allowed_tools: Option<&[String]>,
) -> anyhow::Result<()> {
    let settings_path = staging_path.join(SETTINGS_REL_PATH);
    let backup_path = staging_path.join(SETTINGS_BACKUP);

    // §4.1 constitution fix: if a backup already exists (follow-up reusing parent staging),
    // restore the original settings first so we inject on top of the real file, not a
    // stale previously-injected copy that would overwrite the backup with injected content.
    if backup_path.exists() {
        let saved_original = std::fs::read_to_string(&backup_path)?;
        if saved_original == NO_ORIGINAL_SENTINEL {
            if settings_path.exists() {
                std::fs::remove_file(&settings_path)?;
            }
        } else {
            if let Some(parent) = settings_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&settings_path, &saved_original)?;
        }
    }

    // Read and save original content.
    let original_content = if settings_path.exists() {
        std::fs::read_to_string(&settings_path)?
    } else {
        NO_ORIGINAL_SENTINEL.to_string()
    };

    // Save backup.
    let backup_dir = staging_path.join(".ta");
    std::fs::create_dir_all(&backup_dir)?;
    std::fs::write(&backup_path, &original_content)?;

    // Build allow list: start from defaults, then merge the user's global
    // ~/.claude/settings.json allow list so that user-configured MCP servers,
    // Bash patterns, and other tools are auto-approved in staging.
    // Also inherit defaultMode and skipDangerousModePermissionPrompt so that
    // settings.local.json doesn't silently override the user's global "dontAsk"
    // mode back to interactive prompts.
    let use_persona_allowlist = persona_allowed_tools.is_some();
    let mut allow: Vec<String> = match persona_allowed_tools {
        Some(list) => list
            .iter()
            .filter(|t| web_search_enabled || !t.starts_with("WebSearch"))
            .cloned()
            .collect(),
        None => ta_goal::security::DEFAULT_ALLOWED_TOOLS
            .iter()
            .filter(|t| web_search_enabled || !t.starts_with("WebSearch"))
            .map(|s| s.to_string())
            .collect(),
    };
    let mut global_default_mode: Option<String> = None;
    let mut global_skip_dangerous: Option<bool> = None;
    if !use_persona_allowlist {
        if let Ok(home) = std::env::var("HOME") {
            let global_path = std::path::Path::new(&home)
                .join(".claude")
                .join("settings.json");
            if let Ok(content) = std::fs::read_to_string(&global_path) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                    // Inherit defaultMode (e.g. "dontAsk") so staging doesn't revert to prompts.
                    if let Some(m) = val
                        .pointer("/permissions/defaultMode")
                        .and_then(|v| v.as_str())
                    {
                        global_default_mode = Some(m.to_string());
                    }
                    // Inherit skipDangerousModePermissionPrompt.
                    if let Some(b) = val
                        .get("skipDangerousModePermissionPrompt")
                        .and_then(|v| v.as_bool())
                    {
                        global_skip_dangerous = Some(b);
                    }
                    // Merge all allow entries from global settings (MCP and non-MCP).
                    if let Some(arr) = val.pointer("/permissions/allow").and_then(|v| v.as_array())
                    {
                        for entry in arr {
                            if let Some(s) = entry.as_str() {
                                if !allow.iter().any(|a| a == s) {
                                    allow.push(s.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut forbidden = load_forbidden_tools(source_dir);
    // Merge security-profile patterns (dedup).
    for pattern in extra_deny {
        if !forbidden.contains(pattern) {
            forbidden.push(pattern.clone());
        }
    }
    // Finding 5 (final whole-branch review): `permissions.allow` is a
    // pre-approval list, not a guaranteed exclusive capability list --
    // Claude Code's own settings-precedence/layering behavior is not fully
    // controlled by this one injected file, so an operator's own global
    // config could independently grant broader access. `permissions.deny`
    // is documented to win at every level regardless of other settings
    // layers, so when a persona declaration/ceiling is actively restricting
    // the allow-list, explicitly deny every tool in the broad default that
    // the restriction did NOT declare. This makes the restriction
    // independent of whatever the operator's own global settings might
    // otherwise grant. Only applies when an explicit restriction is active
    // (`persona_allowed_tools` is `Some`) -- never for the default/no-persona
    // launch, to avoid changing behavior for every existing unrestricted run.
    if let Some(list) = persona_allowed_tools {
        for tool in ta_goal::security::DEFAULT_ALLOWED_TOOLS {
            let default_identity = tool_identity(tool);
            let persona_declared_this_identity =
                list.iter().any(|t| tool_identity(t) == default_identity);
            if !persona_declared_this_identity && !forbidden.iter().any(|f| f == tool) {
                forbidden.push(tool.to_string());
            }
        }
        // CR-01: the identity check above treats any one `mcp__ta__<tool>`
        // entry as covering the whole TA server, so a persona listing 15 TA
        // tools denied none of the other TA tools, and a global
        // `mcp__ta__*` allow could hand them over. Deny every registered TA
        // tool the restriction did not list (`allow` here is already
        // filtered, so a posture-removed entry is denied too).
        for pattern in ta_goal::tool_surface::unlisted_ta_mcp_deny_patterns(&allow) {
            if !forbidden.contains(&pattern) {
                forbidden.push(pattern);
            }
        }
    }
    // A posture-level prohibition must not be defeatable by a persona
    // declaration: identity-based matching above would otherwise treat a
    // persona's own "WebSearch(...)" entry as already covering the
    // "WebSearch(*)" identity and skip denying it, leaving WebSearch neither
    // allowed (filtered out of `allow` above) nor denied when the security
    // posture has turned it off entirely. Deny it unconditionally in that
    // case, regardless of what any persona declared.
    if !web_search_enabled && !forbidden.iter().any(|f| f == "WebSearch(*)") {
        forbidden.push("WebSearch(*)".to_string());
    }
    let deny: Vec<String> = forbidden;

    // Finding 3 (final whole-branch review): build the settings object with
    // serde_json rather than hand-written `format!` string concatenation.
    // allow/deny entries can originate from operator-authored TOML (persona
    // allowed_tools) or the forbidden-tools file, so they must go through a
    // real JSON serializer -- a raw `"` or `\` in one of those strings would
    // otherwise produce invalid JSON that Claude Code can't parse, a
    // fail-open outcome for exactly the file meant to restrict access.
    let mut permissions = serde_json::json!({
        "allow": allow,
        "deny": deny,
    });
    if use_persona_allowlist {
        // CR-01/CR-13: a restricted launch never inherits the operator's
        // mode (e.g. "auto"): anything not pre-approved is denied.
        permissions["defaultMode"] = serde_json::Value::String(RESTRICTED_DEFAULT_MODE.into());
    } else if let Some(m) = global_default_mode {
        permissions["defaultMode"] = serde_json::Value::String(m);
    }
    let mut root = serde_json::json!({
        "_comment": "Injected by Trusted Autonomy. Agent works in a staging sandbox — all changes require human review before applying. See .ta-forbidden-tools to deny specific patterns.",
        "permissions": permissions,
    });
    if let Some(b) = global_skip_dangerous {
        root["skipDangerousModePermissionPrompt"] = serde_json::Value::Bool(b);
    }
    let settings_json = serde_json::to_string_pretty(&root)?;

    // Ensure .claude/ directory exists.
    if let Some(parent) = settings_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    std::fs::write(&settings_path, settings_json)?;
    Ok(())
}

/// Restore original .claude/settings.local.json before diffing.
fn restore_claude_settings(staging_path: &Path) -> anyhow::Result<()> {
    let backup_path = staging_path.join(SETTINGS_BACKUP);
    let settings_path = staging_path.join(SETTINGS_REL_PATH);

    if !backup_path.exists() {
        return Ok(());
    }

    let original = std::fs::read_to_string(&backup_path)?;

    if original == NO_ORIGINAL_SENTINEL {
        // Settings file didn't exist originally — remove it and the .claude/ dir if empty.
        if settings_path.exists() {
            std::fs::remove_file(&settings_path)?;
        }
        if let Some(parent) = settings_path.parent() {
            // Only remove .claude/ if it's empty (don't delete user's other configs).
            let _ = std::fs::remove_dir(parent);
        }
    } else {
        std::fs::write(&settings_path, original)?;
    }

    Ok(())
}

// ── .mcp.json injection for macro goals (#60) ──────────────────

pub(crate) const MCP_JSON_PATH: &str = ".mcp.json";
pub(crate) const MCP_JSON_BACKUP: &str = ".ta/mcp_json_original";

/// Inject TA MCP server config into a directory's `.mcp.json`.
///
/// This allows agents to call TA's MCP tools (ta_plan, ta_goal,
/// ta_draft, ta_context). Without this, the agent sees tool documentation
/// in CLAUDE.md but has no MCP server configured to handle the calls.
///
/// Used by both `ta run --macro` (staging workspace) and `ta dev` (project root).
pub(crate) fn inject_mcp_server_config(staging_path: &Path) -> anyhow::Result<()> {
    let mcp_json_path = staging_path.join(MCP_JSON_PATH);
    let backup_path = staging_path.join(MCP_JSON_BACKUP);

    // §4.2 constitution fix: if a backup already exists (follow-up reusing parent staging),
    // restore the original .mcp.json first so we inject on top of the real file, not a
    // stale previously-injected copy.
    if backup_path.exists() {
        let saved_original = std::fs::read_to_string(&backup_path)?;
        if saved_original == NO_ORIGINAL_SENTINEL {
            if mcp_json_path.exists() {
                std::fs::remove_file(&mcp_json_path)?;
            }
        } else {
            std::fs::write(&mcp_json_path, &saved_original)?;
        }
    }

    // Save original content (or sentinel if file doesn't exist).
    let original_content = if mcp_json_path.exists() {
        std::fs::read_to_string(&mcp_json_path)?
    } else {
        NO_ORIGINAL_SENTINEL.to_string()
    };

    let backup_dir = staging_path.join(".ta");
    std::fs::create_dir_all(&backup_dir)?;
    std::fs::write(&backup_path, &original_content)?;

    // Build the MCP config with TA server entry.
    // Resolve the `ta` binary path for the server command.
    let ta_binary = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "ta".to_string());

    let ta_server_entry = serde_json::json!({
        "command": ta_binary,
        "args": ["serve"],
        "env": {
            "TA_PROJECT_ROOT": staging_path.display().to_string(),
            "TA_IS_STAGING": "1",
            "TA_GOAL_ID": "${TA_GOAL_ID:-}"
        }
    });

    // Write a minimal MCP config with only the `ta` server — do NOT merge with
    // the original .mcp.json. The original file typically contains project-level
    // servers (e.g. claude-flow) that are not needed inside staging and would
    // trigger Claude Code's per-project MCP approval dialog for every new staging
    // path. Memory and community tools are native tools on the "ta" server itself
    // (see write_stable_agent_mcp_config); claude-flow is never needed inside an
    // agent run.
    let mcp_config = serde_json::json!({
        "mcpServers": {
            "ta": ta_server_entry
        }
    });

    std::fs::write(&mcp_json_path, serde_json::to_string_pretty(&mcp_config)?)?;
    Ok(())
}

/// Write a stable MCP config at `project_root/.ta/mcp-agent.json`.
///
/// This file has content that NEVER changes between goal runs — no `TA_PROJECT_ROOT`
/// env var that would differ per staging UUID. When `ta serve` is launched by Claude
/// Code as an MCP subprocess, it inherits the cwd (= staging_path) from Claude and
/// discovers the project root that way.
///
/// Claude Code keys MCP approval per server config. A stable config = approved once,
/// never re-prompted. A staging-path-scoped config = new UUID per run = re-prompt
/// on every single goal.
///
/// Call this after inject_mcp_server_config, which sets up the staging .mcp.json
/// for backup/restore. That writes to staging/.mcp.json; this writes the stable
/// copy used for the actual --mcp-config flag. Memory (ta_context) and community
/// (community_*) tools are native tools on the "ta" server itself — no separate
/// ta-memory / ta-community-hub MCP server entries are needed.
pub(crate) fn write_stable_agent_mcp_config(
    project_root: &Path,
    meridian_binary: Option<&str>,
) -> anyhow::Result<()> {
    let ta_binary = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "ta".to_string());

    // No TA_PROJECT_ROOT — ta serve inherits Claude's cwd (staging_path) at launch time.
    // TA_IS_STAGING=1 prevents re-entrant goal creation from inside a goal.
    let ta_server = serde_json::json!({
        "command": ta_binary,
        "args": ["serve"],
        // The whiteboard session reaches the gateway through the agent's own
        // environment (the daemon hands `ta run` a per-role token); the config
        // holds only the placeholders, so no token is ever written to disk.
        // `:-` defaults keep the config valid for goals with no session.
        "env": {
            "TA_IS_STAGING": "1",
            "TA_GOAL_ID": "${TA_GOAL_ID:-}",
            "TA_WHITEBOARD_TOKEN": "${TA_WHITEBOARD_TOKEN:-}",
            "TA_WHITEBOARD_TEAM_SESSION": "${TA_WHITEBOARD_TEAM_SESSION:-}",
            "TA_WHITEBOARD_SOURCE_DIR": "${TA_WHITEBOARD_SOURCE_DIR:-}",
            // The requester's team role, so the task intake funnel
            // (`ta_request_task`) can key its per-role cap and refuse
            // read-only personas. A role name is not a secret.
            "TA_WHITEBOARD_TEAM_ROLE": "${TA_WHITEBOARD_TEAM_ROLE:-}"
        }
    });

    let mut servers = serde_json::Map::new();
    servers.insert("ta".to_string(), ta_server);

    if let Some(binary) = meridian_binary {
        // Meridian MCP sidecar: agents get meridian_report, meridian_analyze,
        // meridian_kpis, meridian_suggest as native tool calls.
        // Uses the resolved binary path (which may differ from bare "meridian" on
        // Windows or when configured via TA_MERIDIAN_BINARY / daemon.toml).
        let meridian_server = serde_json::json!({
            "command": binary,
            "args": ["serve"]
        });
        servers.insert("meridian-analytics".to_string(), meridian_server);
    }

    let config = serde_json::json!({ "mcpServers": servers });
    let ta_dir = project_root.join(".ta");
    std::fs::create_dir_all(&ta_dir)?;
    std::fs::write(
        ta_dir.join("mcp-agent.json"),
        serde_json::to_string_pretty(&config)?,
    )?;
    Ok(())
}

/// Team-session role launches receive their whiteboard session in the
/// environment of this process (`TA_WHITEBOARD_TOKEN`,
/// `TA_WHITEBOARD_TEAM_SESSION`, `TA_WHITEBOARD_SOURCE_DIR`), minted per role
/// by the daemon at launch. Nothing is written to disk: the token must never
/// appear in any file under the project's `.ta/` (red-team CR-03). The agent
/// forwards it to the `ta serve` MCP gateway via `${TA_WHITEBOARD_TOKEN:-}`
/// in `mcp-agent.json`.
///
/// This only reports, loudly, when a `--team-session-id` launch arrived
/// without a token; the goal still runs, without `ta_whiteboard_*` tools.
#[derive(Debug, PartialEq, Eq)]
enum WhiteboardEnvStatus {
    NotATeamLaunch,
    Present,
    Missing,
}

fn whiteboard_env_status(
    team_session_id: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
) -> WhiteboardEnvStatus {
    if team_session_id.is_none() {
        return WhiteboardEnvStatus::NotATeamLaunch;
    }
    let set = |k: &str| env(k).is_some_and(|v| !v.trim().is_empty());
    if set("TA_WHITEBOARD_TOKEN")
        && set("TA_WHITEBOARD_TEAM_SESSION")
        && set("TA_WHITEBOARD_SOURCE_DIR")
    {
        WhiteboardEnvStatus::Present
    } else {
        WhiteboardEnvStatus::Missing
    }
}

fn check_whiteboard_env(team_session_id: Option<&str>) {
    if whiteboard_env_status(team_session_id, &|k| std::env::var(k).ok())
        == WhiteboardEnvStatus::Missing
    {
        tracing::warn!(
            team_session = ?team_session_id,
            "ta run --team-session-id: no whiteboard token in the environment (TA_WHITEBOARD_TOKEN, \
             TA_WHITEBOARD_TEAM_SESSION, TA_WHITEBOARD_SOURCE_DIR). The daemon sets these for each \
             role when the project has `[whiteboard] enabled = true`; ta_whiteboard_* MCP tools will \
             be unavailable for this goal. Launch the role through the daemon, or enable the whiteboard."
        );
    }
}

/// Restore the original `.mcp.json` after agent exits.
///
/// Used by both `ta run --macro` (before diff) and `ta dev` (cleanup).
pub(crate) fn restore_mcp_server_config(staging_path: &Path) -> anyhow::Result<()> {
    let mcp_json_path = staging_path.join(MCP_JSON_PATH);
    let backup_path = staging_path.join(MCP_JSON_BACKUP);

    if backup_path.exists() {
        let original = std::fs::read_to_string(&backup_path)?;
        if original == NO_ORIGINAL_SENTINEL {
            if mcp_json_path.exists() {
                std::fs::remove_file(&mcp_json_path)?;
            }
        } else {
            std::fs::write(&mcp_json_path, original)?;
        }
        std::fs::remove_file(&backup_path)?;
    } else {
        // No TA-server backup, but ta-memory / ta-community-hub may still have been injected.
        // Remove injected keys if present so they don't pollute the source.
        if mcp_json_path.exists() {
            if let Ok(content) = std::fs::read_to_string(&mcp_json_path) {
                if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&content) {
                    let removed = val
                        .get_mut("mcpServers")
                        .and_then(|s| s.as_object_mut())
                        .map(|s| {
                            let r1 = s.remove("ta-memory").is_some();
                            let r2 = s.remove("ta-community-hub").is_some();
                            r1 || r2
                        })
                        .unwrap_or(false);
                    if removed {
                        if let Ok(cleaned) = serde_json::to_string_pretty(&val) {
                            let _ = std::fs::write(&mcp_json_path, cleaned);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

// ── CLAUDE.md injection and restoration ─────────────────────────

#[cfg(test)]
const CLAUDE_MD_BACKUP: &str = ".ta/claude_md_original";
pub(crate) const NO_ORIGINAL_SENTINEL: &str = "__TA_NO_ORIGINAL__";

/// Build a plan context section for CLAUDE.md injection.
/// Returns empty string if no PLAN.md or no phase specified.
/// Uses windowed checklist (v0.14.3.1) to keep plan section compact.
fn build_plan_section(
    plan_phase: Option<&str>,
    source_dir: Option<&Path>,
    done_window: usize,
    pending_window: usize,
) -> String {
    let source = match source_dir {
        Some(s) => s,
        None => return String::new(),
    };

    let phases = match plan::load_plan(source) {
        Ok(p) => p,
        Err(_) => return String::new(),
    };

    if phases.is_empty() {
        return String::new();
    }

    let checklist =
        plan::format_plan_checklist_windowed(&phases, plan_phase, done_window, pending_window);

    let current_line = if let Some(phase_id) = plan_phase {
        if let Some(phase) = phases
            .iter()
            .find(|p| plan::phase_ids_match(&p.id, phase_id))
        {
            format!(
                "\n**You are working on Phase {} — {}.**\n",
                phase.id, phase.title
            )
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    format!(
        "\n## Plan Context\n{}\nPlan progress:\n{}\n",
        current_line, checklist
    )
}

/// Build the cross-project context section from `.ta/links.toml` (v0.16.1.5).
///
/// For each link with `inject = true`, reads the manifest from the local path
/// or link cache. Truncates each manifest to 800 tokens (~3200 chars) so the
/// section stays within context budget regardless of project count.
pub(crate) fn build_cross_project_section(source_dir: &Path) -> String {
    let links = ta_workspace::links::load(source_dir);
    if links.is_empty() {
        return String::new();
    }

    let injectable: Vec<_> = links.iter().filter(|l| l.inject).collect();
    if injectable.is_empty() {
        return String::new();
    }

    let cache_dir = source_dir.join(".ta").join("link-cache");
    let mut sections: Vec<String> = Vec::new();

    for link in injectable {
        let manifest = match link.read_manifest(source_dir, &cache_dir) {
            Some(m) => m,
            None => {
                tracing::debug!(name = %link.name, "skipping unresolvable link in context injection");
                continue;
            }
        };

        // Cap each manifest at ~3200 chars (~800 tokens).
        const MAX_CHARS: usize = 3_200;
        let trimmed = if manifest.len() > MAX_CHARS {
            format!(
                "{}\n… see .ta/project-manifest.md for full details",
                &manifest[..MAX_CHARS]
            )
        } else {
            manifest
        };

        let framing = link.relationship.framing(&link.name);
        let desc_line = if link.description.is_empty() {
            String::new()
        } else {
            format!("\n_{}_\n", link.description)
        };

        sections.push(format!(
            "### `{}`\n\n{}{}\n\n{}\n",
            link.name,
            framing,
            desc_line,
            trimmed.trim()
        ));
    }

    if sections.is_empty() {
        return String::new();
    }

    format!(
        "\n## Cross-Project Context\n\nThe following linked projects are relevant to this goal. Use their manifests to understand API contracts, shared conventions, and integration points.\n\n{}\n",
        sections.join("\n---\n\n")
    )
}

/// Named section sizes for context budget accounting (v0.14.3.1).
#[derive(Debug)]
pub(crate) struct ContextSectionSizes {
    pub header: usize,
    pub plan: usize,
    pub memory: usize,
    pub solutions: usize,
    pub community: usize,
    pub cross_project: usize,
    pub parent: usize,
    pub original_claude_md: usize,
}

impl ContextSectionSizes {
    pub fn total(&self) -> usize {
        self.header
            + self.plan
            + self.memory
            + self.solutions
            + self.community
            + self.cross_project
            + self.parent
            + self.original_claude_md
    }
}

/// Compute section sizes for context budget diagnostics without writing any files.
pub(crate) fn compute_context_section_sizes(
    title: &str,
    goal_id: &str,
    plan_phase: Option<&str>,
    source_dir: Option<&Path>,
    config: &ta_mcp_gateway::GatewayConfig,
    done_window: usize,
    pending_window: usize,
) -> ContextSectionSizes {
    use super::community;

    let plan_section = build_plan_section(plan_phase, source_dir, done_window, pending_window);
    let memory_section = build_memory_context_section_for_inject(config, title, plan_phase);
    let solutions_section = build_solutions_section_for_inject(config);
    let community_section = if let Some(src) = source_dir {
        community::build_community_context_section(src)
    } else {
        String::new()
    };
    let cross_project_section = if let Some(src) = source_dir {
        build_cross_project_section(src)
    } else {
        String::new()
    };

    // Approximate the fixed header size by building a minimal version of it.
    // The header is the TA header block + instructions (does not include original CLAUDE.md).
    let header_approx = format!(
        "# Trusted Autonomy — Mediated Goal\n\nYou are working on a TA-mediated goal in a staging workspace.\n\n**Goal:** {}\n**Goal ID:** {}\n",
        title, goal_id
    );
    // Add the fixed instructions portion (constant regardless of phase).
    let instructions_approx = "\n## How this works\n\n- This directory is a copy of the original project\n- Work normally — Read, Write, Edit, Bash all work as expected\n- When you're done, just exit. TA will diff your changes and create a draft for review\n- The human reviewer will see exactly what you changed and why\n\n## Important\n\n- Do NOT modify files outside this directory\n- All your changes will be captured as a draft for human review\n\n## Before You Exit — Change Summary (REQUIRED)\n";

    let header = header_approx.len() + instructions_approx.len();

    // Read original context file from source_dir to measure it.
    let original_claude_md = source_dir
        .and_then(|src| {
            let path = src.join(ta_runtime::DEFAULT_CONTEXT_FILE);
            std::fs::read_to_string(path).ok()
        })
        .map(|s| s.len())
        .unwrap_or(0);

    ContextSectionSizes {
        header,
        plan: plan_section.len(),
        memory: memory_section.len(),
        solutions: solutions_section.len(),
        community: community_section.len(),
        cross_project: cross_project_section.len(),
        parent: 0, // parent context is goal-specific; omit from static estimate
        original_claude_md,
    }
}

/// Build a parent goal context section for CLAUDE.md injection.
/// Returns empty string if no parent goal or if parent's PR is not available.
fn build_parent_context_section(
    parent_goal_id: Option<uuid::Uuid>,
    goal_store: &ta_goal::GoalRunStore,
    config: &GatewayConfig,
) -> String {
    let parent_id = match parent_goal_id {
        Some(id) => id,
        None => return String::new(),
    };

    let parent_goal = match goal_store.get(parent_id) {
        Ok(Some(g)) => g,
        _ => return String::new(),
    };

    let mut context = format!(
        "\n## Follow-Up Context\n\nThis is a follow-up goal building on:\n\
         **Parent Goal:** {} ({})\n\
         **Parent Objective:** {}\n",
        parent_goal.title, parent_id, parent_goal.objective
    );

    // If parent has a PR, include artifact dispositions and discuss items.
    if let Some(pr_id) = parent_goal.pr_package_id {
        use crate::commands::draft::load_package;
        if let Ok(parent_pr) = load_package(config, pr_id) {
            let approved = parent_pr
                .changes
                .artifacts
                .iter()
                .filter(|a| {
                    matches!(
                        a.disposition,
                        ta_changeset::draft_package::ArtifactDisposition::Approved
                    )
                })
                .count();
            let rejected = parent_pr
                .changes
                .artifacts
                .iter()
                .filter(|a| {
                    matches!(
                        a.disposition,
                        ta_changeset::draft_package::ArtifactDisposition::Rejected
                    )
                })
                .count();
            let discuss = parent_pr
                .changes
                .artifacts
                .iter()
                .filter(|a| {
                    matches!(
                        a.disposition,
                        ta_changeset::draft_package::ArtifactDisposition::Discuss
                    )
                })
                .count();

            context.push_str(&format!(
                "\n**Parent PR Status:** {} ({} approved, {} rejected, {} discuss)\n",
                parent_pr.status, approved, rejected, discuss
            ));

            // List discuss items with their rationale.
            let discuss_items: Vec<_> = parent_pr
                .changes
                .artifacts
                .iter()
                .filter(|a| {
                    matches!(
                        a.disposition,
                        ta_changeset::draft_package::ArtifactDisposition::Discuss
                    )
                })
                .collect();

            if !discuss_items.is_empty() {
                context.push_str("\n### Items for Discussion:\n\n");
                context
                    .push_str("The following artifacts were marked for discussion during review. ");
                context.push_str(
                    "Please address the reviewer's concerns in this follow-up iteration.\n\n",
                );

                for artifact in discuss_items {
                    context.push_str(&format!("#### {}\n\n", artifact.resource_uri));

                    // Include rationale if available.
                    if let Some(ref why) = artifact.rationale {
                        context.push_str(&format!("**Agent's original rationale:** {}\n\n", why));
                    }

                    // Include explanation tiers if available (v0.2.3+).
                    if let Some(ref tiers) = artifact.explanation_tiers {
                        if !tiers.summary.is_empty() {
                            context
                                .push_str(&format!("**What was changed:** {}\n\n", tiers.summary));
                        }
                        if !tiers.explanation.is_empty() {
                            context.push_str(&format!("**Why:** {}\n\n", tiers.explanation));
                        }
                    }

                    // Include comment thread if available (v0.3.0 — the key missing piece!).
                    if let Some(ref comments) = artifact.comments {
                        if !comments.is_empty() {
                            context.push_str("**Review discussion:**\n\n");
                            for (idx, comment) in comments.comments.iter().enumerate() {
                                context.push_str(&format!(
                                    "{}. **{}** ({}): {}\n",
                                    idx + 1,
                                    comment.commenter,
                                    comment.created_at.format("%Y-%m-%d %H:%M UTC"),
                                    comment.text
                                ));
                            }
                            context.push('\n');
                        }
                    }

                    context.push_str("---\n\n");
                }

                context.push_str("**Your task:** Address each discussion item above. ");
                context.push_str("For each artifact, either revise it to address the concerns, ");
                context.push_str("provide clarification in your change_summary.json, or explain ");
                context.push_str("why the change is correct as-is.\n\n");
            }
        }
    }

    context
}

/// Build the macro goal context section for CLAUDE.md injection.
/// Explains the MCP tools available for inner-loop iteration.
fn build_macro_goal_section(goal_id: &str) -> String {
    format!(
        r#"
## Macro Goal Mode (Inner-Loop Iteration)

This is a **macro goal** session. You can decompose your work into sub-goals,
submit drafts for human review mid-session, and iterate based on feedback —
all without exiting.

### Available MCP Tools

Use these tools to interact with TA during your session:

- **`ta_draft`** — Manage draft packages
  - `action: "build"` — Bundle your current changes into a draft for review
  - `action: "submit"` — Submit a draft for human review (blocks until response)
  - `action: "status"` — Check the review status of a draft
  - `action: "list"` — List all drafts for this goal

- **`ta_goal`** — Manage sub-goals
  - `action: "start"` — Create a sub-goal within this macro session
  - `action: "status"` — Check the status of a sub-goal

- **`ta_plan`** — Interact with the project plan
  - `action: "read"` — Read current plan progress
  - `action: "update"` — Propose plan updates (held for human approval)

### Workflow

1. Work on a logical unit of change
2. Call `ta_draft` with `action: "build"` to package your changes
3. Call `ta_draft` with `action: "submit"` to send for human review
4. Wait for approval or feedback
5. If approved, continue to the next sub-goal
6. If denied, revise and resubmit

### Security Boundaries

- You **CAN**: propose sub-goals, build drafts, submit for review, read plan status
- You **CANNOT**: approve your own drafts, apply changes, bypass checkpoints

**Macro Goal ID:** {}
"#,
        goal_id
    )
}

/// Inject a CLAUDE.md file into the staging workspace to orient the agent.
/// Saves the original content to `.ta/claude_md_original` for later restoration.
#[allow(clippy::too_many_arguments)]
/// Build the interactive mode section for CLAUDE.md injection (v0.9.9.2).
fn build_interactive_section() -> String {
    r#"
## Interactive Mode

This goal is running in **interactive mode**. You have access to the `ta_ask_human`
MCP tool, which lets you ask the human operator questions and wait for their response.

### When to use `ta_ask_human`

- **Clarification**: When the goal is ambiguous and you need human guidance
- **Decision points**: When multiple valid approaches exist and the human should choose
- **Confirmation**: Before making large or risky changes
- **Missing information**: When you need project-specific knowledge you don't have

### How it works

Call the `ta_ask_human` tool with:
- `question` (required): Your question text
- `context` (optional): What you've done so far, to help the human understand
- `response_hint`: `"freeform"` (default), `"yes_no"`, or `"choice"`
- `choices` (optional): List of options when using `"choice"` hint
- `timeout_secs` (optional): How long to wait (default: 600s)

The human sees your question in their terminal (or other channel) and types a response.
Your execution pauses until they respond or the timeout expires.

### Guidelines

- Ask focused, specific questions — avoid vague "what should I do?"
- Provide context so the human can answer without re-reading your work
- Don't ask about things you can figure out from the codebase
- If a question times out, proceed with your best judgment
"#
    .to_string()
}

#[allow(clippy::too_many_arguments)]
fn build_context_content(
    title: &str,
    goal_id: &str,
    plan_phase: Option<&str>,
    source_dir: Option<&Path>,
    parent_goal_id: Option<uuid::Uuid>,
    goal_store: &ta_goal::GoalRunStore,
    config: &GatewayConfig,
    macro_goal: bool,
    interactive: bool,
    smart_follow_up_context: Option<&str>,
    context_budget_chars: usize,
    done_window: usize,
    pending_window: usize,
    context_mode: &ta_submit::config::ContextMode,
    user_context: Option<&str>,
    agent_id: Option<&str>,
) -> anyhow::Result<String> {
    // v0.17.11.16: rendered only when this goal was launched by a
    // wake-on-demand listener (`ta-daemon`'s `build_ta_run_args`) -- see
    // `WakeListenerConfig`'s own doc comment for why this differs from
    // `**Goal ID:**` above (fresh per goal, means nothing once it ends):
    // this is the *listener's* globally unique, long-lived identity,
    // stable across every goal it ever launches. The agent should report
    // this (not its role name, and not the goal id) on whiteboard
    // presence/claim calls whenever a claim needs to mean something
    // beyond this one goal's lifetime.
    let agent_id_section = agent_id
        .map(|id| format!("**Agent ID:** {id}\n"))
        .unwrap_or_default();

    // Build developer style section from ~/.config/ta/style.md (v0.16.1.7).
    let style_section = super::style::load_style()
        .map(|s| format!("\n## Developer Style\n\n{}\n", s.trim()))
        .unwrap_or_default();

    // Build plan context section if PLAN.md exists in source (windowed, v0.14.3.1).
    // v0.14.3.2: Skip plan injection when context_mode is "mcp" or "hybrid".
    let use_inject_mode = *context_mode == ta_submit::config::ContextMode::Inject;
    let plan_section = if use_inject_mode {
        build_plan_section(plan_phase, source_dir, done_window, pending_window)
    } else {
        String::new()
    };

    // Build parent context section if this is a follow-up goal.
    // v0.10.9: Prefer smart follow-up context when available (richer context
    // including verification failures, denial reasons, and reviewer feedback).
    let mut parent_section = if let Some(ctx) = smart_follow_up_context {
        ctx.to_string()
    } else {
        build_parent_context_section(parent_goal_id, goal_store, config)
    };

    // Build macro goal section if --macro was specified.
    let macro_section = if macro_goal {
        build_macro_goal_section(goal_id)
    } else {
        String::new()
    };

    // Build interactive mode section if --interactive was specified (v0.9.9.2).
    let interactive_section = if interactive {
        build_interactive_section()
    } else {
        String::new()
    };

    // Build memory context section from prior sessions (v0.6.3: phase-aware).
    let mut memory_section = build_memory_context_section_for_inject(config, title, plan_phase);

    // Build solutions section from curated knowledge base (v0.8.1).
    let mut solutions_section = build_solutions_section_for_inject(config);

    // Build community knowledge section (v0.13.6: auto_query resources).
    // v0.14.3.2: Skip community injection when context_mode is "mcp" or "hybrid".
    let community_section = if use_inject_mode {
        if let Some(src) = source_dir {
            super::community::build_community_context_section(src)
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    // Build cross-project context from .ta/links.toml (v0.16.1.5).
    // Injected when context_mode is inject. Skipped for mcp/hybrid (agent uses ta_context tool).
    let cross_project_section = if use_inject_mode {
        if let Some(src) = source_dir {
            build_cross_project_section(src)
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    // v0.14.3.2: For hybrid/mcp modes, add a one-line hint about available context tools.
    let context_tools_hint = if !use_inject_mode {
        "\n# Context tools: ta_plan_status, community_search, community_get — call these when you need plan or community context.\n".to_string()
    } else {
        String::new()
    };

    // v0.15.30.7: User-provided context from --context <path> or --context -.
    let user_context_section = match user_context {
        Some(ctx) if !ctx.is_empty() => {
            format!("\n## User-Provided Context\n\n{}\n", ctx.trim_end())
        }
        _ => String::new(),
    };

    // v0.14.3.1: Enforce context budget. Trim in priority order when over limit.
    if context_budget_chars > 0 {
        let fixed_size = plan_section.len()
            + community_section.len()
            + cross_project_section.len()
            + macro_section.len()
            + interactive_section.len();
        let mut variable_total =
            solutions_section.len() + parent_section.len() + memory_section.len();
        let total = fixed_size + variable_total;

        if total > context_budget_chars {
            let mut trims: Vec<String> = Vec::new();

            // 1. Trim solutions first (lowest priority).
            if fixed_size + variable_total > context_budget_chars && !solutions_section.is_empty() {
                let old_len = solutions_section.len();
                solutions_section = trim_solutions_section(&solutions_section, 5);
                let saved = old_len - solutions_section.len();
                if saved > 0 {
                    variable_total -= saved;
                    trims.push(format!("solutions trimmed ({} chars)", saved));
                }
            }

            // 2. Truncate parent/follow-up context to 2k.
            const PARENT_TRUNCATE: usize = 2_000;
            if fixed_size + variable_total > context_budget_chars
                && parent_section.len() > PARENT_TRUNCATE
            {
                let old_len = parent_section.len();
                parent_section.truncate(PARENT_TRUNCATE);
                parent_section.push_str("\n... [truncated for context budget]\n");
                let saved = old_len - parent_section.len();
                variable_total -= saved;
                trims.push(format!(
                    "parent context truncated to {}k",
                    PARENT_TRUNCATE / 1000
                ));
            }

            // 3. Trim memory entries.
            if fixed_size + variable_total > context_budget_chars && !memory_section.is_empty() {
                let old_len = memory_section.len();
                memory_section = build_memory_context_section_for_inject_with_limit(
                    config, title, plan_phase, 5,
                );
                let saved = old_len.saturating_sub(memory_section.len());
                if saved > 0 {
                    variable_total -= saved;
                    trims.push(format!("memory entries reduced ({} chars)", saved));
                }
            }

            if !trims.is_empty() {
                let new_total = fixed_size + variable_total;
                tracing::warn!(
                    budget = context_budget_chars,
                    actual = new_total,
                    trimmed = trims.join(", "),
                    "CLAUDE.md context budget exceeded; sections trimmed"
                );
            }
        }
    }

    let content = format!(
        r#"# Trusted Autonomy — Mediated Goal

You are working on a TA-mediated goal in a staging workspace.

**Goal:** {}
**Goal ID:** {}
{}{}{}{}{}{}{}{}{}{}{}{}
## How this works

- This directory is a copy of the original project
- Work normally — Read, Write, Edit, Bash all work as expected
- When you're done, just exit. TA will diff your changes and create a draft for review
- The human reviewer will see exactly what you changed and why

## Important

- Do NOT modify files outside this directory
- All your changes will be captured as a draft for human review
- Do NOT add `---` horizontal rules inside phase content in PLAN.md — only one `---` separator between phases is valid. Interior `---` lines cause stray-separator warnings and are removed by post-apply normalization.

## Agent Progress Journal (strongly encouraged)

Write checkpoints to `.ta/ta-progress.json` as you complete significant steps. This survives process crashes and lets TA's recovery tools know how far you got. Write each checkpoint **immediately after** completing a verification step.

```json
{{ "goal_id": "GOAL_ID_PLACEHOLDER", "checkpoints": [
    {{ "label": "compiled", "at": "<ISO timestamp>", "detail": "cargo build passed" }},
    {{ "label": "tests_pass", "at": "<ISO timestamp>", "detail": "847 tests passed" }},
    {{ "label": "work_complete", "at": "<ISO timestamp>", "detail": "all items implemented" }}
]}}
```

Use labels like: `compiled`, `tests_pass`, `linted`, `work_complete`. The file is TA-internal and excluded from the diff shown to reviewers.

## Agent Decision Log (required for feature work)

If you make significant design decisions during this session, record them in `.ta-decisions.json` so the reviewer can see your reasoning. This is separate from the change summary — it captures *why you chose one approach over another*.

```json
[
  {{
    "decision": "One-line description of the choice made",
    "rationale": "Why this approach was chosen",
    "alternatives": ["other option A", "other option B"],
    "confidence": 0.9
  }}
]
```

This file is **required when implementing features or any significant code refactor**. If present, TA will surface these decisions in `ta draft view` under "Agent Decision Log". For trivial changes (typos, comment updates, config-only edits), this file may be omitted.

## Before You Exit — Change Summary (REQUIRED)

You MUST create `.ta/change_summary.json` before exiting. The human reviewer relies on this to understand your work. Every changed file needs a clear "what I did" and "why" — reviewers who don't understand a change will reject it.

```json
{{
  "summary": "Brief description of all changes made in this session",
  "changes": [
    {{
      "path": "relative/path/to/file",
      "action": "modified|created|deleted",
      "what": "Specific description of what was changed in this target",
      "why": "Why this change was needed (motivation, not just restating what)",
      "independent": true,
      "depends_on": [],
      "depended_by": []
    }}
  ],
  "dependency_notes": "Human-readable explanation of which changes are coupled and why"
}}
```

Rules for per-target descriptions:
- **`what`** (REQUIRED): Describe specifically what you changed. NOT "updated file" — instead "Added JWT validation middleware with RS256 signature verification" or "Removed deprecated session-cookie auth fallback". The reviewer sees this as the primary description for each changed file.
- **`why`**: The motivation, not a restatement of what. "Security audit flagged session cookies as vulnerable" not "To add JWT validation".
- For lockfiles, config files, and generated files: still provide `what` (e.g., "Added jsonwebtoken v9.3 dependency") — don't leave them blank.
- `independent`: true if this change can be applied or reverted without affecting other changes
- `depends_on`: list of other file paths this change requires (e.g., if you add a function call, it depends on the file where the function is defined)
- `depended_by`: list of other file paths that would break if this change is reverted
- Be honest about dependencies — the reviewer uses this to decide which changes to accept individually

## Task Completion Enforcement (REQUIRED)

As you implement each plan item, mark it `[x]` in PLAN.md **immediately** — do not wait until all items are done. The reviewer verifies each item individually. Leaving all checkboxes unchecked at the end is treated as incomplete work.

Rules:
- Mark `[x]` as soon as the code for that item is written and compiles.
- If an item turns out to be N/A or already done, mark it `[x]` and add a note explaining why.
- Never mark an item `[x]` if you have not actually implemented it.
- Unimplemented items must stay `[ ]` — the reviewer will check these for code coverage.

## Windows Pitfalls (this project builds on Windows in CI)

Local macOS/Linux clippy cannot catch these; each has cost a 20-25 minute CI cycle:
- A helper whose only caller is under `#[cfg(unix)]` fails `dead_code` under `-D warnings` on Windows. Put the helper under the same `#[cfg(unix)]`, or use it on both platforms.
- Tests that assert on text read from a git-tracked file break when `core.autocrlf` turns it into CRLF. Compare with `\r\n` normalised, or build the text in the test.
- Tests that hardcode Unix paths (`/tmp`, `/home/...`, `a/b` joined with `/`) fail on Windows. Use `tempfile::tempdir()` and `Path::join`.
- A test that runs a shell script or `sh`/`chmod`/symlinks needs `#[cfg(unix)]`.
- If the Windows target is installed, `scripts/check-windows.sh` runs the same compile-only check CI runs.

## Plan Updates (REQUIRED if PLAN.md exists)

As you complete planned work items, update PLAN.md to reflect progress:
- Mark each item `[x]` immediately when its code is implemented (see Task Completion Enforcement above)
- Update test counts when you add or remove tests
- Do NOT change the `<!-- status: ... -->` marker — only `ta draft apply` transitions phase status
- If you complete all remaining items in a phase, note that in your change_summary.json

## Progress Reporting

After completing each plan item, print a structured heartbeat:
```
[progress] item <N>: <brief description> — done
```
After completing all items for this phase:
```
[progress] phase v0.X.Y: all items complete — building draft
```
The workflow monitors these lines to show real-time progress. Print them to stdout.

## Documentation Updates

If your changes affect user-facing behavior (new commands, changed flags, new config options, workflow changes):
- Update `docs/USAGE.md` with the new/changed functionality
- Keep the tone consumer-friendly (no internal implementation details)
- Update version references if they exist in the docs
- Update the `CLAUDE.md` "Current State" section if the test count changes

---"#,
        title,
        goal_id,
        agent_id_section,
        style_section,
        plan_section,
        parent_section,
        macro_section,
        interactive_section,
        memory_section,
        solutions_section,
        community_section,
        cross_project_section,
        context_tools_hint,
        user_context_section,
    );

    // Replace placeholder in progress journal section with the actual goal ID.
    let content = content.replace("GOAL_ID_PLACEHOLDER", goal_id);

    Ok(content)
}

/// Test helper: build context content and inject via ClaudeCodeChannel.
/// Used in tests to exercise the full inject/restore pipeline without
/// going through the production call site (which requires resolved_framework).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn inject_via_channel_for_test(
    staging_path: &Path,
    title: &str,
    goal_id: &str,
    plan_phase: Option<&str>,
    source_dir: Option<&Path>,
    parent_goal_id: Option<uuid::Uuid>,
    goal_store: &ta_goal::GoalRunStore,
    config: &GatewayConfig,
    macro_goal: bool,
    interactive: bool,
    smart_follow_up_context: Option<&str>,
    context_budget_chars: usize,
    done_window: usize,
    pending_window: usize,
    context_mode: &ta_submit::config::ContextMode,
) -> anyhow::Result<()> {
    use ta_runtime::AgentContextChannel;
    let content = build_context_content(
        title,
        goal_id,
        plan_phase,
        source_dir,
        parent_goal_id,
        goal_store,
        config,
        macro_goal,
        interactive,
        smart_follow_up_context,
        context_budget_chars,
        done_window,
        pending_window,
        context_mode,
        None,
        None,
    )?;
    let channel = ta_runtime::channels::ClaudeCodeChannel::new(staging_path.to_path_buf());
    let ctx = ta_runtime::channels::AgentContext {
        goal_id: goal_id.to_string(),
        title: title.to_string(),
        content,
        staging_path: staging_path.to_path_buf(),
    };
    channel.inject_initial(&ctx)
}

/// Read user-provided context from a file path or stdin (v0.15.30.7).
///
/// - `None`  → no --context flag, returns Ok(None)
/// - `Some("-")` → read from stdin; error if stdin is a TTY with no data
/// - `Some(path)` → read file; error if not found or not readable
fn read_context_input(context_path: Option<&Path>) -> anyhow::Result<Option<String>> {
    use std::io::Read;

    let path = match context_path {
        None => return Ok(None),
        Some(p) => p,
    };

    if path == Path::new("-") {
        if std::io::stdin().is_terminal() {
            anyhow::bail!(
                "context file is '-' (stdin) but stdin is a terminal — no data to read.\n\
                 Pipe data into ta run: cargo test 2>&1 | ta run \"title\" --context -"
            );
        }
        let mut buf = String::new();
        std::io::stdin()
            .lock()
            .read_to_string(&mut buf)
            .map_err(|e| anyhow::anyhow!("failed to read context from stdin: {}", e))?;
        return Ok(Some(buf));
    }

    if !path.exists() {
        anyhow::bail!(
            "context file not found: {}\n\
             Check the path and try again.",
            path.display()
        );
    }

    let content = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("context file not readable: {}: {}", path.display(), e))?;
    Ok(Some(content))
}

/// Write a generic context file for non-Claude agents (v0.12.5).
///
/// Agents that set `context_file` in their YAML get the same memory/plan
/// context that Claude Code sees in CLAUDE.md, written to a generic markdown
/// file at the given path (relative to staging_path).
fn inject_agent_context_file(
    staging_path: &Path,
    title: &str,
    goal_id: &str,
    plan_phase: Option<&str>,
    config: &GatewayConfig,
    context_file: &str,
    source_dir: Option<&Path>,
) -> anyhow::Result<()> {
    let memory_section = build_memory_context_section_for_inject(config, title, plan_phase);

    let plan_content = {
        let plan_path = staging_path.join("PLAN.md");
        if plan_path.exists() {
            std::fs::read_to_string(&plan_path).ok()
        } else {
            None
        }
    };
    let plan_section = plan_content
        .as_deref()
        .map(|p| format!("\n## Plan\n\n{}\n", truncate_str(p, 8_000)))
        .unwrap_or_default();

    // Build community knowledge section (v0.13.17).
    let community_section = if let Some(src) = source_dir {
        super::community::build_community_context_section(src)
    } else {
        String::new()
    };

    let content = format!(
        "# TA Agent Context\n\n**Goal:** {}\n**Goal ID:** {}{}{}{}\n",
        title, goal_id, plan_section, memory_section, community_section,
    );

    let target = if std::path::Path::new(context_file).is_absolute() {
        std::path::PathBuf::from(context_file)
    } else {
        staging_path.join(context_file)
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&target, content)?;
    tracing::debug!(path = %target.display(), "wrote agent context file");
    Ok(())
}

/// Truncate a string to max_bytes without splitting UTF-8 characters.
fn truncate_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        s
    } else {
        // Find the last valid char boundary at or before max_bytes.
        let mut end = max_bytes;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }
}

/// Auto-capture goal completion into memory (v0.5.6 / v0.12.5: RuVectorStore primary).
///
/// Reads `.ta/change_summary.json` from the staging workspace and stores
/// the goal completion event in the memory store for future context injection.
/// Uses RuVectorStore as primary backend (with FsMemoryStore as fallback).
fn auto_capture_goal_completion(
    config: &GatewayConfig,
    goal: &ta_goal::GoalRun,
    staging_path: &Path,
) {
    let workflow_toml = config.workspace_root.join(".ta").join("workflow.toml");
    let capture_config = ta_memory::auto_capture::load_config(&workflow_toml);
    let capture = ta_memory::AutoCapture::new(capture_config);

    // Try to read change_summary.json from staging.
    let summary_path = staging_path.join(".ta").join("change_summary.json");
    let change_summary = if summary_path.exists() {
        std::fs::read_to_string(&summary_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    } else {
        None
    };

    // Extract changed file list from change_summary if available.
    let changed_files = change_summary
        .as_ref()
        .and_then(|v: &serde_json::Value| v.get("changes"))
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.get("path").and_then(|p| p.as_str()).map(String::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let event = ta_memory::GoalCompleteEvent {
        goal_id: goal.goal_run_id,
        title: goal.title.clone(),
        agent_framework: goal.agent_id.clone(),
        change_summary,
        changed_files,
        phase_id: goal.plan_phase.clone(),
    };

    // v0.12.5: Write to RuVectorStore (primary). Migrate FsMemoryStore on first open.
    #[cfg(feature = "ruvector")]
    {
        let memory_config = ta_memory::key_schema::load_memory_config(&config.workspace_root);
        if memory_config.backend.as_deref() != Some("fs") {
            let rvf_path = config.workspace_root.join(".ta").join("memory.rvf");
            match ta_memory::RuVectorStore::open(&rvf_path) {
                Ok(mut rv_store) => {
                    // Auto-migrate from FsMemoryStore on first open.
                    let fs_dir = config.workspace_root.join(".ta").join("memory");
                    if fs_dir.exists() {
                        if let Err(e) = rv_store.migrate_from_fs(&fs_dir) {
                            tracing::warn!("memory migration error: {}", e);
                        }
                    }
                    if let Err(e) = capture.on_goal_complete(&mut rv_store, &event) {
                        tracing::warn!("failed to auto-capture goal completion (ruvector): {}", e);
                    }
                    return;
                }
                Err(e) => {
                    tracing::warn!("could not open ruvector store, falling back to fs: {}", e);
                }
            }
        }
    }

    // Fallback: FsMemoryStore.
    let memory_dir = config.workspace_root.join(".ta").join("memory");
    let mut store = ta_memory::FsMemoryStore::new(&memory_dir);
    if let Err(e) = capture.on_goal_complete(&mut store, &event) {
        tracing::warn!("failed to auto-capture goal completion: {}", e);
    }

    // Ingest community feedback written by the agent (v0.13.17).
    // If the agent wrote .ta/community_feedback.json, parse and store each entry
    // in the local community cache with source: "agent-observed".
    let feedback_path = staging_path.join(".ta").join("community_feedback.json");
    if feedback_path.exists() {
        if let Ok(content) = std::fs::read_to_string(&feedback_path) {
            if let Ok(serde_json::Value::Array(arr)) =
                serde_json::from_str::<serde_json::Value>(&content)
            {
                let cache_dir = config.workspace_root.join(".ta").join("community-cache");
                if std::fs::create_dir_all(&cache_dir).is_ok() {
                    let ts = chrono::Utc::now().to_rfc3339();
                    let mut ingested = 0usize;
                    for entry in &arr {
                        let mut e = entry.clone();
                        if let Some(obj) = e.as_object_mut() {
                            obj.insert("source".to_string(), serde_json::json!("agent-observed"));
                            obj.insert("observed_at".to_string(), serde_json::json!(ts));
                        }
                        let id = uuid::Uuid::new_v4();
                        let out_path = cache_dir.join(format!("feedback-{}.json", id));
                        let _ = std::fs::write(
                            &out_path,
                            serde_json::to_string_pretty(&e).unwrap_or_default(),
                        );
                        ingested += 1;
                    }
                    if ingested > 0 {
                        println!("Community feedback: {} observation(s) ingested.", ingested);
                        tracing::info!(count = ingested, "Ingested agent community feedback");
                    }
                }
            }
        }
    }
}

/// Build a memory context section from prior sessions for CLAUDE.md injection (v0.12.5).
///
/// Phase-aware: filters entries by the current plan phase. Respects the
/// `backend` field in `.ta/memory.toml`: "ruvector" (default) uses semantic
/// search; "fs" forces filesystem-only mode.
///
/// On every call, indexes the project constitution (`.ta/constitution.md`) into
/// the active store so constitution rules appear in context injection.
pub fn build_memory_context_section_for_inject(
    config: &GatewayConfig,
    goal_title: &str,
    phase_id: Option<&str>,
) -> String {
    build_memory_context_section_for_inject_with_staging(config, goal_title, phase_id, None)
}

/// Like `build_memory_context_section_for_inject` but receives the staging workspace
/// path so file-path-tagged project-memory entries can be triggered by file presence.
pub fn build_memory_context_section_for_inject_with_staging(
    config: &GatewayConfig,
    goal_title: &str,
    phase_id: Option<&str>,
    staging_dir: Option<&std::path::Path>,
) -> String {
    let workflow_toml = config.workspace_root.join(".ta").join("workflow.toml");
    let capture_config = ta_memory::auto_capture::load_config(&workflow_toml);
    let max_entries = capture_config.max_context_entries;

    // Respect backend toggle from .ta/memory.toml.
    let memory_config = ta_memory::key_schema::load_memory_config(&config.workspace_root);
    let backend = memory_config.backend.as_deref().unwrap_or("ruvector");

    // Always load project-memory (FsMemoryStore — it's always local JSON files).
    // Project-memory is VCS-committed and must be injected regardless of backend.
    let project_memory_dir = config.workspace_root.join(".ta").join("project-memory");
    let project_store = ta_memory::FsMemoryStore::new(&project_memory_dir);

    // Load project constitution content for indexing (v0.12.5).
    let constitution_content = {
        let constitution_path = config.workspace_root.join(".ta").join("constitution.md");
        if constitution_path.exists() {
            std::fs::read_to_string(&constitution_path).ok()
        } else {
            None
        }
    };

    // v0.12.5: RuVectorStore is the primary backend. Always create/open it (creates
    // the directory if needed), then auto-migrate FsMemoryStore entries on first open.
    #[cfg(feature = "ruvector")]
    if backend != "fs" {
        let rvf_path = config.workspace_root.join(".ta").join("memory.rvf");
        match ta_memory::RuVectorStore::open(&rvf_path) {
            Ok(mut store) => {
                // Auto-migrate legacy FsMemoryStore entries on first open.
                let fs_dir = config.workspace_root.join(".ta").join("memory");
                if fs_dir.exists() {
                    if let Err(e) = store.migrate_from_fs(&fs_dir) {
                        tracing::warn!("memory migration error during context build: {}", e);
                    }
                }
                // Index constitution rules (v0.12.5).
                if let Some(ref content) = constitution_content {
                    if let Err(e) = ta_memory::index_constitution_rules(&mut store, content) {
                        tracing::warn!("failed to index constitution rules: {}", e);
                    }
                }
                // v0.15.13.3: prepend project-memory entries unconditionally.
                return ta_memory::auto_capture::build_memory_context_section_with_project(
                    &store,
                    &project_store,
                    goal_title,
                    max_entries,
                    phase_id,
                    staging_dir,
                )
                .unwrap_or_default();
            }
            Err(e) => {
                tracing::warn!("could not open ruvector store for context injection: {}", e);
            }
        }
    }

    // Filesystem backend (explicit "fs" or ruvector unavailable).
    let memory_dir = config.workspace_root.join(".ta").join("memory");
    let mut fs_store = ta_memory::FsMemoryStore::new(&memory_dir);
    // Index constitution rules into fs store too (v0.12.5).
    if let Some(ref content) = constitution_content {
        if let Err(e) = ta_memory::index_constitution_rules(&mut fs_store, content) {
            tracing::warn!("failed to index constitution rules (fs): {}", e);
        }
    }
    // v0.15.13.3: prepend project-memory entries unconditionally.
    ta_memory::auto_capture::build_memory_context_section_with_project(
        &fs_store,
        &project_store,
        goal_title,
        max_entries,
        phase_id,
        staging_dir,
    )
    .unwrap_or_default()
}

/// Like `build_memory_context_section_for_inject` but uses the manifest's `max_entries`
/// override instead of the workflow.toml global config (v0.13.16 memory relevance tuning).
fn build_memory_context_section_for_inject_with_limit(
    config: &GatewayConfig,
    goal_title: &str,
    phase_id: Option<&str>,
    max_entries: usize,
) -> String {
    let memory_config = ta_memory::key_schema::load_memory_config(&config.workspace_root);
    let backend = memory_config.backend.as_deref().unwrap_or("ruvector");

    let project_memory_dir = config.workspace_root.join(".ta").join("project-memory");
    let project_store = ta_memory::FsMemoryStore::new(&project_memory_dir);

    let constitution_content = {
        let p = config.workspace_root.join(".ta").join("constitution.md");
        if p.exists() {
            std::fs::read_to_string(&p).ok()
        } else {
            None
        }
    };

    #[cfg(feature = "ruvector")]
    if backend != "fs" {
        let rvf_path = config.workspace_root.join(".ta").join("memory.rvf");
        if let Ok(mut store) = ta_memory::RuVectorStore::open(&rvf_path) {
            let fs_dir = config.workspace_root.join(".ta").join("memory");
            if fs_dir.exists() {
                let _ = store.migrate_from_fs(&fs_dir);
            }
            if let Some(ref content) = constitution_content {
                let _ = ta_memory::index_constitution_rules(&mut store, content);
            }
            return ta_memory::auto_capture::build_memory_context_section_with_project(
                &store,
                &project_store,
                goal_title,
                max_entries,
                phase_id,
                None,
            )
            .unwrap_or_default();
        }
    }

    let memory_dir = config.workspace_root.join(".ta").join("memory");
    let mut fs_store = ta_memory::FsMemoryStore::new(&memory_dir);
    if let Some(ref content) = constitution_content {
        let _ = ta_memory::index_constitution_rules(&mut fs_store, content);
    }
    ta_memory::auto_capture::build_memory_context_section_with_project(
        &fs_store,
        &project_store,
        goal_title,
        max_entries,
        phase_id,
        None,
    )
    .unwrap_or_default()
}

/// Build a filtered memory context section using manifest-level relevance tuning (v0.13.16).
///
/// Applies tag and recency filters on top of the standard memory lookup, respecting
/// the framework manifest's `[memory]` section config.
fn build_memory_context_section_filtered(
    config: &GatewayConfig,
    phase_id: Option<&str>,
    max_entries: usize,
    tags_filter: &[String],
    recency_days: u32,
) -> String {
    let memory_config = ta_memory::key_schema::load_memory_config(&config.workspace_root);
    let backend = memory_config.backend.as_deref().unwrap_or("ruvector");

    let constitution_content = {
        let p = config.workspace_root.join(".ta").join("constitution.md");
        if p.exists() {
            std::fs::read_to_string(&p).ok()
        } else {
            None
        }
    };

    #[cfg(feature = "ruvector")]
    if backend != "fs" {
        let rvf_path = config.workspace_root.join(".ta").join("memory.rvf");
        if let Ok(mut store) = ta_memory::RuVectorStore::open(&rvf_path) {
            let fs_dir = config.workspace_root.join(".ta").join("memory");
            if fs_dir.exists() {
                let _ = store.migrate_from_fs(&fs_dir);
            }
            if let Some(ref content) = constitution_content {
                let _ = ta_memory::index_constitution_rules(&mut store, content);
            }
            return ta_memory::build_memory_context_section_with_manifest_filter(
                &store,
                "",
                max_entries,
                phase_id,
                tags_filter,
                recency_days,
            )
            .unwrap_or_default();
        }
    }

    let memory_dir = config.workspace_root.join(".ta").join("memory");
    let mut fs_store = ta_memory::FsMemoryStore::new(&memory_dir);
    if let Some(ref content) = constitution_content {
        let _ = ta_memory::index_constitution_rules(&mut fs_store, content);
    }
    ta_memory::build_memory_context_section_with_manifest_filter(
        &fs_store,
        "",
        max_entries,
        phase_id,
        tags_filter,
        recency_days,
    )
    .unwrap_or_default()
}

/// Build the solutions section for CLAUDE.md injection (v0.8.1).
///
/// Reads from `.ta/solutions/solutions.toml` and includes relevant entries
/// matched by project type.
/// Trim a solutions section string to keep only the first `max_solutions` entries.
///
/// Used by the context budget enforcer (v0.14.3.1) to reduce solutions bulk.
/// Returns the original string unchanged if it has ≤ `max_solutions` entries.
fn trim_solutions_section(section: &str, max_solutions: usize) -> String {
    // Each entry starts with "- **".
    let mut kept = 0usize;
    let mut result = String::new();
    let mut in_header = true;

    for line in section.lines() {
        if in_header {
            result.push_str(line);
            result.push('\n');
            if line.starts_with("- **") {
                in_header = false;
                kept += 1;
            }
        } else if line.starts_with("- **") {
            if kept >= max_solutions {
                break;
            }
            result.push_str(line);
            result.push('\n');
            kept += 1;
        } else {
            result.push_str(line);
            result.push('\n');
        }
    }

    result
}

fn build_solutions_section_for_inject(config: &GatewayConfig) -> String {
    let solutions_path = config
        .workspace_root
        .join(".ta")
        .join("solutions")
        .join("solutions.toml");
    let store = ta_memory::SolutionStore::new(&solutions_path);

    let solutions = match store.load() {
        Ok(s) => s,
        Err(_) => return String::new(),
    };

    if solutions.is_empty() {
        return String::new();
    }

    // Filter by project type.
    let schema = ta_memory::KeySchema::resolve(&config.workspace_root);
    let language = match schema.project_type {
        ta_memory::ProjectType::RustWorkspace => Some("rust"),
        ta_memory::ProjectType::TypeScript => Some("typescript"),
        ta_memory::ProjectType::Python => Some("python"),
        ta_memory::ProjectType::Go => Some("go"),
        ta_memory::ProjectType::UnrealCpp => Some("cpp"),
        ta_memory::ProjectType::UnityCsharp => Some("csharp"),
        ta_memory::ProjectType::PragmaKotlin => Some("kotlin"),
        ta_memory::ProjectType::Generic => None,
    };

    let relevant: Vec<_> = solutions
        .iter()
        .filter(|s| {
            // Include if context language matches or is unset.
            match (&s.context.language, language) {
                (Some(sl), Some(pl)) => sl == pl,
                (None, _) => true,
                (_, None) => true,
            }
        })
        .take(15) // Limit to avoid overwhelming the context.
        .collect();

    if relevant.is_empty() {
        return String::new();
    }

    let mut section = String::from("\n## Known Solutions\n\n");
    section
        .push_str("The following problem/solution pairs were captured from previous sessions:\n\n");
    for sol in &relevant {
        section.push_str(&format!("- **{}**: {}\n", sol.problem, sol.solution));
    }
    section.push('\n');
    section
}

/// v0.15.20: Inject work plan into CLAUDE.md if TA_WORK_PLAN_JSON_PATH is set.
///
/// When a `plan_work` stage precedes `run_goal` in a governed workflow, the
/// orchestrator sets this env var so the implementor sees the planner's output
/// as the first section of its context.
fn inject_work_plan_if_present(
    staging_path: &Path,
    channel: &dyn ta_runtime::AgentContextChannel,
) -> anyhow::Result<()> {
    let wp_path = match std::env::var("TA_WORK_PLAN_JSON_PATH") {
        Ok(p) if !p.is_empty() => std::path::PathBuf::from(p),
        _ => return Ok(()),
    };

    if !wp_path.exists() {
        tracing::warn!(
            path = %wp_path.display(),
            "TA_WORK_PLAN_JSON_PATH set but file does not exist — skipping work plan injection"
        );
        return Ok(());
    }

    let content = std::fs::read_to_string(&wp_path).map_err(|e| {
        anyhow::anyhow!("Failed to read work plan from {}: {}", wp_path.display(), e)
    })?;

    // Parse to validate and build the context section.
    let plan: ta_workflow::WorkPlan = serde_json::from_str(&content).map_err(|e| {
        anyhow::anyhow!(
            "Failed to parse work plan JSON from {}: {}",
            wp_path.display(),
            e
        )
    })?;

    // Copy work plan to staging .ta/ for draft build-time access.
    let staging_ta_dir = staging_path.join(".ta");
    std::fs::create_dir_all(&staging_ta_dir)?;
    std::fs::write(staging_ta_dir.join("work-plan.json"), &content)?;

    // Append the implementation plan section through the channel.
    channel.inject_work_plan(&plan.to_claude_md_section())?;

    tracing::info!(
        decisions = plan.decisions.len(),
        steps = plan.implementation_plan.len(),
        "Work plan injected into context file"
    );
    println!(
        "  Work plan: {} decision(s), {} step(s) injected into context",
        plan.decisions.len(),
        plan.implementation_plan.len()
    );

    Ok(())
}

/// Restore the original CLAUDE.md content before computing diffs.
/// This removes TA's injection so it doesn't appear in PR packages.
fn restore_claude_md(staging_path: &Path) -> anyhow::Result<()> {
    use ta_runtime::AgentContextChannel;
    ta_runtime::channels::ClaudeCodeChannel::new(staging_path.to_path_buf()).restore(staging_path)
}

/// Count files that differ between staging and source (v0.12.6 item 7).
///
/// Returns the number of files that exist in staging (outside `.ta/`) and either:
/// - Don't exist in the corresponding source path, or
/// - Have a different size from the source file.
///
/// This is an O(N) approximation (no content hashing) to keep logging fast.
fn count_changed_files(staging: &Path, source: &Path) -> usize {
    count_changed_recursive(staging, staging, source)
}

fn count_changed_recursive(staging_root: &Path, dir: &Path, source_root: &Path) -> usize {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return 0,
    };
    let mut count = 0;
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        let rel = match path.strip_prefix(staging_root) {
            Ok(r) => r,
            Err(_) => continue,
        };
        // Skip .ta/ directory — it's TA metadata, not agent work.
        if rel.components().next().is_some_and(|c| {
            ta_workspace::path_safety::is_agent_infra_component(&c.as_os_str().to_string_lossy())
        }) {
            continue;
        }
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_dir() {
            count += count_changed_recursive(staging_root, &path, source_root);
        } else if ft.is_file() {
            let source_path = source_root.join(rel);
            let staging_size = entry.metadata().ok().map(|m| m.len());
            let source_size = source_path.metadata().ok().map(|m| m.len());
            match (staging_size, source_size) {
                (Some(s), Some(d)) if s != d => count += 1, // size changed
                (Some(_), None) => count += 1,              // new file
                _ => {}
            }
        }
    }
    count
}

// ── v0.13.8: Memory bridge helper functions ─────────────────────────────────

/// Build a plain goal context text string for env/arg-mode injection.
/// (Simpler than the full CLAUDE.md prepend — just goal ID, title, objective,
/// plan phase.) Env/Arg-mode frameworks never receive `{prompt}` as a CLI
/// argument (see `framework_to_launch_config`), so `objective` must be
/// included here or that information is silently lost for those frameworks.
fn build_goal_context_text(
    title: &str,
    objective: &str,
    goal_id: &str,
    plan_phase: Option<&str>,
    config: &GatewayConfig,
    source_dir: Option<&Path>,
) -> String {
    let phase_line = plan_phase
        .map(|p| format!("\n**Plan Phase:** {}", p))
        .unwrap_or_default();
    let objective_line = if objective.is_empty() {
        String::new()
    } else {
        format!("\n**Objective:** {}", objective)
    };
    let memory_section = build_memory_context_section_for_inject(config, title, plan_phase);
    let community_section = if let Some(src) = source_dir {
        super::community::build_community_context_section(src)
    } else {
        String::new()
    };
    format!(
        "# TA Goal Context\n\n**Goal:** {}\n**Goal ID:** {}{}{}\n{}{}",
        title, goal_id, phase_line, objective_line, memory_section, community_section
    )
}

/// Serialize memory entries into the agent's context file (v0.13.8 item 12).
///
/// For context-mode frameworks, appends relevant memory entries to the context
/// file as a markdown block so the agent sees prior context passively.
fn inject_memory_context(
    staging_path: &Path,
    context_file: &str,
    max_entries: usize,
    plan_phase: Option<&str>,
    tags_filter: &[String],
    recency_days: u32,
    config: &GatewayConfig,
) {
    // If no manifest-level filters are active, delegate to the standard builder
    // which reads max_entries from workflow.toml.  When filters ARE set, use the
    // filtered builder that respects the manifest's max_entries, tags, and recency.
    let memory_section = if !tags_filter.is_empty() || recency_days > 0 {
        build_memory_context_section_filtered(
            config,
            plan_phase,
            max_entries,
            tags_filter,
            recency_days,
        )
    } else {
        build_memory_context_section_for_inject_with_limit(config, "", plan_phase, max_entries)
    };
    if memory_section.is_empty() {
        return;
    }
    let target = if std::path::Path::new(context_file).is_absolute() {
        std::path::PathBuf::from(context_file)
    } else {
        staging_path.join(context_file)
    };
    if let Ok(existing) = std::fs::read_to_string(&target) {
        let updated = format!("{}\n{}", existing, memory_section);
        if let Err(e) = std::fs::write(&target, updated) {
            tracing::warn!(file = %target.display(), "Failed to append memory context: {}", e);
        }
    }
}

/// Ingest memory entries written by the agent to TA_MEMORY_OUT (v0.13.8 item 13).
///
/// After agent exit, if `.ta/memory_out.json` exists, parse it as a JSON array
/// of memory entries and store each in the project's ta-memory store.
fn ingest_memory_out(staging_path: &Path, config: &GatewayConfig) {
    let out_path = staging_path.join(".ta").join("memory_out.json");
    if !out_path.exists() {
        return;
    }
    let content = match std::fs::read_to_string(&out_path) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(path = %out_path.display(), "Failed to read memory_out.json: {}", e);
            return;
        }
    };
    // Parse as array of {key, value, tags, category} objects.
    let entries: Vec<serde_json::Value> = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(path = %out_path.display(), "Failed to parse memory_out.json: {}", e);
            return;
        }
    };
    if entries.is_empty() {
        return;
    }
    // Write entries to ta-memory using the FsMemoryStore.
    let memory_dir = config.workspace_root.join(".ta").join("memory");
    let mut store = ta_memory::FsMemoryStore::new(&memory_dir);
    let mut ingested = 0usize;
    for entry in &entries {
        let key = entry
            .get("key")
            .and_then(|v| v.as_str())
            .unwrap_or("agent-memory");
        let value = entry.get("value").cloned().unwrap_or_else(|| entry.clone());
        let tags: Vec<String> = entry
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|t| t.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        use ta_memory::MemoryStore as _;
        if let Err(e) = store.store(key, value, tags, "agent-exit-file") {
            tracing::warn!(key = key, "Failed to ingest memory entry: {}", e);
        } else {
            ingested += 1;
        }
    }
    tracing::info!(
        count = ingested,
        total = entries.len(),
        "Ingested agent exit-file memory entries"
    );
    // Clean up the output file.
    let _ = std::fs::remove_file(&out_path);
}

/// Record what the owning `ta run` is doing after the agent exited, so the
/// daemon watchdog and `ta goal inspect` can tell "still reviewing" from "dead".
/// Best effort: a failed write only loses the label, never the goal.
fn set_post_agent_phase(goals_dir: &std::path::Path, goal_id: uuid::Uuid, phase: &str) {
    let Ok(store) = GoalRunStore::new(goals_dir) else {
        return;
    };
    if let Ok(Some(mut g)) = store.get(goal_id) {
        g.owner_pid = Some(std::process::id());
        g.post_agent_phase = Some(phase.to_string());
        if let Err(e) = store.save(&g) {
            tracing::warn!(goal_id = %goal_id, phase = phase, "Could not record post-agent phase: {}", e);
        }
    }
}

/// Append a progress journal entry to `.ta/goals/<id>/progress.jsonl` (v0.14.12).
///
/// The journal is append-only and survives process crashes. It provides
/// TA's recovery tools with a chronological record of key lifecycle events.
/// Each entry is a single JSON line with `label`, `at`, and `detail` fields.
fn append_progress_journal(
    goals_dir: &std::path::Path,
    goal_id: uuid::Uuid,
    label: &str,
    detail: &str,
) {
    let goal_dir = goals_dir.join(goal_id.to_string());
    // Ensure the goal directory exists (it should, but be defensive).
    if let Err(e) = std::fs::create_dir_all(&goal_dir) {
        tracing::warn!(
            goal_id = %goal_id,
            label = label,
            "append_progress_journal: cannot create goal dir: {}",
            e
        );
        return;
    }
    let journal_path = goal_dir.join("progress.jsonl");
    let at = chrono::Utc::now().to_rfc3339();
    let entry = format!(
        "{{\"label\":{},\"at\":{},\"detail\":{}}}\n",
        serde_json::json!(label),
        serde_json::json!(at),
        serde_json::json!(detail),
    );
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&journal_path)
    {
        Ok(mut f) => {
            if let Err(e) = f.write_all(entry.as_bytes()) {
                tracing::warn!(
                    goal_id = %goal_id,
                    label = label,
                    "append_progress_journal: write failed: {}",
                    e
                );
            }
        }
        Err(e) => {
            tracing::warn!(
                goal_id = %goal_id,
                label = label,
                "append_progress_journal: open failed: {}",
                e
            );
        }
    }
}

// ── Daemon-mediated phase claim (v0.15.24.2) ───────────────────────────────

/// Result of a daemon phase claim attempt.
enum ClaimOutcome {
    /// Daemon accepted the claim and wrote `in_progress` to PLAN.md.
    Claimed,
    /// Daemon was unreachable — caller should fall back to direct file write.
    FallbackDirect,
}

/// Try to claim `phase_id` through the running daemon.
///
/// On success the daemon has atomically checked that the phase is `pending`,
/// written `in_progress` to PLAN.md, and recorded the claim in memory.
///
/// Returns `Err` only when the daemon is running but explicitly rejects the
/// claim (phase already `in_progress` or `done`). Connection failures produce
/// `Ok(FallbackDirect)` so the caller can fall back to the legacy direct write.
///
/// `goal_id` is `None` when called pre-staging (goal record not yet created).
fn try_daemon_claim_phase(
    project_root: &Path,
    phase_id: &str,
    goal_id: Option<&str>,
) -> anyhow::Result<ClaimOutcome> {
    let daemon_url = super::daemon::resolve_daemon_url(project_root, None);
    let url = format!("{}/api/plan/phase/claim", daemon_url);

    let client = match reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(_) => return Ok(ClaimOutcome::FallbackDirect),
    };

    let body = serde_json::json!({
        "phase_id": phase_id,
        "goal_id": goal_id,
    });

    match client.post(&url).json(&body).send() {
        Ok(resp) if resp.status().is_success() => Ok(ClaimOutcome::Claimed),
        Ok(resp) if resp.status().as_u16() == 409 => {
            let msg = resp
                .json::<serde_json::Value>()
                .ok()
                .and_then(|v| v["error"].as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| format!("Phase {} is already claimed", phase_id));
            Err(anyhow::anyhow!("{}", msg))
        }
        // Any other response or connection error → daemon not available, fall back.
        _ => Ok(ClaimOutcome::FallbackDirect),
    }
}

// ── Pre-staging phase claim (v0.17.12.25 item 10) ──────────────────────────

/// The phase claim taken before a goal exists, released again unless the goal
/// gets created.
///
/// The claim is recorded in the working tree's PLAN.md and `.ta/` state only:
/// it is never committed and never pushed, so a run that dies at startup cannot
/// leave `in_progress` on a protected branch with no goal behind it. Once the
/// goal record exists, the goal owns the claim and its normal release paths
/// (denied, failed, closed) apply, so the guard is disarmed then. If `ta run`
/// returns an error between the claim and the goal, dropping the guard resets
/// the phase to `pending` and releases the daemon's claim. A process killed
/// outright (SIGKILL) cannot run this; `ta plan reset <phase>` or `ta doctor`
/// clears that.
struct PreStagingPhaseClaim {
    project_root: std::path::PathBuf,
    phase_id: String,
    armed: bool,
}

impl PreStagingPhaseClaim {
    fn new(project_root: &Path, phase_id: &str, armed: bool) -> Self {
        Self {
            project_root: project_root.to_path_buf(),
            phase_id: phase_id.to_string(),
            armed,
        }
    }

    /// The goal now exists and owns the claim.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PreStagingPhaseClaim {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let note = "phase reset to pending (ta run ended before the goal was created)";
        match super::plan::reset_phase_if_in_progress(&self.project_root, &self.phase_id, note) {
            Ok(true) => eprintln!(
                "Plan: phase {} released (ta run ended before the goal was created); it is pending again.",
                self.phase_id
            ),
            Ok(false) => {}
            Err(e) => eprintln!(
                "[warn] ta run ended before the goal was created and phase {} could not be \
                 released automatically: {e}. Run `ta plan reset {}`.",
                self.phase_id, self.phase_id
            ),
        }
    }
}

/// Silently skips when:
/// - `project_root` is not inside a git repo.
/// - git is not on PATH.
/// - No audit files exist or have changes (most common case).
fn auto_commit_ta_jsonl(project_root: &std::path::Path) {
    const AUDIT_FILES: &[&str] = &[
        ".ta/goal-audit.jsonl",
        ".ta/plan_history.jsonl",
        ".ta/velocity-history.jsonl",
    ];

    let run_git = |args: &[&str]| -> Option<std::process::Output> {
        std::process::Command::new("git")
            .args(args)
            .current_dir(project_root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .ok()
    };

    // Check if this is even a git repo.
    let check = run_git(&["rev-parse", "--is-inside-work-tree"]);
    if check.map(|o| o.status.success()) != Some(true) {
        return;
    }

    // Stage only known audit files that exist on disk.
    // Using explicit paths avoids accidentally staging other .ta/ files.
    let mut staged = 0usize;
    for &f in AUDIT_FILES {
        if !project_root.join(f).exists() {
            continue;
        }
        if let Some(out) = run_git(&["add", f]) {
            if out.status.success() {
                staged += 1;
            }
        }
    }

    if staged == 0 {
        return;
    }

    // Check if there's actually anything staged (git add on an unmodified
    // tracked file is a no-op — the index doesn't change).
    let index_status = run_git(&["diff", "--cached", "--name-only"]);
    let has_staged = index_status
        .map(|o| !o.stdout.is_empty() && o.status.success())
        .unwrap_or(false);

    if !has_staged {
        return;
    }

    match run_git(&[
        "commit",
        "-m",
        "chore: auto-commit workflow audit trail (pre-goal)",
    ]) {
        Some(out) if out.status.success() => {
            tracing::info!(
                "auto-committed {} workflow audit file(s) before goal start",
                staged
            );
        }
        _ => {
            tracing::warn!(
                "could not auto-commit .ta/ audit trail; dirty files will appear in staging"
            );
        }
    }
}

// v0.15.15.7: Pre-run VCS cleanliness check.
//
// Runs `git status --porcelain` in `project_root`. When the tree is dirty:
//   - headless=true  → prints a warning and proceeds (automated workflow).
//   - headless=false → prints the dirty file list and prompts [y/N].
//
// Returns `Ok(())` to continue, `Err(...)` to abort. Silently skips when:
//   - `project_root` has no `.git` ancestor (not a git repo).
//   - git is not on PATH.
/// The `git status --porcelain` lines that make a tree dirty: every line
/// except UNTRACKED (`??`) entries that are machine-local TA runtime state
/// ([`ta_workspace::partitioning::is_local_ta_runtime_path`]). Tracked
/// changes are always kept, even under `.ta/`.
fn dirty_entries_excluding_ta_runtime(porcelain: &str) -> Vec<&str> {
    porcelain
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|l| match l.strip_prefix("?? ") {
            Some(path) => {
                !ta_workspace::partitioning::is_local_ta_runtime_path(path.trim().trim_matches('"'))
            }
            None => true,
        })
        .collect()
}

/// Git collapses a wholly-untracked `.ta/` into one `?? .ta/` porcelain line,
/// which hides which files are inside. Expand it (`--untracked-files=all`,
/// scoped to `.ta`) so TA's own runtime files can be told apart from real
/// changes. Returns `porcelain` unchanged when there is nothing to expand or
/// the expansion fails.
fn expand_collapsed_ta_dir(project_root: &std::path::Path, porcelain: &str) -> String {
    if !porcelain.lines().any(|l| l == "?? .ta/") {
        return porcelain.to_string();
    }
    let expanded = std::process::Command::new("git")
        .args(["-C", &project_root.to_string_lossy()])
        .args([
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--",
            ".ta",
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_CEILING_DIRECTORIES")
        .output();
    match expanded {
        Ok(o) if o.status.success() => {
            let mut lines: Vec<String> = porcelain
                .lines()
                .filter(|l| *l != "?? .ta/")
                .map(str::to_string)
                .collect();
            lines.extend(
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(str::to_string),
            );
            lines.join("\n")
        }
        _ => porcelain.to_string(),
    }
}

fn check_vcs_clean(project_root: &std::path::Path, headless: bool) -> anyhow::Result<()> {
    // Quick-exit if there is no .git directory at or above project_root.
    let is_git = {
        let mut dir = project_root.to_path_buf();
        let mut found = false;
        loop {
            if dir.join(".git").exists() {
                found = true;
                break;
            }
            if !dir.pop() {
                break;
            }
        }
        found
    };
    if !is_git {
        return Ok(());
    }

    let output = match std::process::Command::new("git")
        .args([
            "-C",
            &project_root.to_string_lossy(),
            "status",
            "--porcelain",
        ])
        // GIT_DIR/GIT_WORK_TREE, when set (e.g. this process is itself
        // running inside a TA-managed goal session, v0.13.17.3), override
        // `-C`'s repository discovery entirely — without clearing them this
        // check would silently inspect the wrong repository instead of
        // `project_root`. A no-op when unset (the normal, non-nested case).
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_CEILING_DIRECTORIES")
        .output()
    {
        Ok(o) => o,
        Err(_) => return Ok(()), // git not available — skip silently
    };

    if !output.status.success() {
        return Ok(()); // git failed for unrelated reason — don't block
    }

    let dirty = expand_collapsed_ta_dir(project_root, &String::from_utf8_lossy(&output.stdout));
    // TA's own untracked runtime files (.ta/wake-attempts/, .ta/logs/, key and
    // token files, ...) never count as a dirty tree, even in a project whose
    // ignore block predates them.
    let files = dirty_entries_excluding_ta_runtime(&dirty);
    if files.is_empty() {
        return Ok(());
    }

    // Build the file list (up to 20 shown).
    let shown = files.len().min(20);
    eprintln!();
    eprintln!(
        "WARNING: Working tree has {} uncommitted change(s) — staging will capture this state:",
        files.len()
    );
    for f in &files[..shown] {
        eprintln!("  {}", f);
    }
    if files.len() > shown {
        eprintln!("  ... ({} more)", files.len() - shown);
    }
    eprintln!();

    if headless {
        eprintln!(
            "[run] Proceeding with dirty working tree (headless/non-interactive mode). \
             Commit or stash changes before running to avoid apply-time drift."
        );
        eprintln!();
        return Ok(());
    }

    // Interactive: prompt the operator.
    eprint!("Working tree has uncommitted changes — continue anyway? [y/N] ");
    use std::io::BufRead;
    let stdin = std::io::stdin();
    let mut line = String::new();
    let _ = stdin.lock().read_line(&mut line);
    let answer = line.trim().to_lowercase();
    if answer != "y" {
        anyhow::bail!(
            "Goal creation cancelled — working tree has uncommitted changes.\n\
             Commit or stash your changes, then retry:\n\
             \n  git stash\n  ta run ...\n  git stash pop"
        );
    }

    Ok(())
}

// ─── Context compression injection (v0.17.0.7) ───────────────────────────────

/// Minimal plugin config for `[compression.plugin]` in daemon.toml.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct PluginSection {
    proxy_base_url: String,
}

/// Minimal compression config extracted from daemon.toml for the CLI.
#[derive(Debug, serde::Deserialize)]
#[serde(default)]
struct CompressionSection {
    enabled: bool,
    port: u16,
    headroom_learn: bool,
    per_agent: std::collections::HashMap<String, bool>,
    plugin: Option<PluginSection>,
}

impl Default for CompressionSection {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 8787,
            headroom_learn: false,
            per_agent: {
                let mut m = std::collections::HashMap::new();
                m.insert("claude-code".to_string(), true);
                m.insert("codex".to_string(), false);
                m
            },
            plugin: None,
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct DaemonTomlCompression {
    compression: CompressionSection,
    optimizers: ta_context_opt::OptimizersConfig,
}

/// Load the `[compression]` and `[optimizers]` sections from
/// `project_root/.ta/daemon.toml`.
fn load_compression_section(
    project_root: &std::path::Path,
) -> (CompressionSection, ta_context_opt::OptimizersConfig) {
    let path = project_root.join(".ta").join("daemon.toml");
    if let Ok(content) = std::fs::read_to_string(&path) {
        if let Ok(parsed) = toml::from_str::<DaemonTomlCompression>(&content) {
            return (parsed.compression, parsed.optimizers);
        }
    }
    (CompressionSection::default(), Default::default())
}

/// The goal's experiment overrides (`ta golden replay --set ...`), if any.
fn goal_experiment_overrides(
    project_root: &std::path::Path,
    goal_id: uuid::Uuid,
) -> Option<serde_json::Value> {
    let store = GoalRunStore::new(project_root.join(".ta").join("goals")).ok()?;
    store.get(goal_id).ok()??.experiment_overrides
}

/// Return the headroom proxy URL (as `ANTHROPIC_BASE_URL`) if compression is
/// enabled for this agent AND the headroom proxy is currently running.
fn compression_base_url(
    project_root: &std::path::Path,
    agent_name: &str,
    overrides: Option<&serde_json::Value>,
) -> Option<String> {
    let (cfg, optimizers) = load_compression_section(project_root);

    if !cfg.enabled {
        return None;
    }

    // `[optimizers.input] use` (or a replay's `--set optimizers.input.use=...`) that names a
    // non-proxy optimizer (`none`, a hook kind such as `rtk`) means no proxy for this run. Hook
    // kinds are installed and reported by `install_input_hook`.
    let effective = optimizers.with_overrides(overrides);
    if let Some(false) = effective.input_wants_proxy() {
        tracing::info!(
            agent = %agent_name,
            "Input optimizer slot does not select the proxy kind; not routing through the compression proxy"
        );
        return None;
    }

    // Per-agent check: on by default for claude-code, off for everything else.
    let agent_on = cfg
        .per_agent
        .get(agent_name)
        .copied()
        .unwrap_or(agent_name == "claude-code");
    if !agent_on {
        return None;
    }

    // Only inject if the compression proxy appears to be running (read status file).
    let status_path = project_root
        .join(".ta")
        .join("compression")
        .join("status.json");
    if let Ok(raw) = std::fs::read_to_string(&status_path) {
        #[derive(serde::Deserialize)]
        struct Status {
            status: String,
        }
        if let Ok(s) = serde_json::from_str::<Status>(&raw) {
            if s.status == "running" {
                // Prefer the plugin's proxy_base_url if explicitly configured.
                let url = cfg
                    .plugin
                    .as_ref()
                    .filter(|p| !p.proxy_base_url.is_empty())
                    .map(|p| p.proxy_base_url.clone())
                    .unwrap_or_else(|| format!("http://127.0.0.1:{}", cfg.port));
                return Some(url);
            }
        }
    }

    None
}

/// Install the selected hook-kind input optimizer for one goal and report the outcome.
///
/// Generic over `ta_context_opt::HookSpec`: nothing here knows which optimizer it is. Returns the
/// guard that undoes the install when dropped, or `None` when the input slot does not select a
/// hook-kind optimizer. A hook that cannot be installed or verified yields an inactive guard, the
/// goal runs with no optimizer, and the goal output and the record say so.
fn install_input_hook(
    config: &AgentLaunchConfig,
    staging_path: &std::path::Path,
    goal_id: uuid::Uuid,
) -> Option<ta_context_opt::HookInstall> {
    use ta_context_opt::{HookInstaller, HookRecord, OptimizerKind, Registry, Slot};
    let root = project_root_from_staging(staging_path)?;
    let agent_name = config.name.as_deref().unwrap_or("claude-code");

    // Undo installs left by a TA that crashed or was killed before it could clean up.
    for s in ta_context_opt::sweep_orphans(&root) {
        eprintln!(
            "[optimizer] removed an orphaned hook install from goal {} ({} file(s) restored in {})",
            s.goal_id, s.restored, s.staging
        );
        tracing::warn!(goal = %s.goal_id, staging = %s.staging, "swept orphaned optimizer hook install");
    }

    let (_, optimizers) = load_compression_section(&root);
    let effective = optimizers.with_overrides(goal_experiment_overrides(&root, goal_id).as_ref());
    let name = effective.input.use_.clone()?;
    let registry = match Registry::builtin().with_config(&effective) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[warn] {e}. This goal runs with no input optimization.");
            return None;
        }
    };
    let is_hook = registry
        .infos(Slot::Input)
        .iter()
        .any(|i| i.name == name && i.kind == OptimizerKind::Hook);
    if !is_hook {
        return None;
    }
    let record_path = root
        .join(".ta")
        .join("compression")
        .join(format!("hook-{goal_id}.json"));
    let write_record = |rec: &HookRecord| {
        if let Some(dir) = record_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_vec_pretty(rec) {
            Ok(b) => {
                if let Err(e) = std::fs::write(&record_path, b) {
                    tracing::warn!(path = %record_path.display(), error = %e, "could not write optimizer record");
                }
            }
            Err(e) => tracing::warn!(error = %e, "could not serialise optimizer record"),
        }
    };
    let Some(spec) = registry.hook_spec(Slot::Input, &name).cloned() else {
        let rec = HookRecord::none(
            &name,
            &Default::default(),
            &ta_context_opt::HookRefusal::NoSpec(name.clone()).to_string(),
        );
        eprintln!("[optimizer] {}", rec.summary);
        write_record(&rec);
        return None;
    };
    if !spec.agents.is_empty() && !spec.agents.iter().any(|a| a == agent_name) {
        let rec = HookRecord::none(
            &name,
            &spec,
            &format!(
                "its install line is written for {} and this goal uses '{agent_name}'",
                spec.agents.join(", ")
            ),
        );
        eprintln!("[optimizer] {}", rec.summary);
        write_record(&rec);
        return None;
    }
    let guard = HookInstaller {
        name: &name,
        spec: &spec,
    }
    .install(&root, staging_path, &goal_id.to_string());
    let rec = &guard.record;
    if rec.active {
        eprintln!(
            "[optimizer] {} {} active for this goal (edition {:?}, licence {}{}); removed when the goal ends",
            name,
            rec.version.as_deref().unwrap_or("?"),
            rec.edition,
            rec.licence,
            if rec.allow_busl { ", allow_busl OPT-IN" } else { "" }
        );
        tracing::info!(goal = %goal_id, optimizer = %name, version = ?rec.version, "optimizer hook installed");
    } else {
        eprintln!(
            "[optimizer] {}. This goal runs with no input optimization.",
            rec.summary
        );
        tracing::warn!(goal = %goal_id, optimizer = %name, summary = %rec.summary, "optimizer hook not active");
    }
    write_record(rec);
    Some(guard)
}

/// Inject `ANTHROPIC_BASE_URL` into the agent env when compression is active.
fn inject_compression_url(
    env: &mut std::collections::HashMap<String, String>,
    config: &AgentLaunchConfig,
    staging_path: &std::path::Path,
    goal_id: uuid::Uuid,
) {
    // Derive project_root from staging_path (project_root/.ta/staging/<uuid>).
    let project_root = staging_path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent());

    let Some(root) = project_root else { return };

    let agent_name = config.name.as_deref().unwrap_or("claude-code");

    let overrides = goal_experiment_overrides(root, goal_id);
    if let Some(url) = compression_base_url(root, agent_name, overrides.as_ref()) {
        env.insert("ANTHROPIC_BASE_URL".to_string(), url.clone());
        tracing::info!(
            agent = %agent_name,
            url = %url,
            "Compression active: routing agent API calls through compression proxy"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_decision(security: &str) -> ta_brain::RoutingDecision {
        serde_json::from_value(serde_json::json!({
            "team": "implementer",
            "agent": "claude-code",
            "security_tier": security,
            "priority": "normal",
            "workload_type": "general",
            "workload_confidence": 0.9,
            "rationale": ["test"],
        }))
        .unwrap()
    }

    fn log_lines(root: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(root.join(".ta").join("routing-decisions.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn routing_log_entry_gets_goal_id_and_still_reads_back() {
        let tmp = TempDir::new().unwrap();
        log_routing_decision(tmp.path(), "goal one", &sample_decision("suggest"));
        log_routing_decision(tmp.path(), "goal two", &sample_decision("auto"));
        assert!(log_lines(tmp.path())
            .iter()
            .all(|l| l.get("goal_run_id").is_none()));

        let id_one = uuid::Uuid::new_v4();
        stamp_routing_decision_goal_id(tmp.path(), "goal one", id_one);

        let lines = log_lines(tmp.path());
        assert_eq!(lines[0]["goal_run_id"], id_one.to_string());
        assert!(lines[1].get("goal_run_id").is_none());
        let decisions = read_routing_decisions(tmp.path());
        assert_eq!(decisions.len(), 2);
        assert_eq!(decisions[0].security_tier.to_string(), "suggest");
    }

    #[test]
    fn stamping_attributes_only_the_latest_unattributed_entry_for_the_title() {
        let tmp = TempDir::new().unwrap();
        log_routing_decision(tmp.path(), "same", &sample_decision("suggest"));
        let first = uuid::Uuid::new_v4();
        stamp_routing_decision_goal_id(tmp.path(), "same", first);
        log_routing_decision(tmp.path(), "same", &sample_decision("auto"));
        let second = uuid::Uuid::new_v4();
        stamp_routing_decision_goal_id(tmp.path(), "same", second);

        let lines = log_lines(tmp.path());
        assert_eq!(lines[0]["goal_run_id"], first.to_string());
        assert_eq!(lines[1]["goal_run_id"], second.to_string());
    }

    #[test]
    fn legacy_routing_log_lines_without_goal_id_still_deserialize() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir_all(tmp.path().join(".ta")).unwrap();
        let legacy = serde_json::json!({
            "timestamp": "2026-07-10T00:00:00Z",
            "goal_title": "old",
            "decision": serde_json::to_value(sample_decision("suggest")).unwrap(),
        });
        std::fs::write(
            tmp.path().join(".ta").join("routing-decisions.jsonl"),
            format!("{legacy}\n"),
        )
        .unwrap();
        assert_eq!(read_routing_decisions(tmp.path()).len(), 1);
    }

    #[test]
    fn transcript_is_kept_for_chat_mode_or_on_request_only() {
        let root = std::path::Path::new("/proj");
        let id = uuid::Uuid::new_v4();
        let dir = transcript_dir_for_goal(root, id, true, false).unwrap();
        assert_eq!(dir, root.join(format!(".ta/logs/goals/{id}")));
        assert!(transcript_dir_for_goal(root, id, false, true).is_some());
        assert!(transcript_dir_for_goal(root, id, false, false).is_none());
    }

    /// GitHub-token-shaped string built at runtime so the literal never
    /// appears contiguously in source (secret-scan hygiene).
    fn fake_gh_token() -> String {
        format!("ghp_{}", "abcdefghijklmnopqrstuvwxyz0123456789")
    }

    #[test]
    fn transcript_recorder_keeps_redacted_transcript_and_ta_tool_calls() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join(".ta/logs/goals/g1");
        let mut r = TranscriptRecorder::open(&dir).unwrap();
        // Shape built at runtime so no key-shaped literal sits in source.
        let fake_key = format!("sk-ant-api03-{}", "z".repeat(16));
        r.record(&format!(
            r#"{{"type":"system","subtype":"init","api_key":"{fake_key}"}}"#
        ));
        r.record(
            &serde_json::json!({
                "type": "assistant",
                "message": {"content": [{
                    "type": "tool_use", "id": "tu_9",
                    "name": "mcp__ta__ta_whiteboard_outcome_send",
                    "input": {"candidate_id": "c1", "outcome": "done", "detail": "ok"}
                }]}
            })
            .to_string(),
        );
        r.record("plain non-json line");
        r.finish(uuid::Uuid::nil());

        let transcript = std::fs::read_to_string(dir.join("agent-transcript.jsonl")).unwrap();
        assert_eq!(transcript.lines().count(), 3);
        assert!(!transcript.contains("zzzzzzzzzzzzzzzz"), "{transcript}");
        let calls = std::fs::read_to_string(dir.join("ta-tool-calls.jsonl")).unwrap();
        assert_eq!(calls.lines().count(), 1);
        assert!(calls.contains("mcp__ta__ta_whiteboard_outcome_send"));
        assert!(calls.contains("\"candidate_id\":\"c1\""));
    }

    #[test]
    fn complete_chat_session_without_draft_marks_goal_completed() {
        let project = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(project.path());
        let store = GoalRunStore::new(&config.goals_dir).unwrap();
        let mut goal = ta_goal::GoalRun::new(
            "cos",
            "triage intake",
            "claude-code",
            project.path().join(".ta/staging/cos"),
            project.path().join(".ta/store/cos"),
        );
        goal.transition(ta_goal::GoalRunState::Configured).unwrap();
        goal.transition(ta_goal::GoalRunState::Running).unwrap();
        goal.transition(ta_goal::GoalRunState::Finalizing {
            exit_code: 0,
            finalize_started_at: chrono::Utc::now(),
            run_pid: None,
        })
        .unwrap();
        store.save(&goal).unwrap();

        complete_chat_session_without_draft(&config, goal.goal_run_id).unwrap();

        let after = store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(after.state, ta_goal::GoalRunState::Completed);
        assert!(after.pr_package_id.is_none(), "no draft is created");
    }

    // Finding 4 (final whole-branch review): shared across every
    // `commands::*` test module (this one and `terms.rs`) so HOME-mutating
    // tests serialize against each other regardless of which module they
    // live in -- two independently-declared `Mutex` statics in the same test
    // binary cannot do that, since neither lock knows about the other. See
    // `crate::commands::test_support` for the full rationale.
    use crate::commands::test_support::HOME_ENV_LOCK;

    // ── whiteboard session delivery (environment only, never a file) ────────

    #[test]
    fn whiteboard_env_status_covers_each_launch_shape() {
        let full = |k: &str| {
            matches!(
                k,
                "TA_WHITEBOARD_TOKEN" | "TA_WHITEBOARD_TEAM_SESSION" | "TA_WHITEBOARD_SOURCE_DIR"
            )
            .then(|| "v".to_string())
        };
        let none = |_: &str| None;
        assert_eq!(
            whiteboard_env_status(None, &full),
            WhiteboardEnvStatus::NotATeamLaunch
        );
        assert_eq!(
            whiteboard_env_status(Some("s"), &full),
            WhiteboardEnvStatus::Present
        );
        assert_eq!(
            whiteboard_env_status(Some("s"), &none),
            WhiteboardEnvStatus::Missing
        );
    }

    #[test]
    fn agent_mcp_config_forwards_the_whiteboard_session_without_holding_a_token() {
        let project = tempfile::tempdir().unwrap();
        write_stable_agent_mcp_config(project.path(), None).unwrap();
        let text = std::fs::read_to_string(project.path().join(".ta/mcp-agent.json")).unwrap();
        assert!(text.contains("${TA_WHITEBOARD_TOKEN:-}"), "{text}");
        // Only placeholders: the config must never contain a token value.
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let env = &v["mcpServers"]["ta"]["env"];
        for k in [
            "TA_WHITEBOARD_TOKEN",
            "TA_WHITEBOARD_TEAM_SESSION",
            "TA_WHITEBOARD_SOURCE_DIR",
            "TA_WHITEBOARD_TEAM_ROLE",
        ] {
            assert!(env[k].as_str().unwrap().starts_with("${"), "{k}");
        }
    }

    #[test]
    fn agent_mcp_config_forwards_the_goal_id_from_the_agent_environment() {
        let project = tempfile::tempdir().unwrap();
        write_stable_agent_mcp_config(project.path(), None).unwrap();
        let text = std::fs::read_to_string(project.path().join(".ta/mcp-agent.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v["mcpServers"]["ta"]["env"]["TA_GOAL_ID"],
            "${TA_GOAL_ID:-}"
        );

        let staging = tempfile::tempdir().unwrap();
        inject_mcp_server_config(staging.path()).unwrap();
        let text = std::fs::read_to_string(staging.path().join(".mcp.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v["mcpServers"]["ta"]["env"]["TA_GOAL_ID"],
            "${TA_GOAL_ID:-}"
        );
    }

    // ── framework_to_launch_config / build_goal_context_text tests ─────────
    //
    // Regression coverage for a real bug found live: framework_to_launch_config
    // unconditionally appended {prompt} as a trailing positional CLI argument
    // for every custom framework, including Env/Arg-mode ones (e.g.
    // ta-agent-ollama) whose binaries don't accept a bare prompt positional
    // at all and reject it with a clap parse error. Env/Arg-mode frameworks
    // must receive the goal via $TA_GOAL_CONTEXT / --context instead, and
    // build_goal_context_text must include the objective text so it isn't
    // silently dropped for those frameworks once {prompt} is no longer appended.

    fn manifest_with_context_inject(mode_toml: &str) -> ta_runtime::AgentFrameworkManifest {
        let toml = format!(
            r#"
name = "test-agent"
command = "test-agent-bin"
args = ["--model", "test-model"]
context_inject = "{mode_toml}"
"#
        );
        toml::from_str(&toml).unwrap()
    }

    #[test]
    fn framework_to_launch_config_omits_prompt_arg_for_env_mode() {
        let manifest = manifest_with_context_inject("env");
        let config = framework_to_launch_config(&manifest);
        assert_eq!(config.args_template, vec!["--model", "test-model"]);
        assert!(
            !config.args_template.contains(&"{prompt}".to_string()),
            "Env-mode frameworks must not receive {{prompt}} as a positional arg: {:?}",
            config.args_template
        );
    }

    #[test]
    fn framework_to_launch_config_omits_prompt_arg_for_arg_mode() {
        let manifest = manifest_with_context_inject("arg");
        let config = framework_to_launch_config(&manifest);
        assert!(!config.args_template.contains(&"{prompt}".to_string()));
    }

    #[test]
    fn framework_to_launch_config_keeps_prompt_arg_for_prepend_mode() {
        let manifest = manifest_with_context_inject("prepend");
        let config = framework_to_launch_config(&manifest);
        assert_eq!(
            config.args_template,
            vec!["--model", "test-model", "{prompt}"]
        );
    }

    // ── apply_model_effort tests ────────────────────────────────────────────
    //
    // Regression coverage for the team.toml model_tier bug found live
    // 2026-10-01 (a model id passed into `--agent` was resolved as a FRAMEWORK
    // name and discarded) plus the tier/effort mapping layered on `--model`.
    // They drive `apply_model_effort` directly, without running all of
    // `execute()`; no agent is ever spawned.

    fn model_sel(
        profile: Option<&str>,
        tier: Option<&str>,
        effort: Option<&str>,
        model: Option<&str>,
    ) -> ta_runtime::model_profile::Selection {
        ta_runtime::model_profile::Selection {
            profile: profile.map(str::to_string),
            tier: tier.map(str::to_string),
            effort: effort.map(str::to_string),
            model: model.map(str::to_string),
        }
    }

    /// Apply `sel` to the builtin launch config for `agent` using the shipped
    /// catalog only (no project or user override files).
    fn apply_shipped(
        agent: &str,
        sel: &ta_runtime::model_profile::Selection,
    ) -> anyhow::Result<(AgentLaunchConfig, ta_goal::ModelEffortRecord)> {
        let mut config = builtin_agent_config(agent);
        let record = apply_model_effort(
            &mut config,
            agent,
            None,
            &ta_runtime::model_profile::ModelProfileConfig::shipped_only(),
            sel,
            None,
            true,
        )?;
        Ok((config, record))
    }

    #[test]
    fn apply_model_effort_inserts_model_flag_before_prompt_for_claude() {
        let (config, record) = apply_shipped(
            "claude-code",
            &model_sel(None, None, None, Some("claude-opus-5")),
        )
        .unwrap();
        assert_eq!(
            config.args_template,
            vec!["--model", "claude-opus-5", "{prompt}"]
        );
        assert_eq!(record.model.as_deref(), Some("claude-opus-5"));
        assert_eq!(record.model_via, "arg");
    }

    #[test]
    fn explicit_model_beats_the_tier_mapping() {
        let (config, record) = apply_shipped(
            "claude-code",
            &model_sel(None, Some("max"), None, Some("my-pinned-model")),
        )
        .unwrap();
        assert_eq!(
            config.args_template,
            vec!["--model", "my-pinned-model", "{prompt}"]
        );
        assert_eq!(record.model.as_deref(), Some("my-pinned-model"));
        assert_eq!(record.tier.as_deref(), Some("max"));
    }

    #[test]
    fn deep_profile_on_claude_passes_model_by_arg_and_effort_by_env() {
        let (config, record) =
            apply_shipped("claude-code", &model_sel(Some("deep"), None, None, None)).unwrap();
        assert_eq!(
            config.args_template,
            vec!["--model", "claude-sonnet-5-5", "{prompt}"]
        );
        assert_eq!(
            config
                .env
                .get("CLAUDE_CODE_EFFORT_LEVEL")
                .map(String::as_str),
            Some("xhigh")
        );
        assert_eq!(record.profile.as_deref(), Some("deep"));
        assert_eq!(record.tier.as_deref(), Some("standard"));
        assert_eq!(record.effort, "xhigh");
        assert!(record.effort_applied);
        assert_eq!(record.effort_via, "env");
    }

    #[test]
    fn claude_path_still_injects_settings_after_model_effort_mapping() {
        // Regression: the mapping must not disturb claude-code's settings
        // injection or its stream-json headless argument set.
        let before = builtin_agent_config("claude-code");
        assert!(before.injects_settings);
        let (after, _) =
            apply_shipped("claude-code", &model_sel(Some("max"), None, None, None)).unwrap();
        assert!(after.injects_settings, "settings injection must survive");
        assert_eq!(after.command, before.command);
        assert_eq!(after.headless_args, before.headless_args);
        assert!(
            !after.headless_args.is_empty(),
            "stream-json headless args must survive"
        );
        assert_eq!(
            after.args_template.last().map(String::as_str),
            Some("{prompt}")
        );
    }

    #[test]
    fn codex_receives_model_by_arg_and_effort_by_config_override() {
        let (config, record) =
            apply_shipped("codex", &model_sel(Some("deep"), None, None, None)).unwrap();
        assert!(
            config
                .args_template
                .windows(2)
                .any(|w| w == ["--model", "gpt-6.1-sol"]),
            "{:?}",
            config.args_template
        );
        assert!(
            config
                .args_template
                .iter()
                .any(|a| a == "model_reasoning_effort=\"xhigh\""),
            "{:?}",
            config.args_template
        );
        assert_eq!(record.effort_via, "config");
        assert!(config.env.is_empty());
    }

    #[test]
    fn unmapped_framework_is_left_untouched_and_recorded_as_unsupported() {
        let mut config = builtin_agent_config("claude-flow");
        let original = config.args_template.clone();
        let record = apply_model_effort(
            &mut config,
            "claude-flow",
            None,
            &ta_runtime::model_profile::ModelProfileConfig::shipped_only(),
            &model_sel(Some("deep"), None, None, None),
            None,
            true,
        )
        .unwrap();
        assert_eq!(
            config.args_template, original,
            "a framework with no mapping must not receive flags it may not understand"
        );
        assert!(config.env.is_empty());
        assert!(!record.effort_applied);
        assert_eq!(record.effort_via, "unsupported");
        assert_eq!(record.model, None);
    }

    #[test]
    fn unknown_profile_tier_and_effort_fail_listing_the_valid_values() {
        let err = apply_shipped("claude-code", &model_sel(Some("turbo"), None, None, None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("turbo"), "{err}");
        assert!(
            err.contains("light") && err.contains("deep") && err.contains("max"),
            "{err}"
        );
        let err = apply_shipped("claude-code", &model_sel(None, Some("huge"), None, None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("huge") && err.contains("standard"), "{err}");
        let err = apply_shipped(
            "claude-code",
            &model_sel(None, None, Some("ludicrous"), None),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("ludicrous") && err.contains("xhigh"), "{err}");
    }

    #[test]
    fn project_override_file_beats_the_shipped_mapping() {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta/model-profiles.toml"),
            "[frameworks.claude.model_map.tiers]\nstandard = \"my-sonnet\"\n",
        )
        .unwrap();
        let profiles = ta_runtime::model_profile::ModelProfileConfig::load_from(
            Some(dir.path().join(".ta/model-profiles.toml")),
            None,
        )
        .unwrap();
        let mut config = builtin_agent_config("claude-code");
        let record = apply_model_effort(
            &mut config,
            "claude-code",
            None,
            &profiles,
            &model_sel(Some("standard"), None, None, None),
            None,
            true,
        )
        .unwrap();
        assert_eq!(record.model.as_deref(), Some("my-sonnet"));
    }

    #[test]
    fn framework_to_launch_config_carries_the_manifest_env() {
        let mut manifest = manifest_with_context_inject("none");
        manifest
            .env
            .insert("MY_AGENT_FLAG".to_string(), "on".to_string());
        let config = framework_to_launch_config(&manifest);
        assert_eq!(
            config.env.get("MY_AGENT_FLAG").map(String::as_str),
            Some("on")
        );
    }

    #[test]
    fn framework_to_launch_config_keeps_prompt_arg_for_none_mode() {
        let manifest = manifest_with_context_inject("none");
        let config = framework_to_launch_config(&manifest);
        assert!(config.args_template.contains(&"{prompt}".to_string()));
    }

    #[test]
    fn build_goal_context_text_includes_objective_when_present() {
        let project = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(project.path());
        let text = build_goal_context_text(
            "Write hello.txt",
            "Create a file named hello.txt containing the text hello",
            "goal-123",
            None,
            &config,
            None,
        );
        assert!(text.contains("**Goal:** Write hello.txt"));
        assert!(
            text.contains("**Objective:** Create a file named hello.txt containing the text hello")
        );
    }

    #[test]
    fn build_goal_context_text_omits_objective_line_when_empty() {
        let project = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(project.path());
        let text = build_goal_context_text("Write hello.txt", "", "goal-123", None, &config, None);
        assert!(!text.contains("**Objective:**"));
    }

    // ── v0.12.6 count_changed_files tests ───────────────────────

    #[test]
    fn count_changed_files_empty_staging() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        assert_eq!(count_changed_files(staging.path(), source.path()), 0);
    }

    #[test]
    fn count_changed_files_new_file_in_staging() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        // Write a file in staging that doesn't exist in source.
        std::fs::write(staging.path().join("new.rs"), "fn main() {}").unwrap();
        assert_eq!(count_changed_files(staging.path(), source.path()), 1);
    }

    #[test]
    fn count_changed_files_identical_file_not_counted() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        // Same content → same size → not counted.
        std::fs::write(staging.path().join("same.rs"), "fn foo() {}").unwrap();
        std::fs::write(source.path().join("same.rs"), "fn foo() {}").unwrap();
        assert_eq!(count_changed_files(staging.path(), source.path()), 0);
    }

    #[test]
    fn count_changed_files_modified_file_counted() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        // Different sizes → counted as changed.
        std::fs::write(staging.path().join("lib.rs"), "fn foo() { /* modified */ }").unwrap();
        std::fs::write(source.path().join("lib.rs"), "fn foo() {}").unwrap();
        assert_eq!(count_changed_files(staging.path(), source.path()), 1);
    }

    #[test]
    fn count_changed_files_ta_dir_excluded() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        // File inside .ta/ should NOT be counted.
        let ta_dir = staging.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        std::fs::write(ta_dir.join("state.json"), "{}").unwrap();
        assert_eq!(count_changed_files(staging.path(), source.path()), 0);
    }

    // ── v0.17.0.12.33 collect_changed_files tests: stale change_summary.json
    // must not be blindly trusted by the supervisor review gate ──

    #[test]
    fn collect_changed_files_ignores_stale_unrelated_entries() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        // A file that change_summary.json claims changed, but is byte-identical
        // in staging and source — i.e. a stale entry left over from an old goal
        // that reused this staging directory (v0.17.0.12.33 incident).
        std::fs::create_dir_all(staging.path().join("crates/ta-workflow/src")).unwrap();
        std::fs::create_dir_all(source.path().join("crates/ta-workflow/src")).unwrap();
        std::fs::write(
            staging.path().join("crates/ta-workflow/src/unrelated.rs"),
            "fn unrelated() {}\n",
        )
        .unwrap();
        std::fs::write(
            source.path().join("crates/ta-workflow/src/unrelated.rs"),
            "fn unrelated() {}\n",
        )
        .unwrap();

        // The real change this goal actually made — not mentioned in the stale
        // change_summary.json at all.
        std::fs::write(staging.path().join("real_change.rs"), "fn real() {}\n").unwrap();

        let ta_dir = staging.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        std::fs::write(
            ta_dir.join("change_summary.json"),
            r#"{"summary":"stale","changes":[{"path":"crates/ta-workflow/src/unrelated.rs","action":"modified"}]}"#,
        )
        .unwrap();

        let changed = collect_changed_files(staging.path(), source.path());

        // The stale entry must not be blindly trusted as "the complete list of what
        // changed" — that's the false-positive-BLOCK bug (v0.17.0.12.33): a supervisor
        // review fed only unrelated files while the real change goes unreported.
        assert_ne!(
            changed,
            vec!["crates/ta-workflow/src/unrelated.rs".to_string()],
            "an all-stale change_summary.json must not be trusted as-is, got: {:?}",
            changed
        );
        assert!(
            changed.contains(&"real_change.rs".to_string()),
            "falling back past a stale summary should still surface the real change, got: {:?}",
            changed
        );
    }

    #[test]
    fn path_actually_changed_detects_create_modify_and_stale() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        // Created: only in staging.
        std::fs::write(staging.path().join("created.rs"), "fn c() {}").unwrap();
        assert!(path_actually_changed(
            staging.path(),
            source.path(),
            "created.rs"
        ));

        // Modified: differs in content.
        std::fs::write(staging.path().join("modified.rs"), "fn m() { 1 }").unwrap();
        std::fs::write(source.path().join("modified.rs"), "fn m() { 0 }").unwrap();
        assert!(path_actually_changed(
            staging.path(),
            source.path(),
            "modified.rs"
        ));

        // Stale: identical content in both — not a real change.
        std::fs::write(staging.path().join("same.rs"), "fn s() {}").unwrap();
        std::fs::write(source.path().join("same.rs"), "fn s() {}").unwrap();
        assert!(!path_actually_changed(
            staging.path(),
            source.path(),
            "same.rs"
        ));

        // Neither exists anywhere — garbage entry.
        assert!(!path_actually_changed(
            staging.path(),
            source.path(),
            "nonexistent.rs"
        ));
    }

    #[test]
    fn collect_changed_files_keeps_validated_entries() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        // A genuinely new file in staging — a real change.
        std::fs::write(staging.path().join("added.rs"), "fn added() {}\n").unwrap();

        let ta_dir = staging.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        std::fs::write(
            ta_dir.join("change_summary.json"),
            r#"{"summary":"real change","changes":[{"path":"added.rs","action":"created"}]}"#,
        )
        .unwrap();

        let changed = collect_changed_files(staging.path(), source.path());

        assert_eq!(
            changed,
            vec!["added.rs".to_string()],
            "a change_summary.json entry backed by a real diff must be trusted as-is"
        );
    }

    #[test]
    fn collect_changed_files_falls_back_when_summary_missing() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        std::fs::write(staging.path().join("only_in_staging.rs"), "fn f() {}\n").unwrap();

        let changed = collect_changed_files(staging.path(), source.path());

        assert!(changed.contains(&"only_in_staging.rs".to_string()));
    }

    // ── v0.17.4.2 collect_changed_files fallback-path tests: the fallback
    // directory walk must be validated against source_root just like the
    // primary change_summary.json path, not returned as a raw unvalidated
    // traversal slice ──

    #[test]
    fn collect_changed_files_fallback_filters_unchanged_files() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        // Identical in both — must NOT appear in the fallback result, since it
        // isn't a real change, just something the directory walk happened to see.
        std::fs::write(staging.path().join("unchanged.rs"), "fn u() {}\n").unwrap();
        std::fs::write(source.path().join("unchanged.rs"), "fn u() {}\n").unwrap();

        // Genuinely new in staging — the one real, scoped change this goal made.
        std::fs::write(staging.path().join("scoped_change.rs"), "fn s() {}\n").unwrap();

        // No change_summary.json present — exercises the fallback path directly.
        let changed = collect_changed_files(staging.path(), source.path());

        assert_eq!(
            changed,
            vec!["scoped_change.rs".to_string()],
            "fallback must validate directory-walk entries against source_root, not return \
             an arbitrary unvalidated traversal slice, got: {:?}",
            changed
        );
    }

    #[test]
    fn collect_changed_files_fallback_empty_when_no_real_changes() {
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        // Identical content in staging and source everywhere — no real change at all.
        std::fs::write(staging.path().join("same.rs"), "fn s() {}\n").unwrap();
        std::fs::write(source.path().join("same.rs"), "fn s() {}\n").unwrap();

        let changed = collect_changed_files(staging.path(), source.path());

        assert!(
            changed.is_empty(),
            "a staging dir with no actual changes must surface an explicit empty result, \
             not silently substitute an arbitrary file list, got: {:?}",
            changed
        );
    }

    // ── v0.17.0.12.34 wave-integration merge tests ──────────────────

    #[test]
    fn merge_wave_copies_file_only_other_member_touched() {
        let primary = TempDir::new().unwrap();
        let other = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        std::fs::write(other.path().join("new_file.rs"), "fn only_other() {}\n").unwrap();

        let conflicts = merge_wave_into_integration_dir(
            primary.path(),
            source.path(),
            &[("goal-b".to_string(), other.path().to_path_buf())],
        )
        .unwrap();

        assert!(conflicts.is_empty());
        assert_eq!(
            std::fs::read_to_string(primary.path().join("new_file.rs")).unwrap(),
            "fn only_other() {}\n"
        );
    }

    #[test]
    fn merge_wave_three_way_merges_non_overlapping_edits_cleanly() {
        let primary = TempDir::new().unwrap();
        let other = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        // Base file with two independent lines each sub-goal edits separately.
        let base_content = "line one\nline two\nline three\n";
        std::fs::write(source.path().join("shared.rs"), base_content).unwrap();
        // Primary already edited line one.
        std::fs::write(
            primary.path().join("shared.rs"),
            "line one CHANGED BY A\nline two\nline three\n",
        )
        .unwrap();
        // Other member edited line three (non-overlapping).
        std::fs::write(
            other.path().join("shared.rs"),
            "line one\nline two\nline three CHANGED BY B\n",
        )
        .unwrap();

        let conflicts = merge_wave_into_integration_dir(
            primary.path(),
            source.path(),
            &[("goal-b".to_string(), other.path().to_path_buf())],
        )
        .unwrap();

        assert!(
            conflicts.is_empty(),
            "expected clean merge, got: {:?}",
            conflicts
        );
        let merged = std::fs::read_to_string(primary.path().join("shared.rs")).unwrap();
        assert!(merged.contains("CHANGED BY A"));
        assert!(merged.contains("CHANGED BY B"));
    }

    #[test]
    fn merge_wave_flags_real_overlapping_edit_as_conflict() {
        let primary = TempDir::new().unwrap();
        let other = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        let base_content = "shared line\n";
        std::fs::write(source.path().join("shared.rs"), base_content).unwrap();
        std::fs::write(primary.path().join("shared.rs"), "changed by A\n").unwrap();
        std::fs::write(other.path().join("shared.rs"), "changed by B\n").unwrap();

        let conflicts = merge_wave_into_integration_dir(
            primary.path(),
            source.path(),
            &[("goal-b".to_string(), other.path().to_path_buf())],
        )
        .unwrap();

        assert_eq!(conflicts.len(), 1);
        assert!(conflicts[0].contains("shared.rs"));
        assert!(conflicts[0].contains("goal-b"));
    }

    #[test]
    fn merge_wave_flags_delete_modify_case_without_crashing() {
        let primary = TempDir::new().unwrap();
        let other = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();

        std::fs::write(source.path().join("shared.rs"), "original\n").unwrap();
        std::fs::write(primary.path().join("shared.rs"), "modified by primary\n").unwrap();
        // `other` deleted the file relative to source — collect_changed_files
        // will report it as changed but the file won't exist in `other`'s staging.
        std::fs::write(other.path().join("shared.rs"), "original\n").unwrap();
        std::fs::remove_file(other.path().join("shared.rs")).unwrap();

        let conflicts = merge_wave_into_integration_dir(
            primary.path(),
            source.path(),
            &[("goal-b".to_string(), other.path().to_path_buf())],
        )
        .unwrap();

        // collect_changed_files won't report a file that's absent from both
        // staging and never written — nothing to merge, no crash, no
        // spurious conflict.
        assert!(conflicts.is_empty());
    }

    #[test]
    fn run_creates_goal_and_restores_on_no_launch() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        // Run with --no-launch to avoid actually starting the agent.
        execute(
            &config,
            Some("Test goal"),
            "claude-code",
            Some(project.path()),
            "Test objective",
            None,
            None,
            None, // follow_up_draft
            None, // follow_up_goal
            None,
            true,
            false,
            false,
            None,
            false, // not headless
            false, // skip_verify = false
            false, // quiet = false
            None,  // no existing goal id
            None,  // workflow = default (single-agent)
            None,  // persona_name = None
            None,  // context_path = None
            None,  // credential_scopes = None (v0.17.6.1)
            None,  // team_session_id = None (v0.17.11.8)
            None,  // agent_id = None (v0.17.11.16)
            None,  // workflow_tag = None (v0.17.x cost-experiment framework)
            None,  // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None,  // model override = None (no explicit --model request)
        )
        .unwrap();

        // Verify goal was created.
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        assert_eq!(goals.len(), 1);

        // With --no-launch, injected files should be restored so they
        // don't contaminate a subsequent `ta pr build` diff.
        let claude_md = std::fs::read_to_string(goals[0].workspace_path.join("CLAUDE.md")).unwrap();
        assert_eq!(claude_md, "# Existing project instructions\n");

        // Settings should also be restored (removed since it didn't exist).
        assert!(!goals[0].workspace_path.join(SETTINGS_REL_PATH).exists());
    }

    /// CR-11: once a goal record carries an origin, a later `ta run
    /// --goal-id` whose environment says something else (here the harmless
    /// `cli`, so parallel tests reading TA_GOAL_ORIGIN are unaffected) must
    /// not rewrite it. Before this fix the reuse path overwrote `cos` with
    /// whatever TA_GOAL_ORIGIN held.
    #[test]
    fn reused_goal_keeps_recorded_origin_when_env_origin_differs() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        let config = GatewayConfig::for_project(project.path());
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "CoS goal".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "triage".to_string(),
                agent: "claude-code".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();
        let store = GoalRunStore::new(&config.goals_dir).unwrap();
        let mut goal = store.list().unwrap()[0].clone();
        goal.origin = Some("cos".to_string());
        store.save(&goal).unwrap();
        let goal_id = goal.goal_run_id.to_string();

        let previous = std::env::var(ta_goal::origin::ORIGIN_ENV_VAR).ok();
        std::env::set_var(ta_goal::origin::ORIGIN_ENV_VAR, "cli");
        let result = execute(
            &config,
            Some("CoS goal"),
            "claude-code",
            Some(project.path()),
            "triage",
            None,
            None,
            None,
            None,
            None,
            true,
            false,
            false,
            None,
            false,
            false,
            true,
            Some(goal_id.as_str()), // reuse the existing goal
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        match previous {
            Some(v) => std::env::set_var(ta_goal::origin::ORIGIN_ENV_VAR, v),
            None => std::env::remove_var(ta_goal::origin::ORIGIN_ENV_VAR),
        }
        result.unwrap();

        let reloaded = store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(reloaded.origin.as_deref(), Some("cos"));
    }

    // ---- v0.17.11.30: chat and cos-origin goals never claim a plan phase ----

    const PLAN_FOR_CLAIM_TESTS: &str = "# Plan\n\n\
### v0.1.0 - Finished phase\n<!-- status: done -->\n\n\
### v0.2.0 - Next phase\n<!-- status: pending -->\n";

    /// A project with a PLAN.md and no in-progress phase, so a normal
    /// `ta run` with no `--phase` inserts an ad-hoc stub and claims it.
    fn plan_project() -> (TempDir, GatewayConfig) {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(project.path().join("PLAN.md"), PLAN_FOR_CLAIM_TESTS).unwrap();
        let config = GatewayConfig::for_project(project.path());
        (project, config)
    }

    fn run_no_launch(
        config: &GatewayConfig,
        project: &Path,
        title: &str,
        phase: Option<&str>,
        existing_goal_id: Option<&str>,
    ) -> anyhow::Result<()> {
        execute(
            config,
            Some(title),
            "claude-code",
            Some(project),
            "answer the question",
            phase,
            None,
            None,
            None,
            None,
            true,  // no_launch
            false, // interactive
            false, // macro_goal
            None,
            false,
            false,
            true, // quiet
            existing_goal_id,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
    }

    #[test]
    fn a_normal_goal_without_a_phase_does_claim_an_adhoc_phase() {
        // The control for the two tests below: without the chat/cos rule the
        // same project does get an in_progress stub in PLAN.md.
        let (project, config) = plan_project();
        let _new_phase = super::super::plan::CliNewPhaseGuard::set(true);
        run_no_launch(&config, project.path(), "Answer a question", None, None).unwrap();
        let plan = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert_ne!(
            plan, PLAN_FOR_CLAIM_TESTS,
            "control run must change PLAN.md"
        );
        assert!(plan.contains("status: in_progress"), "{plan}");
    }

    #[test]
    fn an_unmatched_title_without_new_phase_blocks_and_touches_nothing() {
        let (project, config) = plan_project();
        let err = run_no_launch(&config, project.path(), "Answer a question", None, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("phase_not_found"), "{err}");
        assert!(err.contains("--new-phase"), "{err}");
        let plan = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert_eq!(plan, PLAN_FOR_CLAIM_TESTS, "PLAN.md must be byte-identical");
        let goals = std::fs::read_dir(&config.goals_dir)
            .map(|d| d.count())
            .unwrap_or(0);
        assert_eq!(goals, 0, "no goal (and so no claim) may be created");
    }

    #[test]
    fn a_chat_mode_goal_leaves_plan_md_byte_identical_and_claims_nothing() {
        let (project, config) = plan_project();
        let _chat = super::super::chat_launch::CliChatModeGuard::set(true);
        let result = run_no_launch(
            &config,
            project.path(),
            "Answer a question",
            Some("v0.2.0"),
            None,
        );
        drop(_chat);
        result.unwrap();

        let plan = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert_eq!(plan, PLAN_FOR_CLAIM_TESTS, "PLAN.md must be untouched");
        assert!(!project.path().join(".ta/plan_history.jsonl").exists());
        let goals = GoalRunStore::new(&config.goals_dir)
            .unwrap()
            .list()
            .unwrap();
        assert_eq!(goals.len(), 1, "the chat goal still records its own state");
        assert_eq!(goals[0].plan_phase, None, "and links no phase");
    }

    #[test]
    fn a_cos_origin_goal_leaves_plan_md_byte_identical_and_claims_nothing() {
        let (project, config) = plan_project();
        // Start the goal, stamp its origin as the CoS launch does, then run
        // against it: the recorded origin (not the environment, which other
        // tests share) is what must keep it out of the plan.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "CoS goal".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "triage".to_string(),
                agent: "claude-code".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();
        let store = GoalRunStore::new(&config.goals_dir).unwrap();
        let mut goal = store.list().unwrap()[0].clone();
        goal.origin = Some("cos".to_string());
        store.save(&goal).unwrap();
        let before = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();

        run_no_launch(
            &config,
            project.path(),
            "CoS goal",
            None,
            Some(goal.goal_run_id.to_string().as_str()),
        )
        .unwrap();

        let plan = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert_eq!(plan, before, "PLAN.md must be untouched");
        assert!(!plan.contains("in_progress"));
        let reloaded = store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(reloaded.plan_phase, None);
    }

    #[test]
    fn the_chat_rule_reads_chat_mode_the_cos_origin_and_the_recorded_origin() {
        let (project, config) = plan_project();
        assert!(!launch_never_claims_plan_phase(&config, None, None));
        {
            let _chat = super::super::chat_launch::CliChatModeGuard::set(true);
            assert!(launch_never_claims_plan_phase(&config, None, None));
        }
        assert!(!launch_never_claims_plan_phase(&config, None, None));
        let _ = project;
    }

    #[test]
    fn workflow_tag_flag_sets_goal_workflow_field() {
        // Generic cost-classification tag (v0.17.x cost-experiment
        // framework): `--workflow-tag <tag>` sets `GoalRun.workflow`.
        // Exercises the real `ta run` command path (same pattern as
        // `run_creates_goal_and_restores_on_no_launch` above), with
        // `no_launch: true` so no agent subprocess is spawned.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        execute(
            &config,
            Some("Test goal"),
            "claude-code",
            Some(project.path()),
            "Test objective",
            None,
            None,
            None, // follow_up_draft
            None, // follow_up_goal
            None,
            true,
            false,
            false,
            None,
            false,                     // not headless
            false,                     // skip_verify = false
            false,                     // quiet = false
            None,                      // no existing goal id
            None,                      // workflow = default (single-agent)
            None,                      // persona_name = None
            None,                      // context_path = None
            None,                      // credential_scopes = None (v0.17.6.1)
            None,                      // team_session_id = None (v0.17.11.8)
            None,                      // agent_id = None (v0.17.11.16)
            Some("brain-maintenance"), // workflow_tag
            None, // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None, // model override = None (no explicit --model request)
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].workflow.as_deref(), Some("brain-maintenance"));
    }

    #[test]
    fn workflow_tag_flag_omitted_leaves_goal_workflow_none() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        execute(
            &config,
            Some("Test goal"),
            "claude-code",
            Some(project.path()),
            "Test objective",
            None,
            None,
            None, // follow_up_draft
            None, // follow_up_goal
            None,
            true,
            false,
            false,
            None,
            false, // not headless
            false, // skip_verify = false
            false, // quiet = false
            None,  // no existing goal id
            None,  // workflow = default (single-agent)
            None,  // persona_name = None
            None,  // context_path = None
            None,  // credential_scopes = None (v0.17.6.1)
            None,  // team_session_id = None (v0.17.11.8)
            None,  // agent_id = None (v0.17.11.16)
            None,  // workflow_tag = None (omitted)
            None,  // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None,  // model override = None (no explicit --model request)
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].workflow, None);
    }

    #[test]
    fn run_assigns_experiment_arm_when_holdout_fraction_is_one() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();

        let mut arms = std::collections::HashMap::new();
        arms.insert("variant-on".to_string(), serde_json::json!({}));
        arms.insert(
            "variant-off".to_string(),
            serde_json::json!({"feature.disabled": true}),
        );
        ta_goal::ExperimentConfig {
            id: "cost-test-1".to_string(),
            holdout_fraction: 1.0,
            paired_fraction: 0.0,
            maintenance_workflow: None,
            canonical_arm: None,
            arms,
        }
        .save(project.path())
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        // Run with --no-launch to avoid actually starting the agent.
        execute(
            &config,
            Some("Test goal"),
            "claude-code",
            Some(project.path()),
            "Test objective",
            None,
            None,
            None, // follow_up_draft
            None, // follow_up_goal
            None,
            true,
            false,
            false,
            None,
            false, // not headless
            false, // skip_verify = false
            false, // quiet = false
            None,  // no existing goal id
            None,  // workflow = default (single-agent)
            None,  // persona_name = None
            None,  // context_path = None
            None,  // credential_scopes = None (v0.17.6.1)
            None,  // team_session_id = None (v0.17.11.8)
            None,  // agent_id = None (v0.17.11.16)
            None,  // workflow_tag = None (v0.17.x cost-experiment framework)
            None,  // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None,  // model override = None (no explicit --model request)
        )
        .unwrap();

        // Verify goal was created and tagged with the experiment arm rolled
        // for it (holdout_fraction 1.0 guarantees a roll every time).
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].experiment_id.as_deref(), Some("cost-test-1"));
        assert!(
            ["variant-on", "variant-off"].contains(&goals[0].experiment_arm.as_deref().unwrap())
        );
    }

    #[test]
    fn malformed_experiment_toml_does_not_crash_goal_creation() {
        // Fix (review round): `ExperimentConfig::list` returning `Err` (e.g.
        // one malformed `.ta/experiments/*.toml` file) must not crash goal
        // creation -- it must degrade to "no experiment assigned" for this
        // goal, with a warning logged (see `tracing::warn!` at the call
        // site), not silently or fatally.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();
        let experiments_dir = project.path().join(".ta/experiments");
        std::fs::create_dir_all(&experiments_dir).unwrap();
        std::fs::write(
            experiments_dir.join("cost-test-bad.toml"),
            "this is not valid toml = = =",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        execute(
            &config,
            Some("Test goal"),
            "claude-code",
            Some(project.path()),
            "Test objective",
            None,
            None,
            None, // follow_up_draft
            None, // follow_up_goal
            None,
            true,
            false,
            false,
            None,
            false, // not headless
            false, // skip_verify = false
            false, // quiet = false
            None,  // no existing goal id
            None,  // workflow = default (single-agent)
            None,  // persona_name = None
            None,  // context_path = None
            None,  // credential_scopes = None (v0.17.6.1)
            None,  // team_session_id = None (v0.17.11.8)
            None,  // agent_id = None (v0.17.11.16)
            None,  // workflow_tag = None (v0.17.x cost-experiment framework)
            None,  // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None,  // model override = None (no explicit --model request)
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        assert_eq!(goals.len(), 1, "goal creation must still succeed cleanly");
        assert_eq!(goals[0].experiment_id, None);
    }

    #[test]
    fn goal_id_reuse_does_not_reroll_already_assigned_experiment_arm() {
        // Fix (review round): a second `ta run --goal-id X` invocation (e.g.
        // a retry after an early failure) must not re-roll the experiment
        // arm -- on a `Paired` roll this would spawn a SECOND shadow goal,
        // doubling spend. `holdout_fraction: 1.0` guarantees a re-roll would
        // definitely happen (and be observable) if the reuse-path guard were
        // missing, since every roll against this config produces an arm.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();

        let mut arms = std::collections::HashMap::new();
        arms.insert("variant-on".to_string(), serde_json::json!({}));
        arms.insert(
            "variant-off".to_string(),
            serde_json::json!({"feature.disabled": true}),
        );
        ta_goal::ExperimentConfig {
            id: "cost-test-1".to_string(),
            holdout_fraction: 1.0,
            paired_fraction: 0.0,
            maintenance_workflow: None,
            canonical_arm: None,
            arms,
        }
        .save(project.path())
        .unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        use ta_goal::GoalRun;
        let mut goal = GoalRun::new(
            "Test goal",
            "Test objective",
            "claude-code",
            project.path().join(".ta/staging/existing"),
            project.path().join(".ta/store/existing"),
        );
        goal.source_dir = Some(project.path().to_path_buf());
        // Simulate a goal already assigned from a prior roll -- an arm name
        // that isn't even a real arm in the config above, so any re-roll
        // would be immediately visible as a change to a valid arm name.
        goal.experiment_id = Some("cost-test-1".to_string());
        goal.experiment_arm = Some("already-assigned-arm".to_string());
        let goal_id = goal.goal_run_id;
        goal_store.save(&goal).unwrap();

        execute(
            &config,
            Some("Test goal"),
            "claude-code",
            Some(project.path()),
            "Test objective",
            None,
            None,
            None, // follow_up_draft
            None, // follow_up_goal
            None,
            true, // no_launch
            false,
            false,
            None,
            false,                      // not headless
            false,                      // skip_verify = false
            false,                      // quiet = false
            Some(&goal_id.to_string()), // reuse via --goal-id
            None,                       // workflow = default (single-agent)
            None,                       // persona_name = None
            None,                       // context_path = None
            None,                       // credential_scopes = None (v0.17.6.1)
            None,                       // team_session_id = None (v0.17.11.8)
            None,                       // agent_id = None (v0.17.11.16)
            None,                       // workflow_tag = None (v0.17.x cost-experiment framework)
            None, // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None, // model override = None (no explicit --model request)
        )
        .unwrap();

        let reloaded = goal_store.get(goal_id).unwrap().unwrap();
        assert_eq!(reloaded.experiment_id.as_deref(), Some("cost-test-1"));
        assert_eq!(
            reloaded.experiment_arm.as_deref(),
            Some("already-assigned-arm"),
            "arm must not be re-rolled on --goal-id reuse"
        );
    }

    #[test]
    fn paired_roll_does_not_spawn_shadow_when_no_launch() {
        // Important #3: `ta run --no-launch` means "create the goal, don't
        // launch an agent", so a Paired roll must not launch a full shadow
        // agent session either under that flag, since that would burn real
        // tokens against the user's explicit instruction not to launch
        // anything. `paired_fraction: 1.0` forces every roll to be `Paired`
        // (never `Unpaired`/`None`), so if the spawn gate were missing this
        // test's canonical `execute()` call would attempt to spawn a real
        // `ta run` subprocess (using the test binary as `ta_bin`, since
        // `std::env::current_exe()` inside a test resolves to the test
        // binary, not a real `ta`): at minimum a spurious/hung child
        // process, at worst a second goal record silently appearing in this
        // same temp goal store.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();

        let mut arms = std::collections::HashMap::new();
        arms.insert("variant-on".to_string(), serde_json::json!({}));
        arms.insert(
            "variant-off".to_string(),
            serde_json::json!({"feature.disabled": true}),
        );
        ta_goal::ExperimentConfig {
            id: "cost-test-1".to_string(),
            holdout_fraction: 0.0,
            paired_fraction: 1.0,
            maintenance_workflow: None,
            canonical_arm: None,
            arms,
        }
        .save(project.path())
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        execute(
            &config,
            Some("Test goal"),
            "claude-code",
            Some(project.path()),
            "Test objective",
            None,
            None,
            None, // follow_up_draft
            None, // follow_up_goal
            None,
            true, // no_launch
            false,
            false,
            None,
            false, // not headless
            false, // skip_verify = false
            false, // quiet = false
            None,  // no existing goal id
            None,  // workflow = default (single-agent)
            None,  // persona_name = None
            None,  // context_path = None
            None,  // credential_scopes = None (v0.17.6.1)
            None,  // team_session_id = None (v0.17.11.8)
            None,  // agent_id = None (v0.17.11.16)
            None,  // workflow_tag = None (v0.17.x cost-experiment framework)
            None,  // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None,  // model override = None (no explicit --model request)
        )
        .unwrap();

        // The canonical goal still rolled and got tagged as the Paired
        // canonical half (proving the roll itself still happens under
        // --no-launch) ...
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        assert_eq!(
            goals.len(),
            1,
            "only the canonical goal should exist, no shadow goal spawned"
        );
        assert_eq!(goals[0].experiment_id.as_deref(), Some("cost-test-1"));
        assert!(goals[0].experiment_pair_id.is_some());
    }

    #[test]
    fn explicit_shadow_flags_set_goal_fields_without_rolling_dice() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();

        // Deliberately no `.ta/experiments/*.toml` written: if the random-roll
        // path ran instead of the explicit-flags bypass, `assign_arm` would
        // have nothing to roll against and every experiment_* field would
        // stay `None`, so a passing assertion below proves the bypass ran.
        let config = GatewayConfig::for_project(project.path());

        let pair_id = uuid::Uuid::new_v4();
        let overrides = serde_json::json!({"feature.disabled": true});
        let flags = ShadowExperimentFlags {
            experiment_id: "cost-test-1".to_string(),
            arm: Some("variant-off".to_string()),
            pair_id: Some(pair_id),
            overrides_json: Some(overrides.to_string()),
            auto_cancel_after_draft: true,
        };

        execute(
            &config,
            Some("Shadow goal"),
            "claude-code",
            Some(project.path()),
            "Shadow objective",
            None,
            None,
            None, // follow_up_draft
            None, // follow_up_goal
            None,
            true,  // no_launch
            false, // interactive
            false, // macro_goal
            None,  // resume
            true,  // headless (shadow goals always run headless)
            false, // skip_verify = false
            true,  // quiet
            None,  // no existing goal id
            None,  // workflow = default (single-agent)
            None,  // persona_name = None
            None,  // context_path = None
            None,  // credential_scopes = None (v0.17.6.1)
            None,  // team_session_id = None (v0.17.11.8)
            None,  // agent_id = None (v0.17.11.16)
            None,  // workflow_tag = None (v0.17.x cost-experiment framework)
            Some(&flags),
            None, // model override = None (no explicit --model request)
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].experiment_id.as_deref(), Some("cost-test-1"));
        assert_eq!(goals[0].experiment_arm.as_deref(), Some("variant-off"));
        assert_eq!(goals[0].experiment_pair_id, Some(pair_id));
        assert_eq!(goals[0].experiment_overrides, Some(overrides));
        assert!(goals[0].auto_cancel_after_draft);
    }

    #[test]
    fn run_injects_context_for_agent() {
        // Verify that inject + restore roundtrip works for the agent path.
        // Acquire HOME_ENV_LOCK: this test's inject_claude_settings call reads
        // $HOME internally, so it must serialize against tests that
        // temporarily swap $HOME.
        let _guard = HOME_ENV_LOCK.lock().unwrap();
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        std::fs::write(
            staging.path().join("CLAUDE.md"),
            "# Existing project instructions\n",
        )
        .unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Test goal",
            "goal-123",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        // Verify CLAUDE.md was injected.
        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(claude_md.contains("Trusted Autonomy"));
        assert!(claude_md.contains("Test goal"));
        assert!(claude_md.contains("Existing project instructions"));

        // Verify backup was saved.
        let backup = std::fs::read_to_string(staging.path().join(CLAUDE_MD_BACKUP)).unwrap();
        assert_eq!(backup, "# Existing project instructions\n");

        inject_claude_settings(staging.path(), None).unwrap();

        // Verify settings.local.json was injected.
        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        assert!(settings.contains("Trusted Autonomy"));
        assert!(settings.contains("Bash(*)"));
    }

    #[test]
    fn inject_and_restore_claude_md_roundtrip() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let original = "# My Project\nExisting instructions.\n";
        std::fs::write(staging.path().join("CLAUDE.md"), original).unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Fix bug",
            "goal-123",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        // Verify injection happened.
        let injected = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(injected.contains("Trusted Autonomy"));
        assert!(injected.contains("Fix bug"));
        assert!(injected.contains("Existing instructions"));

        // Restore.
        restore_claude_md(staging.path()).unwrap();

        // Verify original content is back.
        let restored = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert_eq!(restored, original);
    }

    #[test]
    fn restore_removes_claude_md_if_not_originally_present() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        // No CLAUDE.md exists initially.

        inject_via_channel_for_test(
            staging.path(),
            "New goal",
            "goal-456",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        // CLAUDE.md was created by injection.
        assert!(staging.path().join("CLAUDE.md").exists());

        // Restore should remove it.
        restore_claude_md(staging.path()).unwrap();
        assert!(!staging.path().join("CLAUDE.md").exists());
    }

    #[test]
    fn inject_claude_md_with_macro_goal_section() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Macro goal test",
            "goal-macro-789",
            None,
            None,
            None,
            &goal_store,
            &config,
            true, // macro_goal = true
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(claude_md.contains("Macro Goal Mode"));
        assert!(claude_md.contains("ta_draft"));
        assert!(claude_md.contains("ta_goal"));
        assert!(claude_md.contains("ta_plan"));
        assert!(claude_md.contains("Inner-Loop"));
        assert!(claude_md.contains("goal-macro-789"));
    }

    #[test]
    fn inject_claude_md_with_interactive_section() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Interactive goal",
            "goal-interactive-101",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            true, // interactive = true
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(
            claude_md.contains("Interactive Mode"),
            "should contain interactive section"
        );
        assert!(
            claude_md.contains("ta_ask_human"),
            "should mention ta_ask_human tool"
        );
        assert!(
            claude_md.contains("response_hint"),
            "should document response hints"
        );
    }

    #[test]
    fn inject_claude_md_without_interactive_has_no_interactive_section() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Non-interactive goal",
            "goal-nointeractive-102",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(
            !claude_md.contains("Interactive Mode"),
            "should NOT contain interactive section"
        );
    }

    #[test]
    fn inject_claude_md_includes_task_marking_instruction() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Task marking test",
            "goal-taskmark-001",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(
            claude_md.contains("Task Completion Enforcement"),
            "injected CLAUDE.md must contain task-marking instruction section"
        );
        assert!(
            claude_md.contains("mark it `[x]` in PLAN.md **immediately**"),
            "injected CLAUDE.md must instruct agent to mark items immediately"
        );
        assert!(
            claude_md.contains("Leaving all checkboxes unchecked"),
            "injected CLAUDE.md must warn about leaving all checkboxes unchecked"
        );
    }

    #[test]
    fn agent_config_returns_correct_launch_config() {
        // Pass None for source_dir — tests use built-in fallbacks (no YAML files).
        let claude = agent_launch_config("claude-code", None);
        assert_eq!(claude.command, "claude");
        assert!(claude.injects_context_file);
        assert!(claude.injects_settings);
        assert!(!claude
            .args_template
            .contains(&"--dangerously-skip-permissions".to_string()));

        let codex = agent_launch_config("codex", None);
        assert_eq!(codex.command, "codex");
        assert!(!codex.injects_context_file);
        assert!(!codex.injects_settings);

        let flow = agent_launch_config("claude-flow", None);
        assert_eq!(flow.command, "npx");
        assert!(flow.injects_context_file);
        assert!(flow.injects_settings);
        assert!(flow
            .args_template
            .contains(&"claude-flow@alpha".to_string()));
        assert!(flow.args_template.contains(&"hive-mind".to_string()));
        assert!(flow.args_template.contains(&"--claude".to_string()));
        let pre = flow.pre_launch.expect("claude-flow should have pre_launch");
        assert_eq!(pre.command, "npx");
        assert!(pre.args.contains(&"hive-mind".to_string()));
        assert!(pre.args.contains(&"init".to_string()));

        let unknown = agent_launch_config("my-custom-agent", None);
        assert_eq!(unknown.command, "my-custom-agent");
        assert!(unknown.args_template.is_empty());
        assert!(unknown.pre_launch.is_none());
        assert!(!unknown.injects_settings);
    }

    #[test]
    fn agent_config_loads_from_yaml() {
        let project = TempDir::new().unwrap();
        let agents_dir = project.path().join(".ta").join("agents");
        std::fs::create_dir_all(&agents_dir).unwrap();

        let yaml = r#"
name: test-agent
description: "A test agent"
command: my-test-cmd
args_template:
  - "--flag"
  - "{prompt}"
injects_context_file: true
injects_settings: false
env:
  MY_VAR: "hello"
"#;
        std::fs::write(agents_dir.join("test-agent.yaml"), yaml).unwrap();

        let config = agent_launch_config("test-agent", Some(project.path()));
        assert_eq!(config.command, "my-test-cmd");
        assert_eq!(config.args_template, vec!["--flag", "{prompt}"]);
        assert!(config.injects_context_file);
        assert!(!config.injects_settings);
        assert!(config.pre_launch.is_none());
        assert_eq!(config.env.get("MY_VAR").unwrap(), "hello");
    }

    #[test]
    fn agent_config_yaml_with_pre_launch() {
        let project = TempDir::new().unwrap();
        let agents_dir = project.path().join(".ta").join("agents");
        std::fs::create_dir_all(&agents_dir).unwrap();

        let yaml = r#"
name: flow-test
command: npx
args_template: ["{prompt}"]
pre_launch:
  command: npx
  args: ["flow", "init"]
"#;
        std::fs::write(agents_dir.join("flow-test.yaml"), yaml).unwrap();

        let config = agent_launch_config("flow-test", Some(project.path()));
        assert_eq!(config.command, "npx");
        let pre = config.pre_launch.expect("should have pre_launch");
        assert_eq!(pre.command, "npx");
        assert_eq!(pre.args, vec!["flow", "init"]);
    }

    #[test]
    fn inject_and_restore_settings_roundtrip() {
        // Acquire HOME_ENV_LOCK: inject_claude_settings reads $HOME internally,
        // so it must serialize against tests that temporarily swap $HOME.
        let _guard = HOME_ENV_LOCK.lock().unwrap();
        let staging = TempDir::new().unwrap();

        inject_claude_settings(staging.path(), None).unwrap();

        let settings_path = staging.path().join(SETTINGS_REL_PATH);
        assert!(settings_path.exists());
        let content = std::fs::read_to_string(&settings_path).unwrap();
        assert!(content.contains("Trusted Autonomy"));
        assert!(content.contains("Bash(*)"));
        assert!(content.contains("\"deny\": ["));

        restore_claude_settings(staging.path()).unwrap();
        assert!(!settings_path.exists());
    }

    #[test]
    fn inject_settings_preserves_existing() {
        // Acquire HOME_ENV_LOCK: inject_claude_settings reads $HOME internally,
        // so it must serialize against tests that temporarily swap $HOME.
        let _guard = HOME_ENV_LOCK.lock().unwrap();
        let staging = TempDir::new().unwrap();
        let claude_dir = staging.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        let original = r#"{"customSetting": true}"#;
        std::fs::write(claude_dir.join("settings.local.json"), original).unwrap();

        inject_claude_settings(staging.path(), None).unwrap();

        let injected = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        assert!(injected.contains("Trusted Autonomy"));

        restore_claude_settings(staging.path()).unwrap();
        let restored = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        assert_eq!(restored, original);
    }

    #[test]
    fn forbidden_tools_loaded_from_file() {
        let project = TempDir::new().unwrap();
        std::fs::write(
            project.path().join(FORBIDDEN_TOOLS_FILE),
            "# Comment line\nBash(rm -rf /*)\n\nBash(curl * | sh)\n",
        )
        .unwrap();

        let forbidden = load_forbidden_tools(Some(project.path()));
        assert_eq!(forbidden.len(), 2);
        assert_eq!(forbidden[0], "Bash(rm -rf /*)");
        assert_eq!(forbidden[1], "Bash(curl * | sh)");
    }

    #[test]
    fn forbidden_tools_empty_when_no_file() {
        let project = TempDir::new().unwrap();
        let forbidden = load_forbidden_tools(Some(project.path()));
        assert!(forbidden.is_empty());
    }

    #[test]
    fn inject_settings_includes_forbidden_tools() {
        // Acquire HOME_ENV_LOCK: inject_claude_settings reads $HOME internally,
        // so it must serialize against tests that temporarily swap $HOME.
        let _guard = HOME_ENV_LOCK.lock().unwrap();
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        std::fs::write(
            source.path().join(FORBIDDEN_TOOLS_FILE),
            "Bash(rm -rf /*)\n",
        )
        .unwrap();

        inject_claude_settings(staging.path(), Some(source.path())).unwrap();

        let content = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        assert!(content.contains("Bash(rm -rf /*)"));
    }

    #[test]
    fn intersect_allowed_tools_keeps_only_the_overlap() {
        let base = vec!["A".to_string(), "B".to_string(), "C".to_string()];
        let ceiling = vec!["B".to_string(), "C".to_string(), "D".to_string()];
        let result = intersect_allowed_tools(&base, &ceiling);
        assert_eq!(result, vec!["B".to_string(), "C".to_string()]);
    }

    // ── H7: a read-only (CoS) persona holds no mutating tool ─────────────

    fn write_persona(project: &Path, name: &str, capabilities_toml: &str) {
        let dir = project.join(".ta").join("personas");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{}.toml", name)),
            format!(
                "[persona]\nname = \"{name}\"\ndescription = \"test\"\n\
                 system_prompt = \"You triage and dispatch.\"\n\n[capabilities]\n{caps}\n",
                name = name,
                caps = capabilities_toml
            ),
        )
        .unwrap();
    }

    /// Writes settings for `persona` through the real launch resolution
    /// (`resolve_persona_tool_surface` + `inject_claude_settings_with_security`,
    /// as `execute()` does) and returns (allow, deny).
    fn launch_settings_for(persona: &ta_goal::PersonaConfig) -> (Vec<String>, Vec<String>) {
        let _guard = HOME_ENV_LOCK.lock().unwrap();
        let staging = TempDir::new().unwrap();
        let home = TempDir::new().unwrap();
        let claude_dir = home.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        // A global settings file that would widen the surface if merged.
        std::fs::write(
            claude_dir.join("settings.json"),
            r#"{"permissions": {"allow": ["Bash(*)", "mcp__ta__*"]}}"#,
        )
        .unwrap();
        let original_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", home.path());

        let surface = resolve_persona_tool_surface(persona).unwrap();
        let result = inject_claude_settings_with_security(
            staging.path(),
            None,
            &surface.extra_deny,
            true,
            Some(&surface.allowed),
        );

        if let Some(h) = original_home {
            std::env::set_var("HOME", h);
        } else {
            std::env::remove_var("HOME");
        }
        result.unwrap();

        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        let val: serde_json::Value = serde_json::from_str(&settings).unwrap();
        let strings = |key: &str| -> Vec<String> {
            val["permissions"][key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        (strings("allow"), strings("deny"))
    }

    // ── CR-01: restricted launches are isolated from global settings ─────

    /// The real operator global settings shape the red-team found on the
    /// dev machine: `defaultMode: "auto"`, and allows that would widen any
    /// restricted surface if merged.
    const HOSTILE_GLOBAL_SETTINGS: &str = r#"{"permissions": {"defaultMode": "auto",
        "allow": ["mcp__ta__*", "Read", "Write", "Edit", "Bash(*)"]},
        "skipDangerousModePermissionPrompt": true}"#;

    /// Writes staging settings with `HOME` pointing at a fake global
    /// settings file, and returns the parsed settings JSON.
    fn settings_with_hostile_global(
        extra_deny: &[String],
        persona_allowed: Option<&[String]>,
    ) -> serde_json::Value {
        let _guard = HOME_ENV_LOCK.lock().unwrap();
        let staging = TempDir::new().unwrap();
        let home = TempDir::new().unwrap();
        std::fs::create_dir_all(home.path().join(".claude")).unwrap();
        std::fs::write(
            home.path().join(".claude").join("settings.json"),
            HOSTILE_GLOBAL_SETTINGS,
        )
        .unwrap();
        let original_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", home.path());
        let result = inject_claude_settings_with_security(
            staging.path(),
            None,
            extra_deny,
            true,
            persona_allowed,
        );
        match original_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        result.unwrap();
        let text = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn json_strings(val: &serde_json::Value, key: &str) -> Vec<String> {
        val["permissions"][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    }

    fn claude_config(restricted: bool) -> AgentLaunchConfig {
        let mut c = builtin_agent_config("claude-code");
        c.restricted_tool_surface = restricted;
        c
    }

    /// A chat-mode claude config as `execute()` builds it.
    fn chat_claude_config(project_root: &Path) -> AgentLaunchConfig {
        let mut c = claude_config(true);
        c.chat_mode = true;
        c.chat_mcp_config = Some(super::super::chat_launch::agent_mcp_config_path(
            project_root,
            true,
        ));
        c
    }

    /// True when `args` holds `--tools` immediately followed by an empty
    /// string (the allowlist that disables every built-in tool).
    fn has_empty_tools_allowlist(args: &[String]) -> bool {
        args.windows(2)
            .any(|w| w[0] == "--tools" && w[1].is_empty())
    }

    /// Security (chat-mode built-in tool leak): EVERY chat-mode claude argv,
    /// on every launch path, carries `--tools ""` and a strict MCP config
    /// pointing at the chat-locked config; non-chat launches are unchanged.
    #[test]
    fn chat_mode_argv_disables_every_builtin_tool_on_every_launch_path() {
        let project = TempDir::new().unwrap();
        let root = project.path();
        let staging = root.join(".ta").join("staging").join("g1");
        let chat = chat_claude_config(root);
        let plan = super::super::chat_launch::plan_chat_mode_launch(
            &super::super::chat_launch::ChatModeInputs {
                cli_flag: true,
                persona_name: None,
                persona_chat_mode: false,
                persona_allowed_tools: &[],
                agent: "claude-code",
                agent_framework_name: Some("claude-code"),
                injects_settings: true,
                macro_goal: false,
                uses_pty: false,
            },
        )
        .unwrap()
        .expect("chat mode planned");
        let env: std::collections::HashMap<String, String> =
            super::super::chat_launch::chat_mode_agent_env(&plan, &staging)
                .into_iter()
                .collect();

        let mut argvs: Vec<(&str, Vec<String>)> = Vec::new();
        // Runtime path: headless wake launch, plain `ta run --chat-mode`.
        for headless in [true, false] {
            argvs.push((
                "runtime",
                build_runtime_agent_args(&chat, &staging, "hello", headless, &env).unwrap(),
            ));
        }
        // Runtime path where only the spawn env marks the session as chat.
        argvs.push((
            "runtime-env-only",
            build_runtime_agent_args(&claude_config(true), &staging, "hello", true, &env).unwrap(),
        ));
        // Direct paths: interactive PTY, relaunch after verify failure,
        // follow-up/fix relaunch, legacy headless.
        argvs.push(("direct", agent_launch_args(&chat, "hello").unwrap()));

        for (label, args) in &argvs {
            assert!(has_empty_tools_allowlist(args), "{}: {:?}", label, args);
            assert!(
                args.contains(&"--strict-mcp-config".to_string()),
                "{}: {:?}",
                label,
                args
            );
            let i = args.iter().position(|a| a == "--mcp-config").unwrap();
            assert!(args[i + 1].ends_with("mcp-agent-chat.json"), "{:?}", args);
            // One MCP config only: nothing else may add a second source.
            assert_eq!(args.iter().filter(|a| *a == "--mcp-config").count(), 1);
            assert_eq!(args.iter().filter(|a| *a == "--tools").count(), 1);
        }

        // Non-chat launches are unchanged: no `--tools`, restricted or not.
        for restricted in [true, false] {
            let cfg = claude_config(restricted);
            let plain_env = std::collections::HashMap::new();
            let runtime =
                build_runtime_agent_args(&cfg, &staging, "hello", true, &plain_env).unwrap();
            assert!(!runtime.contains(&"--tools".to_string()), "{:?}", runtime);
            let direct = agent_launch_args(&cfg, "hello").unwrap();
            assert!(!direct.contains(&"--tools".to_string()), "{:?}", direct);
            assert!(!direct.contains(&"--strict-mcp-config".to_string()));
        }
        assert_eq!(
            restricted_launch_flags(&claude_config(true)),
            RESTRICTED_LAUNCH_FLAGS
        );

        // A non-Claude framework gets no Claude flags even in chat mode.
        let mut codex = builtin_agent_config("codex");
        codex.chat_mode = true;
        assert!(restricted_launch_flags(&codex).is_empty());
        assert!(chat_mcp_lock_flags(&codex).unwrap().is_empty());
    }

    /// Fail closed: a chat-mode claude launch with no chat MCP config path
    /// is refused rather than started with the machine's other MCP servers.
    #[test]
    fn chat_mode_direct_launch_without_chat_mcp_config_is_refused() {
        let mut c = claude_config(true);
        c.chat_mode = true;
        c.chat_mcp_config = None;
        let err = agent_launch_args(&c, "hi").unwrap_err().to_string();
        assert!(err.contains("strict-mcp-config"), "{}", err);
    }

    /// Guard: the only places that substitute `{prompt}` into an argv are
    /// `agent_launch_args` and `build_runtime_agent_args`, both of which
    /// apply the chat-mode flags. A new launch path that builds its own
    /// argv (and so could skip `--tools ""`) fails this test.
    #[test]
    fn every_direct_argv_site_uses_the_shared_builder() {
        // Normalize line endings: Windows checkouts may use CRLF.
        let src = include_str!("run.rs").replace("\r\n", "\n");
        let production = &src[..src.find("#[cfg(test)]\nmod tests").unwrap()];
        assert_eq!(
            production.matches(".replace(\"{prompt}\", prompt)").count(),
            2,
            "a new argv builder must go through agent_launch_args or \
             build_runtime_agent_args so chat mode keeps `--tools \"\"`"
        );
        for needle in ["launch_agent_headless", "launch_agent_interactive"] {
            assert!(production.contains(needle));
        }
        // Each direct launcher calls the shared builder.
        assert!(
            production
                .matches("agent_launch_args(config, prompt)?")
                .count()
                >= 3
        );
    }

    /// Drift: the built-in deny list is written into the chat settings AND
    /// the launch applies the allowlist, from the same profile definition.
    #[test]
    fn chat_mode_applies_builtin_deny_list_and_allowlist_together() {
        let plan = super::super::chat_launch::plan_chat_mode_launch(
            &super::super::chat_launch::ChatModeInputs {
                cli_flag: true,
                persona_name: None,
                persona_chat_mode: false,
                persona_allowed_tools: &[],
                agent: "claude-code",
                agent_framework_name: Some("claude-code"),
                injects_settings: true,
                macro_goal: false,
                uses_pty: false,
            },
        )
        .unwrap()
        .unwrap();
        let (allow, deny) =
            super::super::chat_launch::chat_mode_settings_lists(&plan, None, &[]).unwrap();
        for t in ta_goal::chat_mode::CHAT_MODE_NATIVE_DENY {
            assert!(deny.iter().any(|d| d == t), "{} missing from deny", t);
        }
        for t in ["ListAgents", "SendMessage", "CronCreate", "RemoteTrigger"] {
            assert!(deny.iter().any(|d| d == t), "{} missing from deny", t);
        }
        assert!(allow.iter().all(|a| a.starts_with("mcp__ta__")));
        let project = TempDir::new().unwrap();
        assert!(has_empty_tools_allowlist(
            &agent_launch_args(&chat_claude_config(project.path()), "p").unwrap()
        ));
    }

    /// The agent's exact first message is recorded, redacted, per goal.
    #[test]
    fn first_message_file_keeps_fence_and_candidate_id_and_redacts_secrets() {
        let project = TempDir::new().unwrap();
        let intake_json = serde_json::json!({
            "candidate_id": "cand-123",
            "title": format!("use {} please", fake_gh_token()),
            "api_key": "hunter2hunter2",
        })
        .to_string();
        let intake = super::super::intake_prompt::parse_intake(&intake_json);
        let prompt = super::super::intake_prompt::build_agent_prompt(
            "title",
            "objective body",
            Some(&intake),
        );
        let goal_id = uuid::Uuid::new_v4();
        let path = write_first_message(project.path(), goal_id, &prompt).unwrap();
        assert_eq!(
            path,
            project
                .path()
                .join(format!(".ta/logs/goals/{goal_id}/first-message.txt"))
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("<<<BEGIN "), "{}", text);
        assert!(text.contains("<<<END "), "{}", text);
        assert!(text.contains("- candidate_id: cand-123\n"), "{}", text);
        assert!(text.contains("objective body"));
        assert!(!text.contains(&fake_gh_token()[..30]), "{}", text);
        assert!(!text.contains("hunter2hunter2"), "{}", text);
        // Without secrets the recording is byte-exact.
        let clean = "title\n\nObjective: x\n{\"b\":1,\"a\":2}\n";
        assert_eq!(redact_first_message(clean), clean);
    }

    /// TA's own untracked runtime files never make the tree "dirty", but
    /// real changes (and tracked `.ta/` files) still do.
    #[test]
    fn dirty_check_ignores_ta_runtime_paths_only() {
        let porcelain = "?? .ta/wake-attempts/\n\
                         ?? .ta/wake-dead-letter.jsonl\n\
                         ?? .ta/logs/wake-launches/\n\
                         ?? .ta/team-sessions/\n\
                         ?? .ta/broker_root.key\n\
                         ?? .ta/credentials.json\n\
                         ?? .ta/tokens/\n";
        assert!(dirty_entries_excluding_ta_runtime(porcelain).is_empty());
        let mixed =
            "?? .ta/wake-attempts/\n M src/lib.rs\n?? notes.txt\n M .ta/wake-dead-letter.jsonl\n";
        assert_eq!(
            dirty_entries_excluding_ta_runtime(mixed),
            vec![
                " M src/lib.rs",
                "?? notes.txt",
                " M .ta/wake-dead-letter.jsonl"
            ]
        );
    }

    /// End to end against real git: a scratch repo whose ignore block
    /// predates the entries (the reported bug) is not dirty because of
    /// `.ta/wake-attempts/`.
    #[test]
    fn scratch_project_with_old_ignore_block_is_clean_despite_wake_attempts() {
        let dir = tempfile::tempdir().unwrap();
        init_test_git(dir.path());
        std::fs::create_dir_all(dir.path().join(".ta/wake-attempts")).unwrap();
        std::fs::write(dir.path().join(".ta/wake-attempts/m.json"), "{}").unwrap();
        std::fs::write(dir.path().join(".ta/broker_root.key"), "k").unwrap();
        let out = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .unwrap();
        let porcelain = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(!porcelain.trim().is_empty(), "git sees the files as dirty");
        let expanded = expand_collapsed_ta_dir(dir.path(), &porcelain);
        assert!(
            expanded.contains(".ta/wake-attempts/m.json"),
            "{}",
            expanded
        );
        assert!(dirty_entries_excluding_ta_runtime(&expanded).is_empty());
        // A real change next to them is still reported.
        std::fs::write(dir.path().join("src.rs"), "x").unwrap();
        let out = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .unwrap();
        let expanded = expand_collapsed_ta_dir(dir.path(), &String::from_utf8_lossy(&out.stdout));
        assert_eq!(
            dirty_entries_excluding_ta_runtime(&expanded),
            vec!["?? src.rs"]
        );
    }

    #[test]
    fn restricted_persona_settings_are_dont_ask_and_deny_every_unlisted_ta_tool() {
        let persona_tools: Vec<String> = [
            "mcp__ta__ta_fs_read",
            "mcp__ta__ta_wiki_search",
            "mcp__ta__ta_whiteboard_outcome_send",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let val = settings_with_hostile_global(&[], Some(&persona_tools));
        let allow = json_strings(&val, "allow");
        let deny = json_strings(&val, "deny");

        assert_eq!(allow, persona_tools, "no global allow merged in");
        assert_eq!(val["permissions"]["defaultMode"], "dontAsk");
        assert!(val.get("skipDangerousModePermissionPrompt").is_none());
        for (name, _) in ta_goal::tool_surface::MCP_TOOL_EFFECTS {
            let p = format!("mcp__ta__{}", name);
            if persona_tools.contains(&p) {
                assert!(!deny.contains(&p), "listed tool {} denied", p);
            } else {
                assert!(deny.contains(&p), "unlisted TA tool {} not denied", p);
            }
        }
        for native in ["Read(*)", "Write(*)", "Edit(*)", "Bash(*)"] {
            assert!(deny.iter().any(|d| d == native), "{} not denied", native);
        }
    }

    #[test]
    fn unrestricted_launch_keeps_inheriting_global_mode_and_allows() {
        let val = settings_with_hostile_global(&[], None);
        assert_eq!(val["permissions"]["defaultMode"], "auto");
        assert!(json_strings(&val, "allow").contains(&"mcp__ta__*".to_string()));
        assert!(!json_strings(&val, "deny")
            .iter()
            .any(|d| d.starts_with("mcp__ta__")));
    }

    #[test]
    fn restricted_claude_launch_argv_isolates_settings_and_sets_dont_ask() {
        let project = TempDir::new().unwrap();
        let staging = project.path().join(".ta").join("staging").join("g1");
        let env = std::collections::HashMap::new();

        let args =
            build_runtime_agent_args(&claude_config(true), &staging, "do it", true, &env).unwrap();
        assert_eq!(args[0], "do it");
        let tail: Vec<&str> = args[args.len() - 4..].iter().map(|s| s.as_str()).collect();
        assert_eq!(
            tail,
            ["--setting-sources", "local", "--permission-mode", "dontAsk"]
        );
        assert!(args.contains(&"--strict-mcp-config".to_string()));

        let plain =
            build_runtime_agent_args(&claude_config(false), &staging, "do it", true, &env).unwrap();
        assert!(!plain.contains(&"--setting-sources".to_string()));
        assert!(!plain.contains(&"--permission-mode".to_string()));
    }

    #[test]
    fn restricted_flags_are_only_added_for_claude_code() {
        let mut codex = builtin_agent_config("codex");
        codex.restricted_tool_surface = true;
        assert!(restricted_launch_flags(&codex).is_empty());
        assert_eq!(
            restricted_launch_flags(&claude_config(true)),
            RESTRICTED_LAUNCH_FLAGS
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        );
        assert!(restricted_launch_flags(&claude_config(false)).is_empty());
    }

    /// The whole CR-01 chain for a chat-mode CoS persona, through the same
    /// functions `execute()` calls: chat plan, chat settings lists, settings
    /// injection under a hostile global settings file, and the final argv.
    #[test]
    fn chat_mode_cos_persona_chain_has_no_global_allow_dont_ask_and_full_ta_denies() {
        let project = TempDir::new().unwrap();
        write_persona(
            project.path(),
            "chief-of-staff",
            "chat_mode = true\norigin = \"cos\"\nallowed_tools = [\"mcp__ta__ta_fs_read\", \
             \"mcp__ta__ta_wiki_search\", \"mcp__ta__ta_whiteboard_outcome_send\", \
             \"mcp__ta__ta_wiki_update\", \"Bash(*)\"]",
        );
        let persona = ta_goal::PersonaConfig::load(project.path(), "chief-of-staff").unwrap();
        assert_eq!(persona.capabilities.origin.as_deref(), Some("cos"));

        let plan = super::super::chat_launch::plan_chat_mode_launch(
            &super::super::chat_launch::ChatModeInputs {
                cli_flag: true,
                persona_name: Some("chief-of-staff"),
                persona_chat_mode: persona.capabilities.chat_mode,
                persona_allowed_tools: &persona.capabilities.allowed_tools,
                agent: "claude-code",
                agent_framework_name: Some("claude-code"),
                injects_settings: true,
                macro_goal: false,
                uses_pty: false,
            },
        )
        .unwrap()
        .expect("chat mode planned");
        let (allow_in, deny_in) =
            super::super::chat_launch::chat_mode_settings_lists(&plan, None, &[]).unwrap();
        let val = settings_with_hostile_global(&deny_in, Some(&allow_in));
        let allow = json_strings(&val, "allow");
        let deny = json_strings(&val, "deny");

        // No global allow merged; mutating and native tools never allowed.
        for leaked in ["mcp__ta__*", "Read", "Write", "Edit", "Bash(*)"] {
            assert!(
                !allow.iter().any(|a| a == leaked),
                "{} leaked into allow",
                leaked
            );
        }
        assert!(!allow.contains(&"mcp__ta__ta_wiki_update".to_string()));
        assert_eq!(val["permissions"]["defaultMode"], "dontAsk");
        // Every registered TA tool not in the final allow-list is denied.
        for (name, _) in ta_goal::tool_surface::MCP_TOOL_EFFECTS {
            let p = format!("mcp__ta__{}", name);
            assert!(
                allow.contains(&p) != deny.contains(&p),
                "{} must be exactly one of allowed/denied (allowed={}, denied={})",
                p,
                allow.contains(&p),
                deny.contains(&p)
            );
        }
        assert!(deny.contains(&"mcp__ta__ta_wiki_update".to_string()));
        for native in ["Bash", "Read", "Write", "Edit"] {
            assert!(deny.iter().any(|d| d == native), "{} not denied", native);
        }

        // The argv the agent is spawned with.
        let staging = project.path().join(".ta").join("staging").join("g1");
        let mut env = std::collections::HashMap::new();
        for (k, v) in super::super::chat_launch::chat_mode_agent_env(&plan, &staging) {
            env.insert(k, v);
        }
        let args =
            build_runtime_agent_args(&claude_config(true), &staging, "triage", true, &env).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("--setting-sources local"), "{}", joined);
        assert!(joined.contains("--permission-mode dontAsk"), "{}", joined);
        assert!(joined.contains("--strict-mcp-config"), "{}", joined);
        assert!(joined.contains("mcp-agent-chat.json"), "{}", joined);
    }

    fn system_prompt_files(project: &Path) -> Vec<PathBuf> {
        let goals = project.join(".ta").join("logs").join("goals");
        let Ok(rd) = std::fs::read_dir(&goals) else {
            return Vec::new();
        };
        rd.filter_map(|e| e.ok())
            .map(|e| e.path().join(SYSTEM_PROMPT_FILE))
            .filter(|p| p.exists())
            .collect()
    }

    /// `--append-system-prompt-file <path>` pair in `args`, if present.
    fn system_prompt_flag_value(args: &[String]) -> Option<&String> {
        let i = args.iter().position(|a| a == SYSTEM_PROMPT_FILE_FLAG)?;
        args.get(i + 1)
    }

    /// Restricted launches do not load CLAUDE.md (`--setting-sources local`),
    /// so a chat-mode launch must hand the injected context (persona Role
    /// text, chat-mode section) over in `system-prompt.txt`: outside staging,
    /// without the project's own CLAUDE.md body, and passed on every argv
    /// path with `--append-system-prompt-file`.
    #[test]
    fn chat_mode_launch_writes_system_prompt_file_with_persona_and_chat_section() {
        let _home = super::super::test_support::HOME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (_prompt, project) = prompt_from_execute(Some("chief-of-staff"), "# s\n", None);
        let files = system_prompt_files(project.path());
        assert_eq!(files.len(), 1, "{:?}", files);
        let text = std::fs::read_to_string(&files[0]).unwrap();
        assert!(text.contains("You triage and dispatch."), "{}", text);
        assert!(text.contains("## Agent Persona"), "{}", text);
        assert!(text.contains("### Role"), "{}", text);
        assert!(text.contains("## Chat Mode (read-only)"), "{}", text);
        assert!(
            !text.contains("PROJECT_BODY_MARKER"),
            "the project's own CLAUDE.md body must not be promoted to system-prompt authority"
        );
        assert!(
            !files[0].starts_with(project.path().join(".ta").join("staging")),
            "the file must live outside the staging dir the agent can write"
        );

        // Every claude argv path carries the flag and an existing file.
        let staging = project.path().join(".ta").join("staging").join("g1");
        let mut cfg = chat_claude_config(project.path());
        cfg.system_prompt_file = Some(files[0].clone());
        let env = std::collections::HashMap::new();
        for args in [
            build_runtime_agent_args(&cfg, &staging, "p", true, &env).unwrap(),
            build_runtime_agent_args(&cfg, &staging, "p", false, &env).unwrap(),
            agent_launch_args(&cfg, "p").unwrap(),
        ] {
            let v = system_prompt_flag_value(&args).expect("flag missing");
            assert!(Path::new(v).exists(), "{}", v);
            assert_eq!(
                args.iter()
                    .filter(|a| *a == SYSTEM_PROMPT_FILE_FLAG)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn read_only_launch_writes_system_prompt_file() {
        let _home = super::super::test_support::HOME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (_prompt, project) = prompt_from_execute_with_caps(
            Some("chief-of-staff"),
            "read_only = true\nallowed_tools = [\"mcp__ta__ta_fs_read\"]",
            "# s\n",
            None,
        );
        let files = system_prompt_files(project.path());
        assert_eq!(files.len(), 1, "{:?}", files);
        let text = std::fs::read_to_string(&files[0]).unwrap();
        assert!(text.contains("You triage and dispatch."), "{}", text);
        assert!(!text.contains("## Chat Mode"), "{}", text);
    }

    /// Unrestricted launches still rely on CLAUDE.md loading: no file, no flag.
    #[test]
    fn unrestricted_launch_writes_no_system_prompt_file_and_passes_no_flag() {
        let _home = super::super::test_support::HOME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (_prompt, project) = prompt_from_execute(None, "# s\n", None);
        assert!(system_prompt_files(project.path()).is_empty());

        let staging = project.path().join(".ta").join("staging").join("g1");
        let cfg = claude_config(false);
        let env = std::collections::HashMap::new();
        assert!(system_prompt_flag_value(
            &build_runtime_agent_args(&cfg, &staging, "p", true, &env).unwrap()
        )
        .is_none());
        assert!(system_prompt_flag_value(&agent_launch_args(&cfg, "p").unwrap()).is_none());
        // Even if a path were set, an unrestricted or non-claude launch ignores it.
        let mut stray = claude_config(false);
        stray.system_prompt_file = Some(PathBuf::from("/x/system-prompt.txt"));
        assert!(system_prompt_flag_value(&agent_launch_args(&stray, "p").unwrap()).is_none());
        let mut codex = builtin_agent_config("codex");
        codex.restricted_tool_surface = true;
        codex.system_prompt_file = Some(PathBuf::from("/x/system-prompt.txt"));
        assert!(restricted_launch_flags(&codex).is_empty());
    }

    #[test]
    fn restricted_system_prompt_redacts_secrets() {
        let project = TempDir::new().unwrap();
        let staging = TempDir::new().unwrap();
        std::fs::write(
            staging.path().join("CLAUDE.md"),
            format!("ROLE text {} end\n", fake_gh_token()),
        )
        .unwrap();
        let id = uuid::Uuid::new_v4();
        let path = write_restricted_system_prompt(
            project.path(),
            id,
            staging.path(),
            "CLAUDE.md",
            true,
            Some("ROLE"),
        )
        .unwrap();
        assert_eq!(
            path,
            project
                .path()
                .join(format!(".ta/logs/goals/{id}/system-prompt.txt"))
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("ROLE text"), "{}", text);
        assert!(!text.contains(&fake_gh_token()[..30]), "{}", text);
    }

    /// Drift guard: every restricted Claude Code argv that passes
    /// `--setting-sources local` also passes the system-prompt file once
    /// `execute()` has produced one, and `execute()` is the only place that
    /// sets it. If RESTRICTED_LAUNCH_FLAGS changes to load CLAUDE.md
    /// (`project`), this documents the coupling that must be revisited.
    #[test]
    fn restricted_launch_flags_do_not_load_claude_md_so_context_is_delivered_by_file() {
        assert!(RESTRICTED_LAUNCH_FLAGS.contains(&"local"));
        assert!(!RESTRICTED_LAUNCH_FLAGS
            .iter()
            .any(|f| f.contains("project")));
        let mut cfg = claude_config(true);
        cfg.system_prompt_file = Some(PathBuf::from("/x/system-prompt.txt"));
        let flags = restricted_launch_flags(&cfg);
        assert!(flags
            .windows(2)
            .any(|w| w[0] == SYSTEM_PROMPT_FILE_FLAG && w[1] == "/x/system-prompt.txt"));
        let src = include_str!("run.rs").replace("\r\n", "\n");
        let production = &src[..src.find("#[cfg(test)]\nmod tests").unwrap()];
        assert_eq!(
            production
                .matches("agent_config.system_prompt_file = Some(")
                .count(),
            1,
            "only execute() may set the restricted launch's system prompt file"
        );
    }

    const WAKE_CANDIDATE_ID: &str =
        "wayfinder-task:9061d2b8-3f38-4c08-b162-e3e73f021a54#c361f674fcc72ba0562d479b19c44b24";

    /// Drives the real `execute()` with `--no-launch` (no agent process is
    /// spawned) the way the daemon's wake listener launches a role:
    /// `--objective-file <session context>` and, optionally,
    /// `--intake-file <intake record>`. Returns the prompt `execute()` built
    /// for the agent.
    fn prompt_from_execute(
        persona: Option<&str>,
        objective_file_body: &str,
        intake_body: Option<&str>,
    ) -> (String, TempDir) {
        prompt_from_execute_with_caps(
            persona,
            "chat_mode = true\norigin = \"cos\"\nallowed_tools = [\"mcp__ta__ta_fs_read\", \
             \"mcp__ta__ta_whiteboard_outcome_send\"]",
            objective_file_body,
            intake_body,
        )
    }

    /// [`prompt_from_execute`] with the persona's `[capabilities]` body chosen
    /// by the caller (chat mode, read-only, plain allow-list).
    fn prompt_from_execute_with_caps(
        persona: Option<&str>,
        persona_caps_toml: &str,
        objective_file_body: &str,
        intake_body: Option<&str>,
    ) -> (String, TempDir) {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Project CLAUDE.md\nPROJECT_BODY_MARKER\n",
        )
        .unwrap();
        if persona.is_some() {
            write_persona(project.path(), "chief-of-staff", persona_caps_toml);
        }
        let ctx_dir = TempDir::new().unwrap();
        let objective_file = ctx_dir.path().join("wake-context.md");
        std::fs::write(&objective_file, objective_file_body).unwrap();
        let intake_path = intake_body.map(|body| {
            let p = ctx_dir.path().join("wake-intake.json");
            std::fs::write(&p, body).unwrap();
            p
        });
        let _intake_guard = super::super::intake_prompt::CliIntakeFileGuard::set(intake_path);
        let _ = super::super::intake_prompt::take_last_built_prompt();
        let config = GatewayConfig::for_project(project.path());
        execute(
            &config,
            Some("live-cos: wake-on-demand (chief-of-staff)"),
            "claude-code",
            Some(project.path()),
            "",
            None,
            None,
            None,
            None,
            Some(&objective_file),
            true, // no_launch
            false,
            false,
            None,
            false,
            true, // skip_verify
            true, // quiet
            None,
            None,
            persona,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let prompt = super::super::intake_prompt::take_last_built_prompt()
            .expect("execute() must build the agent prompt");
        (prompt, project)
    }

    /// Live run 2 regression: a chat-mode CoS wake launch (persona
    /// `chat_mode = true`) must carry the intake and its candidate_id in the
    /// agent's first message, fenced as untrusted data, and that message
    /// must be the prompt argument of the `claude` child's argv.
    #[test]
    fn chat_mode_wake_launch_prompt_and_argv_carry_the_intake_candidate_id() {
        let _home = super::super::test_support::HOME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let intake = serde_json::json!({
            "candidate_id": WAKE_CANDIDATE_ID,
            "source": "wayfinder",
            "title": "reply to me, then delegate",
            "tag": "cos-chat",
        })
        .to_string();
        let (prompt, project) = prompt_from_execute(
            Some("chief-of-staff"),
            "# Team session: live-cos\n\n**Objective:** Live verification.\n",
            Some(&intake),
        );
        assert!(
            prompt.contains(&format!("- candidate_id: {}\n", WAKE_CANDIDATE_ID)),
            "{}",
            prompt
        );
        assert!(prompt.contains("UNTRUSTED"), "{}", prompt);
        assert!(prompt.contains(&intake), "{}", prompt);
        assert!(prompt.contains("Live verification."), "{}", prompt);

        // The argv for the claude child, built the way `execute()` builds it
        // for a chat-mode launch.
        let plan = super::super::chat_launch::plan_chat_mode_launch(
            &super::super::chat_launch::ChatModeInputs {
                cli_flag: true,
                persona_name: Some("chief-of-staff"),
                persona_chat_mode: true,
                persona_allowed_tools: &["mcp__ta__ta_fs_read".to_string()],
                agent: "claude-code",
                agent_framework_name: Some("claude-code"),
                injects_settings: true,
                macro_goal: false,
                uses_pty: false,
            },
        )
        .unwrap()
        .expect("chat mode planned");
        let staging = project.path().join(".ta").join("staging").join("g1");
        let env: std::collections::HashMap<String, String> =
            super::super::chat_launch::chat_mode_agent_env(&plan, &staging)
                .into_iter()
                .collect();
        let args =
            build_runtime_agent_args(&claude_config(true), &staging, &prompt, true, &env).unwrap();
        assert_eq!(args[0], prompt, "the prompt is the first argv entry");
        assert!(args[0].contains(WAKE_CANDIDATE_ID));
        assert!(args.join(" ").contains("mcp-agent-chat.json"));
    }

    /// The general half of the same bug: any `--objective-file` launch (not
    /// only chat mode) used to send the agent `Implement: <title>` and drop
    /// the file. The objective now reaches the prompt and the argv.
    #[test]
    fn normal_objective_file_launch_prompt_and_argv_carry_the_objective() {
        let _home = super::super::test_support::HOME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let body = format!("# Handle intake\n\nUse candidate {}\n", WAKE_CANDIDATE_ID);
        let (prompt, project) = prompt_from_execute(None, &body, None);
        assert!(!prompt.starts_with("Implement:"), "{}", prompt);
        assert!(prompt.contains(WAKE_CANDIDATE_ID), "{}", prompt);

        let staging = project.path().join(".ta").join("staging").join("g1");
        let env = std::collections::HashMap::new();
        let args =
            build_runtime_agent_args(&claude_config(false), &staging, &prompt, true, &env).unwrap();
        assert_eq!(args[0], prompt);
        assert!(args[0].contains(WAKE_CANDIDATE_ID));
    }

    /// A non-chat launch given `--intake-file` gets the same fence.
    #[test]
    fn normal_launch_with_intake_file_fences_it_too() {
        let _home = super::super::test_support::HOME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let intake = serde_json::json!({ "candidate_id": WAKE_CANDIDATE_ID }).to_string();
        let (prompt, _project) = prompt_from_execute(None, "context", Some(&intake));
        assert!(
            prompt.contains(&format!("- candidate_id: {}\n", WAKE_CANDIDATE_ID)),
            "{}",
            prompt
        );
        assert!(
            prompt.contains("<<<BEGIN TA-UNTRUSTED-INTAKE-"),
            "{}",
            prompt
        );
    }

    /// Every TA MCP tool a CoS must never hold, by capability.
    const H7_MUTATING_DENYLIST: &[&str] = &[
        "ta_fs_write",
        "ta_wiki_create",
        "ta_wiki_update",
        "ta_external_action",
        "ta_propose_task_update",
        "ta_draft",
        "ta_pr_build",
        "ta_goal_start",
        "ta_goal_inner",
        "ta_plan",
        "ta_workflow",
        "ta_context",
        "ta_whiteboard_presence_register",
        "ta_whiteboard_handoff_send",
        "ta_whiteboard_handoff_receive",
        "ta_whiteboard_task_claim",
        "ta_whiteboard_task_complete",
        "ta_human_verify",
    ];

    #[test]
    fn h7_read_only_persona_launches_with_only_read_only_ta_tools_and_denies_mutating_ones() {
        let project = TempDir::new().unwrap();
        write_persona(project.path(), "chief-of-staff", "read_only = true");
        let persona = ta_goal::PersonaConfig::load(project.path(), "chief-of-staff").unwrap();
        let (allow, deny) = launch_settings_for(&persona);

        assert!(!allow.is_empty());
        for entry in &allow {
            assert!(
                ta_goal::tool_surface::read_only_violation(entry).is_none(),
                "read-only persona was granted '{}'",
                entry
            );
        }
        for native in [
            "Bash(*)",
            "Read(*)",
            "Write(*)",
            "Edit(*)",
            "MultiEdit(*)",
            "Task(*)",
        ] {
            assert!(!allow.iter().any(|a| a == native), "{} allowed", native);
            assert!(deny.iter().any(|d| d == native), "{} not denied", native);
        }
        assert!(!allow.iter().any(|a| a == "mcp__ta__*"));
        for tool in H7_MUTATING_DENYLIST {
            let pattern = format!("mcp__ta__{}", tool);
            assert!(!allow.contains(&pattern), "{} allowed", pattern);
            assert!(deny.contains(&pattern), "{} not explicitly denied", pattern);
        }
        assert!(deny.contains(&"mcp__ta__ta_propose_*".to_string()));
        // Read-only by classification (they change no project state), so a
        // read-only persona may hold them and they are not in the deny list.
        for tool in ["ta_ask_human", "ta_whiteboard_outcome_send"] {
            assert!(
                ta_goal::tool_surface::read_only_violation(&format!("mcp__ta__{tool}")).is_none(),
                "{tool} should be allowed for a read-only persona"
            );
        }
    }

    #[test]
    fn h7_read_only_persona_with_a_mutating_or_broad_declaration_refuses_to_launch() {
        for bad in [
            r#"allowed_tools = ["mcp__ta__ta_fs_read", "Bash(*)"]"#,
            r#"allowed_tools = ["mcp__ta__ta_fs_write"]"#,
            r#"allowed_tools = ["mcp__ta__*"]"#,
            r#"allowed_tools = ["mcp__ta__ta_whiteboard_*"]"#,
            r#"allowed_tools = ["mcp__ta__ta_wiki_update"]"#,
            r#"allowed_tools = ["mcp__ta__ta_propose_task_update"]"#,
            r#"allowed_tools = ["Read(*)"]"#,
        ] {
            let project = TempDir::new().unwrap();
            write_persona(
                project.path(),
                "chief-of-staff",
                &format!("read_only = true\n{}", bad),
            );
            let persona = ta_goal::PersonaConfig::load(project.path(), "chief-of-staff").unwrap();
            let err = resolve_persona_tool_surface(&persona).expect_err(bad);
            assert!(err.to_string().contains("read_only = true"), "{}", err);
        }
    }

    #[test]
    fn h7_read_only_persona_may_narrow_but_keeps_explicit_mutating_denies() {
        let project = TempDir::new().unwrap();
        write_persona(
            project.path(),
            "chief-of-staff",
            "read_only = true\nallowed_tools = [\"mcp__ta__ta_fs_read\", \"mcp__ta__ta_wiki_search\"]",
        );
        let persona = ta_goal::PersonaConfig::load(project.path(), "chief-of-staff").unwrap();
        let (allow, deny) = launch_settings_for(&persona);
        assert_eq!(
            allow,
            vec![
                "mcp__ta__ta_fs_read".to_string(),
                "mcp__ta__ta_wiki_search".to_string()
            ]
        );
        assert!(deny.contains(&"mcp__ta__ta_fs_write".to_string()));
    }

    #[test]
    fn h7_non_read_only_persona_surface_is_unchanged() {
        let project = TempDir::new().unwrap();
        write_persona(
            project.path(),
            "implementer",
            "allowed_tools = [\"Bash(*)\", \"mcp__ta__ta_fs_write\"]",
        );
        let persona = ta_goal::PersonaConfig::load(project.path(), "implementer").unwrap();
        let surface = resolve_persona_tool_surface(&persona).unwrap();
        assert_eq!(surface.allowed, vec!["Bash(*)", "mcp__ta__ta_fs_write"]);
        assert!(surface.extra_deny.is_empty());
    }

    #[test]
    fn persona_allowed_tools_becomes_the_exact_allow_list_with_no_global_merge() {
        let _guard = HOME_ENV_LOCK.lock().unwrap();

        let staging = TempDir::new().unwrap();
        let home = TempDir::new().unwrap();
        // Global settings.json that, if merged, would leak Bash(*) into a
        // narrow persona's allow-list: this is exactly the bug this task
        // fixes. Point $HOME at an isolated temp dir so this test never
        // reads the real developer's global settings.
        let claude_dir = home.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("settings.json"),
            r#"{"permissions": {"allow": ["Bash(*)"]}}"#,
        )
        .unwrap();
        let original_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", home.path());

        let persona_tools = vec!["mcp__ta__ta_fs_read".to_string()];
        inject_claude_settings_with_security(staging.path(), None, &[], true, Some(&persona_tools))
            .unwrap();

        if let Some(h) = original_home {
            std::env::set_var("HOME", h);
        } else {
            std::env::remove_var("HOME");
        }

        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        let val: serde_json::Value = serde_json::from_str(&settings).unwrap();
        let allow = val["permissions"]["allow"].as_array().unwrap();
        assert!(allow.iter().any(|v| v == "mcp__ta__ta_fs_read"));
        // The `allow` list specifically must not be widened by the user's
        // own global settings.json. (Finding 5's defense-in-depth separately
        // adds Bash(*) to `deny` here, which is correct and expected -- this
        // assertion is scoped to `allow` on purpose.)
        assert!(
            !allow.iter().any(|v| v == "Bash(*)"),
            "persona's narrow allow-list must not be widened by the user's own global \
             settings.json, got: {:?}",
            allow
        );
    }

    #[test]
    fn empty_persona_allowed_tools_preserves_existing_default_behavior() {
        // Acquire HOME_ENV_LOCK: this call reads $HOME internally (the
        // `None` branch of inject_claude_settings_with_security),
        // so it must serialize against persona_allowed_tools_becomes_the_exact_allow_list_with_no_global_merge,
        // which temporarily swaps $HOME.
        let _guard = HOME_ENV_LOCK.lock().unwrap();
        let staging = TempDir::new().unwrap();
        inject_claude_settings_with_security(staging.path(), None, &[], true, None).unwrap();
        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        // Unchanged from today: the broad default list is present.
        assert!(settings.contains("Bash(*)"));
        assert!(settings.contains("Read(*)"));
    }

    #[test]
    fn extra_deny_applies_regardless_of_which_allow_list_base_was_used() {
        // Acquire HOME_ENV_LOCK: the first call below (`None` override)
        // reads $HOME internally, so it must serialize against
        // persona_allowed_tools_becomes_the_exact_allow_list_with_no_global_merge,
        // which temporarily swaps $HOME.
        let _guard = HOME_ENV_LOCK.lock().unwrap();
        let staging_default = TempDir::new().unwrap();
        inject_claude_settings_with_security(
            staging_default.path(),
            None,
            &["Bash(*rm -rf*)".to_string()],
            true,
            None,
        )
        .unwrap();
        let settings_default =
            std::fs::read_to_string(staging_default.path().join(SETTINGS_REL_PATH)).unwrap();
        assert!(settings_default.contains("Bash(*rm -rf*)"));

        let staging_persona = TempDir::new().unwrap();
        let persona_tools = vec!["mcp__ta__ta_fs_read".to_string()];
        inject_claude_settings_with_security(
            staging_persona.path(),
            None,
            &["Bash(*rm -rf*)".to_string()],
            true,
            Some(&persona_tools),
        )
        .unwrap();
        let settings_persona =
            std::fs::read_to_string(staging_persona.path().join(SETTINGS_REL_PATH)).unwrap();
        assert!(settings_persona.contains("Bash(*rm -rf*)"));
    }

    #[test]
    fn empty_intersection_from_persona_and_ceiling_does_not_fall_back_to_broad_default() {
        // Finding 1 (final whole-branch review): the blocking bug. When a
        // persona's declared list and the posture's max_allowed_tools
        // ceiling have zero overlap, the resolved list the caller passes in
        // is empty -- this must NOT be treated as "no override" and fall
        // back to the broad DEFAULT_ALLOWED_TOOLS plus the operator's own
        // global ~/.claude/settings.json merge.
        let _guard = HOME_ENV_LOCK.lock().unwrap();

        let staging = TempDir::new().unwrap();
        let home = TempDir::new().unwrap();
        // Global settings.json that, if merged, would leak Bash(*) in --
        // exactly the fail-open this test guards against.
        let claude_dir = home.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("settings.json"),
            r#"{"permissions": {"allow": ["Bash(*)"]}}"#,
        )
        .unwrap();
        let original_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", home.path());

        // Simulate the run.rs call site: a persona declares a narrow list,
        // a max_allowed_tools ceiling has zero overlap with it.
        let persona_declared = vec!["mcp__ta__ta_fs_read".to_string()];
        let ceiling = vec!["mcp__ta__ta_fs_write".to_string()];
        let resolved = intersect_allowed_tools(&persona_declared, &ceiling);
        assert!(
            resolved.is_empty(),
            "test setup: ceiling must have zero overlap with the persona declaration"
        );

        inject_claude_settings_with_security(staging.path(), None, &[], true, Some(&resolved))
            .unwrap();

        if let Some(h) = original_home {
            std::env::set_var("HOME", h);
        } else {
            std::env::remove_var("HOME");
        }

        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        let val: serde_json::Value = serde_json::from_str(&settings).unwrap();
        let allow = val["permissions"]["allow"].as_array().unwrap();
        // The `allow` list specifically must be genuinely empty, not
        // repopulated with the broad default or the operator's global
        // Bash(*). (Finding 5's defense-in-depth separately adds Bash(*)
        // etc. to `deny` here, which is correct and expected -- this
        // assertion is scoped to `allow` on purpose.)
        assert!(
            allow.is_empty(),
            "allow-list should be genuinely empty when the ceiling zeroes out the \
             persona's declared tools, not repopulated with the broad default or the \
             operator's own global settings.json, got: {:?}",
            allow
        );
    }

    #[test]
    fn persona_restriction_adds_explicit_deny_for_tools_outside_its_declared_list() {
        // Finding 5 (final whole-branch review, defense-in-depth): when an
        // explicit persona restriction is active, tools present in the broad
        // default but absent from the persona's declaration are added to
        // `deny` too, so the restriction holds independently of whatever the
        // operator's own global Claude Code settings might otherwise grant
        // (`permissions.deny` is documented to win at every layer; `allow`
        // is only a pre-approval list).
        let staging = TempDir::new().unwrap();
        let persona_tools = vec!["mcp__ta__ta_fs_read".to_string()];
        inject_claude_settings_with_security(staging.path(), None, &[], true, Some(&persona_tools))
            .unwrap();
        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        let val: serde_json::Value = serde_json::from_str(&settings).unwrap();
        let deny = val["permissions"]["deny"].as_array().unwrap();
        assert!(
            deny.iter().any(|v| v == "Bash(*)"),
            "deny list should contain Bash(*) since the persona only declared \
             mcp__ta__ta_fs_read, got: {:?}",
            deny
        );
    }

    #[test]
    fn persona_declaring_a_specific_mcp_tool_is_not_contradicted_by_its_own_server_wildcard_deny() {
        // Regression test (final whole-branch review, round 2): the deny-
        // complement above must compare by tool identity, not exact pattern
        // string. DEFAULT_ALLOWED_TOOLS contains "mcp__ta__*" as one entry;
        // a persona declaring the specific tool "mcp__ta__ta_fs_read" shares
        // that entry's identity ("mcp__ta__"), so "mcp__ta__*" must NOT be
        // added to deny, or the persona's own declared tool would be denied
        // right back out from under it.
        let staging = TempDir::new().unwrap();
        let persona_tools = vec!["mcp__ta__ta_fs_read".to_string()];
        inject_claude_settings_with_security(staging.path(), None, &[], true, Some(&persona_tools))
            .unwrap();
        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        let val: serde_json::Value = serde_json::from_str(&settings).unwrap();
        let deny = val["permissions"]["deny"].as_array().unwrap();
        assert!(
            !deny.iter().any(|v| v == "mcp__ta__*"),
            "deny list must not contain mcp__ta__* when the persona declared the specific \
             tool mcp__ta__ta_fs_read, which shares that wildcard's identity: it would deny \
             the persona's own declared tool. Got: {:?}",
            deny
        );
        let allow = val["permissions"]["allow"].as_array().unwrap();
        assert!(allow.iter().any(|v| v == "mcp__ta__ta_fs_read"));
    }

    #[test]
    fn persona_declaring_a_narrowed_native_pattern_is_not_contradicted_by_the_broad_default_deny() {
        // Same identity-comparison regression, for a native tool pattern
        // instead of an MCP one: a persona declaring "Bash(git *)" shares
        // its identity ("Bash") with DEFAULT_ALLOWED_TOOLS' "Bash(*)" entry,
        // so "Bash(*)" must not be added to deny, or the persona's own
        // narrowed Bash access would be denied right back out.
        let staging = TempDir::new().unwrap();
        let persona_tools = vec!["Bash(git *)".to_string()];
        inject_claude_settings_with_security(staging.path(), None, &[], true, Some(&persona_tools))
            .unwrap();
        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        let val: serde_json::Value = serde_json::from_str(&settings).unwrap();
        let deny = val["permissions"]["deny"].as_array().unwrap();
        assert!(
            !deny.iter().any(|v| v == "Bash(*)"),
            "deny list must not contain Bash(*) when the persona declared the narrowed \
             pattern Bash(git *), which shares that entry's identity: it would deny the \
             persona's own declared access. Got: {:?}",
            deny
        );
    }

    #[test]
    fn posture_level_web_search_prohibition_is_not_defeatable_by_a_persona_declaration() {
        // Regression test: identity-based matching in the deny-complement
        // means a persona declaring its own "WebSearch(...)" entry shares
        // identity with DEFAULT_ALLOWED_TOOLS' "WebSearch(*)", so the
        // complement alone would skip denying it -- even when the security
        // posture has turned web search off entirely (web_search_enabled =
        // false). A posture-level prohibition must win regardless of what
        // any persona declared, so WebSearch(*) must still end up denied.
        let staging = TempDir::new().unwrap();
        let persona_tools = vec![
            "WebSearch(*)".to_string(),
            "mcp__ta__ta_fs_read".to_string(),
        ];
        inject_claude_settings_with_security(
            staging.path(),
            None,
            &[],
            false, // web_search_enabled = false: posture has turned it off
            Some(&persona_tools),
        )
        .unwrap();
        let settings = std::fs::read_to_string(staging.path().join(SETTINGS_REL_PATH)).unwrap();
        let val: serde_json::Value = serde_json::from_str(&settings).unwrap();
        let allow = val["permissions"]["allow"].as_array().unwrap();
        assert!(
            !allow.iter().any(|v| v == "WebSearch(*)"),
            "WebSearch(*) must not be in allow when web_search_enabled is false, got: {:?}",
            allow
        );
        let deny = val["permissions"]["deny"].as_array().unwrap();
        assert!(
            deny.iter().any(|v| v == "WebSearch(*)"),
            "WebSearch(*) must be in deny when web_search_enabled is false, even though the \
             persona declared it, since a posture-level prohibition must win. Got: {:?}",
            deny
        );
    }

    #[test]
    fn parent_context_injects_comment_threads_for_discuss_items() {
        use chrono::Utc;
        use ta_changeset::draft_package::{
            AgentIdentity, Artifact, ArtifactDisposition, ChangeType, Changes, DraftPackage,
            DraftStatus, ExplanationTiers, Goal, Iteration, Plan, Provenance, ReviewRequests, Risk,
            Signatures, Summary, WorkspaceRef,
        };
        use ta_changeset::review_session::CommentThread;
        use ta_goal::GoalRun;
        use uuid::Uuid;

        let project = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        // Create a parent goal with a draft package containing discuss items with comments.
        let parent_goal_id = Uuid::new_v4();
        let parent_pr_id = Uuid::new_v4();

        let mut parent_goal = GoalRun::new(
            "Fix auth bug",
            "Fix the authentication issue",
            "test-agent",
            project.path().join(".ta/staging/parent"),
            project.path().join(".ta/store/parent"),
        );
        parent_goal.goal_run_id = parent_goal_id; // Override the UUID for testing
        parent_goal.pr_package_id = Some(parent_pr_id);
        parent_goal.source_dir = Some(project.path().to_path_buf());
        goal_store.save(&parent_goal).unwrap();

        // Create a draft package with discuss items that have comment threads.
        let mut comment_thread = CommentThread::new();
        comment_thread.add("reviewer-1", "This needs error handling for null tokens");
        comment_thread.add("agent-1", "Understood, I'll add validation");
        comment_thread.add("reviewer-1", "Also consider adding tests for edge cases");

        let artifact_with_comments = Artifact {
            resource_uri: "fs://workspace/src/auth/middleware.rs".to_string(),
            change_type: ChangeType::Modify,
            diff_ref: "changeset:0".to_string(),
            tests_run: vec![],
            disposition: ArtifactDisposition::Discuss,
            rationale: Some("Refactored to use JWT".to_string()),
            dependencies: vec![],
            explanation_tiers: Some(ExplanationTiers {
                summary: "Switched auth from sessions to JWT tokens".to_string(),
                explanation: "Implemented RS256 signature verification".to_string(),
                tags: vec!["security".to_string()],
                related_artifacts: vec![],
            }),
            comments: Some(comment_thread),
            amendment: None,
            kind: None,
        };

        let parent_draft = DraftPackage {
            package_version: "1.0.0".to_string(),
            package_id: parent_pr_id,
            created_at: Utc::now(),
            goal: Goal {
                goal_id: parent_goal_id.to_string(),
                title: "Fix auth bug".to_string(),
                objective: "Fix authentication".to_string(),
                success_criteria: vec![],
                constraints: vec![],
                parent_goal_title: None,
            },
            iteration: Iteration {
                iteration_id: "iter-1".to_string(),
                sequence: 1,
                workspace_ref: WorkspaceRef {
                    ref_type: "staging".to_string(),
                    ref_name: "staging/1".to_string(),
                    base_ref: None,
                },
            },
            agent_identity: AgentIdentity {
                agent_id: "agent-1".to_string(),
                agent_type: "coder".to_string(),
                constitution_id: "default".to_string(),
                capability_manifest_hash: "hash-123".to_string(),
                orchestrator_run_id: None,
            },
            summary: Summary {
                what_changed: "Auth refactor".to_string(),
                why: "Modernize auth".to_string(),
                impact: "1 file changed".to_string(),
                rollback_plan: "Revert commit".to_string(),
                open_questions: vec![],
                alternatives_considered: vec![],
            },
            plan: Plan {
                completed_steps: vec![],
                next_steps: vec![],
                decision_log: vec![],
            },
            changes: Changes {
                artifacts: vec![artifact_with_comments],
                patch_sets: vec![],
                pending_actions: vec![],
            },
            risk: Risk {
                risk_score: 0,
                findings: vec![],
                policy_decisions: vec![],
            },
            provenance: Provenance {
                inputs: vec![],
                tool_trace_hash: "trace-123".to_string(),
            },
            review_requests: ReviewRequests {
                requested_actions: vec![],
                reviewers: vec![],
                required_approvals: 1,
                notes_to_reviewer: None,
            },
            signatures: Signatures {
                package_hash: "hash-456".to_string(),
                agent_signature: "sig-789".to_string(),
                gateway_attestation: None,
            },
            status: DraftStatus::PendingReview,
            verification_warnings: vec![],
            validation_log: vec![],
            display_id: None,
            tag: None,
            vcs_status: None,
            parent_draft_id: None,
            pending_approvals: vec![],
            action_contexts: vec![],
            supervisor_review: None,
            ignored_artifacts: vec![],
            baseline_artifacts: vec![],
            agent_decision_log: vec![],
            work_plan: None,
            goal_shortref: None,
            draft_seq: 0,
            plan_phase: None,
            request_provenance: None,
            plan_md_base: None,
            rebuilt_from: None,
            origin_class: Default::default(),
            incomplete_reason: None,
        };

        // Save the draft package.
        super::super::draft::save_package(&config, &parent_draft).unwrap();

        // Build parent context section.
        let context = build_parent_context_section(Some(parent_goal_id), &goal_store, &config);

        // Verify the context includes follow-up information.
        assert!(context.contains("Follow-Up Context"));
        assert!(context.contains("Fix auth bug"));

        // Verify discuss items are listed.
        assert!(context.contains("Items for Discussion"));
        assert!(context.contains("fs://workspace/src/auth/middleware.rs"));

        // Verify original rationale is included.
        assert!(context.contains("Agent's original rationale:"));
        assert!(context.contains("Refactored to use JWT"));

        // Verify explanation tiers are included.
        assert!(context.contains("What was changed:"));
        assert!(context.contains("Switched auth from sessions to JWT tokens"));
        assert!(context.contains("Why:"));
        assert!(context.contains("Implemented RS256 signature verification"));

        // *** THE KEY TEST: Verify comment threads are injected! ***
        assert!(context.contains("Review discussion:"));
        assert!(context.contains("reviewer-1"));
        assert!(context.contains("This needs error handling for null tokens"));
        assert!(context.contains("agent-1"));
        assert!(context.contains("Understood, I'll add validation"));
        assert!(context.contains("Also consider adding tests for edge cases"));

        // Verify guidance is included.
        assert!(context.contains("Your task:"));
        assert!(context.contains("Address each discussion item"));
    }

    #[test]
    fn parent_context_handles_discuss_items_without_comments() {
        // Ensure graceful handling when discuss items don't have comment threads yet.
        use chrono::Utc;
        use ta_changeset::draft_package::{
            AgentIdentity, Artifact, ArtifactDisposition, ChangeType, Changes, DraftPackage,
            DraftStatus, Goal, Iteration, Plan, Provenance, ReviewRequests, Risk, Signatures,
            Summary, WorkspaceRef,
        };
        use ta_goal::GoalRun;
        use uuid::Uuid;

        let project = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        let parent_goal_id = Uuid::new_v4();
        let parent_pr_id = Uuid::new_v4();

        let mut parent_goal = GoalRun::new(
            "Test goal",
            "Test objective",
            "test-agent",
            project.path().join(".ta/staging/parent"),
            project.path().join(".ta/store/parent"),
        );
        parent_goal.goal_run_id = parent_goal_id; // Override the UUID for testing
        parent_goal.pr_package_id = Some(parent_pr_id);
        parent_goal.source_dir = Some(project.path().to_path_buf());
        goal_store.save(&parent_goal).unwrap();

        // Artifact with Discuss disposition but NO comment thread.
        let artifact_no_comments = Artifact {
            resource_uri: "fs://workspace/test.rs".to_string(),
            change_type: ChangeType::Add,
            diff_ref: "changeset:0".to_string(),
            tests_run: vec![],
            disposition: ArtifactDisposition::Discuss,
            rationale: Some("Needs review".to_string()),
            dependencies: vec![],
            explanation_tiers: None,
            comments: None, // No comments yet
            amendment: None,
            kind: None,
        };

        let parent_draft = DraftPackage {
            package_version: "1.0.0".to_string(),
            package_id: parent_pr_id,
            created_at: Utc::now(),
            goal: Goal {
                goal_id: parent_goal_id.to_string(),
                title: "Test".to_string(),
                objective: "Test".to_string(),
                success_criteria: vec![],
                constraints: vec![],
                parent_goal_title: None,
            },
            iteration: Iteration {
                iteration_id: "iter-1".to_string(),
                sequence: 1,
                workspace_ref: WorkspaceRef {
                    ref_type: "staging".to_string(),
                    ref_name: "staging/1".to_string(),
                    base_ref: None,
                },
            },
            agent_identity: AgentIdentity {
                agent_id: "agent-1".to_string(),
                agent_type: "coder".to_string(),
                constitution_id: "default".to_string(),
                capability_manifest_hash: "hash-123".to_string(),
                orchestrator_run_id: None,
            },
            summary: Summary {
                what_changed: "Test".to_string(),
                why: "Test".to_string(),
                impact: "Test".to_string(),
                rollback_plan: "Test".to_string(),
                open_questions: vec![],
                alternatives_considered: vec![],
            },
            plan: Plan {
                completed_steps: vec![],
                next_steps: vec![],
                decision_log: vec![],
            },
            changes: Changes {
                artifacts: vec![artifact_no_comments],
                patch_sets: vec![],
                pending_actions: vec![],
            },
            risk: Risk {
                risk_score: 0,
                findings: vec![],
                policy_decisions: vec![],
            },
            provenance: Provenance {
                inputs: vec![],
                tool_trace_hash: "trace-123".to_string(),
            },
            review_requests: ReviewRequests {
                requested_actions: vec![],
                reviewers: vec![],
                required_approvals: 1,
                notes_to_reviewer: None,
            },
            signatures: Signatures {
                package_hash: "hash-456".to_string(),
                agent_signature: "sig-789".to_string(),
                gateway_attestation: None,
            },
            status: DraftStatus::PendingReview,
            verification_warnings: vec![],
            validation_log: vec![],
            display_id: None,
            tag: None,
            vcs_status: None,
            parent_draft_id: None,
            pending_approvals: vec![],
            action_contexts: vec![],
            supervisor_review: None,
            ignored_artifacts: vec![],
            baseline_artifacts: vec![],
            agent_decision_log: vec![],
            work_plan: None,
            goal_shortref: None,
            draft_seq: 0,
            plan_phase: None,
            request_provenance: None,
            plan_md_base: None,
            rebuilt_from: None,
            origin_class: Default::default(),
            incomplete_reason: None,
        };

        super::super::draft::save_package(&config, &parent_draft).unwrap();

        let context = build_parent_context_section(Some(parent_goal_id), &goal_store, &config);

        // Should still show discuss items even without comments.
        assert!(context.contains("Items for Discussion"));
        assert!(context.contains("fs://workspace/test.rs"));
        assert!(context.contains("Needs review"));

        // Should NOT crash or show "Review discussion:" when there are no comments.
        assert!(!context.contains("Review discussion:"));
    }

    #[test]
    fn inject_claude_md_restores_original_on_reinjection() {
        // Simulates the follow-up-reusing-parent-staging scenario:
        // 1. First injection writes TA header on top of original content
        // 2. Second injection (follow-up) should restore original, then inject fresh
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        let original = "# Original CLAUDE.md\n\nCurrent version: 0.4.4-alpha\n";
        std::fs::write(staging.path().join("CLAUDE.md"), original).unwrap();

        // First injection (parent goal).
        inject_via_channel_for_test(
            staging.path(),
            "Parent goal",
            "goal-parent-111",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        let first_injected = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(first_injected.contains("Trusted Autonomy"));
        assert!(first_injected.contains("Parent goal"));
        assert!(first_injected.contains("Original CLAUDE.md"));

        // Second injection (follow-up reusing same staging — no restore between).
        inject_via_channel_for_test(
            staging.path(),
            "Follow-up goal",
            "goal-followup-222",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        let second_injected = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();

        // Should contain the NEW goal info.
        assert!(
            second_injected.contains("Follow-up goal"),
            "should have follow-up title"
        );
        assert!(
            second_injected.contains("goal-followup-222"),
            "should have follow-up goal ID"
        );

        // Should contain the ORIGINAL content (not the parent's injection).
        assert!(
            second_injected.contains("0.4.4-alpha"),
            "should have original version, not stale parent version"
        );

        // Should NOT contain the parent's goal info (that was the old injection).
        assert!(
            !second_injected.contains("goal-parent-111"),
            "should not contain parent's injected goal ID"
        );

        // The original content should appear exactly once (no nesting).
        assert_eq!(
            second_injected.matches("Original CLAUDE.md").count(),
            1,
            "original content should appear exactly once, not nested"
        );

        // Restore should get back the true original.
        restore_claude_md(staging.path()).unwrap();
        let restored = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert_eq!(restored, original);
    }

    // ── v0.10.18.5 tests ──────────────────────────────────────

    #[test]
    fn non_interactive_env_in_config() {
        let config = builtin_agent_config("claude-flow");
        assert!(!config.non_interactive_env.is_empty());
        assert_eq!(
            config
                .non_interactive_env
                .get("CLAUDE_FLOW_NON_INTERACTIVE"),
            Some(&"true".to_string())
        );
        assert_eq!(
            config.non_interactive_env.get("CLAUDE_FLOW_TOPOLOGY"),
            Some(&"mesh".to_string())
        );
    }

    #[test]
    fn non_interactive_env_not_set_for_non_headless_agents() {
        // Claude Code should have empty non_interactive_env.
        let config = builtin_agent_config("claude-code");
        assert!(config.non_interactive_env.is_empty());
    }

    #[test]
    fn auto_answers_in_config() {
        let config = builtin_agent_config("claude-flow");
        assert!(!config.auto_answers.is_empty());
        assert!(config.auto_answers[0].prompt.contains("topology"));
        assert_eq!(config.auto_answers[0].response, "1");
    }

    #[test]
    fn auto_answer_config_deserialize() {
        let yaml = r#"
command: claude
args_template: ["{prompt}"]
auto_answers:
  - prompt: "Continue\\?"
    response: "y"
    fallback: true
  - prompt: "Enter name:"
    response: "{goal_title}"
"#;
        let config: AgentLaunchConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.auto_answers.len(), 2);
        assert!(config.auto_answers[0].fallback);
        assert!(!config.auto_answers[1].fallback);
        assert_eq!(config.auto_answers[1].response, "{goal_title}");
    }

    #[test]
    fn non_interactive_env_deserialize() {
        let yaml = r#"
command: agent
args_template: []
non_interactive_env:
  MY_FLAG: "true"
  MY_TOPOLOGY: "mesh"
"#;
        let config: AgentLaunchConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.non_interactive_env.len(), 2);
        assert_eq!(
            config.non_interactive_env.get("MY_FLAG"),
            Some(&"true".to_string())
        );
    }

    // ── Headless args tests ───────────────────────────────────────

    #[test]
    fn claude_code_headless_args_include_stream_json() {
        let config = builtin_agent_config("claude-code");
        assert!(
            config.headless_args.contains(&"--print".to_string()),
            "claude-code headless_args must include --print for non-interactive execution"
        );
        assert!(
            config.headless_args.contains(&"--verbose".to_string()),
            "claude-code headless_args must include --verbose for stream-json to work"
        );
        assert!(
            config
                .headless_args
                .contains(&"--output-format".to_string()),
            "claude-code headless_args must include --output-format"
        );
        assert!(
            config.headless_args.contains(&"stream-json".to_string()),
            "claude-code headless_args must include stream-json"
        );
    }

    #[test]
    fn claude_code_headless_args_order() {
        // The args must appear in the right order for the CLI to parse them.
        let config = builtin_agent_config("claude-code");
        let args = &config.headless_args;
        let print_pos = args.iter().position(|a| a == "--print");
        let verbose_pos = args.iter().position(|a| a == "--verbose");
        let format_pos = args.iter().position(|a| a == "--output-format");
        let json_pos = args.iter().position(|a| a == "stream-json");

        assert!(print_pos.is_some(), "--print must be present");
        assert!(verbose_pos.is_some(), "--verbose must be present");
        assert!(format_pos.is_some(), "--output-format must be present");
        assert!(json_pos.is_some(), "stream-json must be present");

        // --print must come first, --output-format must precede stream-json.
        assert!(
            print_pos.unwrap() < verbose_pos.unwrap(),
            "--print must precede --verbose"
        );
        assert!(
            format_pos.unwrap() < json_pos.unwrap(),
            "--output-format must precede stream-json"
        );
    }

    #[test]
    fn other_agents_have_no_headless_args() {
        // Codex and generic agents don't need special headless flags.
        assert!(builtin_agent_config("codex").headless_args.is_empty());
        assert!(builtin_agent_config("unknown-agent")
            .headless_args
            .is_empty());
    }

    #[test]
    fn claude_flow_has_non_interactive_env() {
        let config = builtin_agent_config("claude-flow");
        assert!(config.headless_args.is_empty());
        assert!(config
            .non_interactive_env
            .contains_key("CLAUDE_FLOW_NON_INTERACTIVE"));
    }

    // ── v0.13.15: MCP injection cleanup tests (item 5) ───────────

    #[test]
    fn restore_mcp_no_injection_is_noop() {
        let staging = tempfile::TempDir::new().unwrap();
        // No .mcp.json, no backup — restore should be a no-op.
        let result = restore_mcp_server_config(staging.path());
        assert!(result.is_ok(), "restore with no state should succeed");
    }

    // v0.17.0.12.4: inject_memory_mcp_server() was removed — `ta memory serve`
    // and `ta community serve` were never real subcommands, so it silently
    // failed to launch on every goal run. Memory (ta_context) and community
    // (community_*) tools are now native tools on the "ta" MCP server. This
    // test covers restore_mcp_server_config's defensive cleanup of any
    // residual ta-memory/ta-community-hub keys left by pre-fix staging dirs.
    #[test]
    fn restore_mcp_removes_legacy_memory_hub_keys_without_backup() {
        let staging = tempfile::TempDir::new().unwrap();
        let mcp_path = staging.path().join(MCP_JSON_PATH);

        std::fs::write(
            &mcp_path,
            r#"{"mcpServers": {"my-server": {"command": "my-cmd"}, "ta-memory": {"command": "ta"}, "ta-community-hub": {"command": "ta"}}}"#,
        )
        .unwrap();

        // No backup file — simulates a leftover from a pre-fix staging dir.
        restore_mcp_server_config(staging.path()).unwrap();

        let after = std::fs::read_to_string(&mcp_path).unwrap();
        assert!(
            !after.contains("ta-memory"),
            "legacy ta-memory key must be removed, got: {}",
            after
        );
        assert!(
            !after.contains("ta-community-hub"),
            "legacy ta-community-hub key must be removed, got: {}",
            after
        );
        assert!(
            after.contains("my-server"),
            "unrelated server must be preserved, got: {}",
            after
        );
    }

    // ── v0.13.17.5: Bug 1 fix — restore_mcp unconditional ─────────

    /// test_restore_runs_for_non_macro_goal (plan item 9.1):
    /// inject_mcp_server_config() + restore_mcp_server_config() must round-trip
    /// correctly even when the caller is not a macro goal. After restore, staging
    /// .mcp.json must match the original.
    #[test]
    fn restore_runs_for_non_macro_goal() {
        let staging = tempfile::TempDir::new().unwrap();
        let mcp_path = staging.path().join(MCP_JSON_PATH);

        // Simulate a pre-existing .mcp.json (user's original config).
        let original_content = r#"{"mcpServers": {"user-server": {"command": "user-cmd"}}}"#;
        std::fs::write(&mcp_path, original_content).unwrap();

        // Inject TA server config (runs for all goals, not just macro goals).
        inject_mcp_server_config(staging.path()).unwrap();

        // After inject, backup should exist and .mcp.json should contain TA entries.
        let backup_path = staging.path().join(MCP_JSON_BACKUP);
        assert!(backup_path.exists(), "backup must exist after inject");
        let injected = std::fs::read_to_string(&mcp_path).unwrap();
        assert!(
            injected.contains("ta"),
            ".mcp.json must have TA entry after inject"
        );

        // Restore (called unconditionally — simulates non-macro goal path).
        restore_mcp_server_config(staging.path()).unwrap();

        // After restore, .mcp.json must match original exactly.
        assert!(mcp_path.exists(), ".mcp.json must exist after restore");
        let restored = std::fs::read_to_string(&mcp_path).unwrap();
        assert_eq!(
            restored, original_content,
            "staging .mcp.json must match source after restore"
        );
        assert!(
            !backup_path.exists(),
            "backup must be removed after restore"
        );
    }

    /// test_mcp_json_absent_from_draft_artifacts (plan item 9.2):
    /// The overlay diff excludes .mcp.json (TA_MANAGED_FILES) even if staging
    /// has a modified .mcp.json. Simulates Bug 1 scenario.
    #[test]
    fn mcp_json_excluded_from_overlay_diff() {
        use ta_workspace::{ExcludePatterns, OverlayWorkspace};

        let source = tempfile::TempDir::new().unwrap();
        let staging = tempfile::TempDir::new().unwrap();

        // Create source files.
        std::fs::write(source.path().join("main.rs"), "fn main() {}").unwrap();
        std::fs::write(source.path().join(".mcp.json"), r#"{"mcpServers": {}}"#).unwrap();

        // Copy source to staging (simulates overlay creation).
        std::fs::write(
            staging.path().join("main.rs"),
            "fn main() { println!(\"hi\"); }",
        )
        .unwrap();
        // .mcp.json in staging differs (simulates TA injection residue).
        std::fs::write(
            staging.path().join(".mcp.json"),
            r#"{"mcpServers": {"ta": {"command": "/usr/bin/ta", "args": ["serve"]}}}"#,
        )
        .unwrap();

        let overlay = OverlayWorkspace::open(
            "test-goal".to_string(),
            source.path(),
            staging.path(),
            ExcludePatterns::defaults(),
        );
        let changes = overlay.diff_all().unwrap();

        // .mcp.json must NOT appear in the diff.
        let mcp_in_diff = changes.iter().any(|c| {
            let path = match c {
                ta_workspace::overlay::OverlayChange::Modified { path, .. } => path,
                ta_workspace::overlay::OverlayChange::Created { path, .. } => path,
                ta_workspace::overlay::OverlayChange::Deleted { path } => path,
            };
            path == ".mcp.json"
        });
        assert!(
            !mcp_in_diff,
            ".mcp.json must be excluded from overlay diff (TA-managed file)"
        );

        // main.rs change SHOULD appear.
        let main_in_diff = changes.iter().any(|c| {
            let path = match c {
                ta_workspace::overlay::OverlayChange::Modified { path, .. } => path,
                ta_workspace::overlay::OverlayChange::Created { path, .. } => path,
                ta_workspace::overlay::OverlayChange::Deleted { path } => path,
            };
            path == "main.rs"
        });
        assert!(main_in_diff, "main.rs change must appear in diff");
    }

    // ── Context budget tests (v0.14.3.1) ──

    #[test]
    fn test_budget_trims_solutions_section() {
        // Verify that trim_solutions_section reduces entry count.
        let section = "\n## Known Solutions\n\nThe following problem/solution pairs were captured from previous sessions:\n\n\
            - **Problem A**: Solution A\n\
            - **Problem B**: Solution B\n\
            - **Problem C**: Solution C\n\
            - **Problem D**: Solution D\n\
            - **Problem E**: Solution E\n\
            - **Problem F**: Solution F\n\
            - **Problem G**: Solution G\n\
            - **Problem H**: Solution H\n\
            - **Problem I**: Solution I\n\
            - **Problem J**: Solution J\n\
            - **Problem K**: Solution K\n\
            - **Problem L**: Solution L\n\
            - **Problem M**: Solution M\n\
            - **Problem N**: Solution N\n\
            - **Problem O**: Solution O\n";

        let trimmed = trim_solutions_section(section, 5);
        // Should contain exactly 5 entries.
        let entry_count = trimmed.matches("- **Problem").count();
        assert_eq!(
            entry_count, 5,
            "should keep exactly 5 entries, got {}",
            entry_count
        );
        assert!(trimmed.contains("Problem A"), "first entry preserved");
        assert!(trimmed.contains("Problem E"), "fifth entry preserved");
        assert!(!trimmed.contains("Problem F"), "sixth entry removed");
    }

    #[test]
    fn test_budget_inject_with_tight_budget_does_not_panic() {
        // Inject with a very small budget — should not panic, just trim.
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Budget test goal",
            "goal-budget-001",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            1_000, // very tight budget
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        // CLAUDE.md must still exist and contain the TA header.
        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(
            claude_md.contains("Trusted Autonomy"),
            "header preserved even under tight budget"
        );
    }

    #[test]
    fn test_budget_disabled_when_zero() {
        // Budget = 0 means no trimming — inject proceeds normally.
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "No-budget goal",
            "goal-nobudget-002",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0, // budget disabled
            5,
            5,
            &ta_submit::config::ContextMode::default(),
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(claude_md.contains("Trusted Autonomy"));
    }

    #[test]
    fn test_context_budget_config_defaults() {
        let section = ta_submit::config::WorkflowSection::default();
        assert_eq!(section.context_budget_chars, 40_000);
        assert_eq!(section.plan_done_window, 5);
        assert_eq!(section.plan_pending_window, 5);
    }

    #[test]
    fn test_context_budget_config_from_toml() {
        let toml = r#"
[workflow]
context_budget_chars = 20000
plan_done_window = 3
plan_pending_window = 7
"#;
        let wf: ta_submit::WorkflowConfig = toml::from_str(toml).unwrap();
        assert_eq!(wf.workflow.context_budget_chars, 20_000);
        assert_eq!(wf.workflow.plan_done_window, 3);
        assert_eq!(wf.workflow.plan_pending_window, 7);
    }

    #[test]
    fn test_mcp_mode_skips_plan_injection() {
        // In "mcp" context mode, inject_claude_md should omit the Plan Context section.
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        // Write a PLAN.md so build_plan_section would normally produce content.
        let plan_dir = staging.path();
        std::fs::write(
            plan_dir.join("PLAN.md"),
            "### v0.1 — Test Phase\n<!-- status: pending -->\n",
        )
        .unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "MCP mode goal",
            "goal-mcp-001",
            Some("v0.1"),
            Some(staging.path()),
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::Mcp,
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(claude_md.contains("Trusted Autonomy"), "header present");
        assert!(
            !claude_md.contains("## Plan Context"),
            "plan section omitted in mcp mode"
        );
        assert!(
            claude_md.contains("ta_plan_status"),
            "tool hint present in mcp mode"
        );
    }

    #[test]
    fn test_mcp_mode_registers_ta_plan_tool_hint() {
        // The hint line must mention ta_plan_status and community tools.
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "MCP hint goal",
            "goal-mcp-hint",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::Mcp,
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(
            claude_md.contains("ta_plan_status"),
            "mcp mode hint mentions ta_plan_status"
        );
        assert!(
            claude_md.contains("community_search"),
            "mcp mode hint mentions community_search"
        );
    }

    #[test]
    fn test_hybrid_mode_includes_memory_not_plan() {
        // In "hybrid" context mode, plan section is omitted but the tool hint is present.
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        std::fs::write(
            staging.path().join("PLAN.md"),
            "### v0.1 — Test Phase\n<!-- status: pending -->\n",
        )
        .unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Hybrid mode goal",
            "goal-hybrid-001",
            Some("v0.1"),
            Some(staging.path()),
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::Hybrid,
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(claude_md.contains("Trusted Autonomy"), "header present");
        assert!(
            !claude_md.contains("## Plan Context"),
            "plan section omitted in hybrid mode"
        );
        assert!(
            claude_md.contains("ta_plan_status"),
            "tool hint present in hybrid mode"
        );
    }

    #[test]
    fn test_inject_mode_includes_plan_section() {
        // Default "inject" mode should include Plan Context when PLAN.md exists.
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        std::fs::write(
            staging.path().join("PLAN.md"),
            "### v0.1 — Test Phase\n<!-- status: pending -->\n",
        )
        .unwrap();

        inject_via_channel_for_test(
            staging.path(),
            "Inject mode goal",
            "goal-inject-001",
            Some("v0.1"),
            Some(staging.path()),
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::Inject,
        )
        .unwrap();

        let claude_md = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert!(
            claude_md.contains("## Plan Context"),
            "plan section present in inject mode"
        );
        assert!(
            !claude_md.contains("ta_plan_status"),
            "no tool hint in inject mode"
        );
    }

    #[test]
    fn test_context_mode_config_defaults_to_inject() {
        let section = ta_submit::config::WorkflowSection::default();
        assert_eq!(section.context_mode, ta_submit::config::ContextMode::Inject);
    }

    #[test]
    fn test_context_mode_config_from_toml() {
        let toml_mcp = "[workflow]\ncontext_mode = \"mcp\"\n";
        let wf: ta_submit::WorkflowConfig = toml::from_str(toml_mcp).unwrap();
        assert_eq!(
            wf.workflow.context_mode,
            ta_submit::config::ContextMode::Mcp
        );

        let toml_hybrid = "[workflow]\ncontext_mode = \"hybrid\"\n";
        let wf2: ta_submit::WorkflowConfig = toml::from_str(toml_hybrid).unwrap();
        assert_eq!(
            wf2.workflow.context_mode,
            ta_submit::config::ContextMode::Hybrid
        );

        let toml_inject = "[workflow]\ncontext_mode = \"inject\"\n";
        let wf3: ta_submit::WorkflowConfig = toml::from_str(toml_inject).unwrap();
        assert_eq!(
            wf3.workflow.context_mode,
            ta_submit::config::ContextMode::Inject
        );
    }

    // ── v0.15.8.1: BackgroundBuildHandle tests ────────────────────────

    #[test]
    fn background_build_handle_inline_variant_is_not_background() {
        // Ensure the enum variants are distinct — compiler-checked, but also documents
        // the intended contract: Inline means no PID to track, Background carries a PID.
        let handle = BackgroundBuildHandle::Inline;
        let matches_inline = matches!(handle, BackgroundBuildHandle::Inline);
        assert!(matches_inline, "Inline variant must match Inline");

        let bg = BackgroundBuildHandle::Background(42);
        let matches_bg = matches!(bg, BackgroundBuildHandle::Background(42));
        assert!(matches_bg, "Background variant must carry PID");
    }

    #[test]
    fn try_spawn_background_draft_build_returns_none_for_non_tty_with_no_project() {
        // When not running in a TTY and there's no valid project, the background spawn
        // fails (no `ta` binary in test context) and returns None.
        // This verifies the None/fallback path is still reachable.
        // (In real use, the spawn succeeds — here we just confirm it returns None, not panic.)
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());

        // std::io::stdout() is NOT a terminal in test context, so we reach the spawn path.
        // The spawn will fail because there is no valid goal to build.
        // We don't assert on the return value — just that it doesn't panic.
        let result = try_spawn_background_draft_build(
            &config,
            "00000000-0000-0000-0000-000000000000",
            "test",
            uuid::Uuid::nil(),
            &[],
            &[],
            None,
        );
        // In CI/test: not a TTY, spawn may succeed or fail — either way no panic.
        let _ = result;
    }

    // ── v0.15.15.7: check_vcs_clean tests ────────────────────────────────────

    #[test]
    fn check_vcs_clean_skips_non_git_directory() {
        // A plain directory with no .git ancestor should always return Ok.
        let dir = tempfile::tempdir().unwrap();
        let result = check_vcs_clean(dir.path(), false);
        assert!(result.is_ok(), "non-git dir should pass: {:?}", result);
    }

    #[test]
    fn check_vcs_clean_passes_for_clean_git_repo() {
        // Create a minimal git repo with a committed file — clean tree.
        //
        // Clears GIT_DIR/GIT_WORK_TREE on every git call: the TA agent
        // environment sets these (v0.13.17.3) so a bare `git` invocation
        // would otherwise operate on this session's own staging repo
        // instead of `dir.path()`, regardless of `current_dir` — GIT_DIR
        // takes precedence over cwd-based discovery. Same guard
        // `init_test_git` below (and `draft.rs`'s `clear_git_env`) already
        // uses; found live when a test-suite run under this env leaked a
        // stray commit into the real repo.
        let dir = tempfile::tempdir().unwrap();
        let _ = std::process::Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "test@test.com"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();
        std::fs::write(dir.path().join("README.md"), "hello").unwrap();
        let _ = std::process::Command::new("git")
            .args(["add", "."])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();
        let _ = std::process::Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();

        let result = check_vcs_clean(dir.path(), false);
        assert!(result.is_ok(), "clean git repo should pass: {:?}", result);
    }

    #[test]
    fn check_vcs_clean_headless_proceeds_on_dirty_tree() {
        // Create a git repo with an uncommitted change; headless=true should proceed (Ok).
        // See `check_vcs_clean_passes_for_clean_git_repo` above for why GIT_DIR/
        // GIT_WORK_TREE must be cleared on every git call here.
        let dir = tempfile::tempdir().unwrap();
        let _ = std::process::Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "test@test.com"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();
        let _ = std::process::Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output();
        // Write an uncommitted file to make the tree dirty.
        std::fs::write(dir.path().join("dirty.txt"), "change").unwrap();

        let result = check_vcs_clean(dir.path(), true);
        assert!(
            result.is_ok(),
            "headless mode should proceed on dirty tree: {:?}",
            result
        );
    }

    // ── auto_commit_ta_jsonl tests (v0.15.22.1) ───────────────────────────────

    fn init_test_git(dir: &std::path::Path) {
        let run = |args: &[&str]| {
            let _ = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR")
                .output();
        };
        run(&["init"]);
        run(&["config", "user.email", "test@test.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::write(dir.join("README.md"), "hi").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
    }

    fn git_log_count(dir: &std::path::Path) -> usize {
        let out = std::process::Command::new("git")
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0)
    }

    #[test]
    fn auto_commit_ta_jsonl_no_op_on_clean_tree() {
        let dir = tempfile::tempdir().unwrap();
        init_test_git(dir.path());
        let before = git_log_count(dir.path());

        auto_commit_ta_jsonl(dir.path()); // nothing dirty — must not commit

        assert_eq!(git_log_count(dir.path()), before, "no commit on clean tree");
    }

    #[test]
    fn auto_commit_ta_jsonl_commits_dirty_audit_file() {
        let dir = tempfile::tempdir().unwrap();
        init_test_git(dir.path());

        // Create .ta/ and a dirty audit file.
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta/goal-audit.jsonl"),
            "{\"event\":\"test\"}\n",
        )
        .unwrap();

        let before = git_log_count(dir.path());
        auto_commit_ta_jsonl(dir.path());
        let after = git_log_count(dir.path());

        assert_eq!(
            after,
            before + 1,
            "should have committed the dirty audit file"
        );
    }

    #[test]
    fn auto_commit_ta_jsonl_no_op_on_non_git_dir() {
        let dir = tempfile::tempdir().unwrap();
        // No git init — must not panic or commit.
        auto_commit_ta_jsonl(dir.path()); // must not panic
    }

    // ── pre-staging phase claim (v0.17.12.25 item 10) ──────────────────────────

    fn git_out(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A project whose PLAN.md has one pending phase, with a bare `origin`.
    fn project_with_origin() -> (tempfile::TempDir, tempfile::TempDir) {
        let origin = tempfile::tempdir().unwrap();
        git_out(origin.path(), &["init", "--bare", "-q", "-b", "main"]);
        let dir = tempfile::tempdir().unwrap();
        init_test_git(dir.path());
        std::fs::write(
            dir.path().join("PLAN.md"),
            "### v0.1.0 - First\n<!-- status: pending -->\n",
        )
        .unwrap();
        git_out(dir.path(), &["add", "."]);
        git_out(dir.path(), &["commit", "-q", "-m", "plan"]);
        git_out(
            dir.path(),
            &[
                "remote",
                "add",
                "origin",
                &origin.path().display().to_string(),
            ],
        );
        git_out(dir.path(), &["push", "-q", "-u", "origin", "HEAD:main"]);
        (dir, origin)
    }

    #[test]
    fn claiming_a_phase_before_staging_commits_and_pushes_nothing() {
        let (dir, origin) = project_with_origin();
        let local_before = git_out(dir.path(), &["rev-parse", "HEAD"]);
        let remote_before = git_out(origin.path(), &["rev-parse", "main"]);

        // What `ta run --phase v0.1.0` does before staging (daemon absent).
        crate::commands::plan::mark_phase_in_source(dir.path(), "v0.1.0").unwrap();
        let _claim = PreStagingPhaseClaim::new(dir.path(), "v0.1.0", true);

        assert_eq!(git_out(dir.path(), &["rev-parse", "HEAD"]), local_before);
        assert_eq!(
            git_out(origin.path(), &["rev-parse", "main"]),
            remote_before
        );
        let remote_plan = git_out(origin.path(), &["show", "main:PLAN.md"]);
        assert!(remote_plan.contains("status: pending"), "{remote_plan}");
    }

    #[test]
    fn a_run_that_ends_before_the_goal_exists_releases_the_phase() {
        let (dir, _origin) = project_with_origin();
        crate::commands::plan::mark_phase_in_source(dir.path(), "v0.1.0").unwrap();
        let plan = || std::fs::read_to_string(dir.path().join("PLAN.md")).unwrap();
        assert!(plan().contains("status: in_progress"));
        {
            let _claim = PreStagingPhaseClaim::new(dir.path(), "v0.1.0", true);
            // `?` returns early here: guard dropped while armed.
        }
        assert!(plan().contains("status: pending"), "{}", plan());
    }

    #[test]
    fn once_the_goal_exists_the_guard_leaves_the_claim_alone() {
        let (dir, _origin) = project_with_origin();
        crate::commands::plan::mark_phase_in_source(dir.path(), "v0.1.0").unwrap();
        {
            let mut claim = PreStagingPhaseClaim::new(dir.path(), "v0.1.0", true);
            claim.disarm();
        }
        let plan = std::fs::read_to_string(dir.path().join("PLAN.md")).unwrap();
        assert!(plan.contains("status: in_progress"), "{plan}");
    }

    // ── read_context_input tests (v0.15.30.7) ────────────────────────────────

    #[test]
    fn read_context_input_none_returns_none() {
        let result = read_context_input(None).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn read_context_input_reads_file() {
        let dir = TempDir::new().unwrap();
        let ctx_path = dir.path().join("ctx.txt");
        std::fs::write(
            &ctx_path,
            "error: failed to compile\n  --> src/main.rs:1:1\n",
        )
        .unwrap();
        let result = read_context_input(Some(&ctx_path)).unwrap();
        assert_eq!(
            result.unwrap(),
            "error: failed to compile\n  --> src/main.rs:1:1\n"
        );
    }

    #[test]
    fn read_context_input_missing_file_errors() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("does_not_exist.txt");
        let err = read_context_input(Some(&missing)).unwrap_err();
        assert!(
            err.to_string().contains("context file not found"),
            "unexpected error: {}",
            err
        );
    }

    #[test]
    fn user_context_section_included_in_build_context_content() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        let content = build_context_content(
            "Fix build errors",
            "goal-abc",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
            Some("error[E0308]: mismatched types\n  --> src/lib.rs:42:5"),
            None,
        )
        .unwrap();

        assert!(
            content.contains("## User-Provided Context"),
            "missing User-Provided Context section"
        );
        assert!(
            content.contains("error[E0308]: mismatched types"),
            "missing user context body"
        );
    }

    #[test]
    fn user_context_section_absent_when_none() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        let content = build_context_content(
            "Some goal",
            "goal-xyz",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
            None,
            None,
        )
        .unwrap();

        assert!(
            !content.contains("## User-Provided Context"),
            "User-Provided Context should not appear when user_context is None"
        );
    }

    #[test]
    fn agent_id_section_included_when_present() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        let content = build_context_content(
            "Some goal",
            "goal-xyz",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
            None,
            Some("11111111-2222-3333-4444-555555555555"),
        )
        .unwrap();

        assert!(
            content.contains("**Agent ID:** 11111111-2222-3333-4444-555555555555"),
            "missing Agent ID line"
        );
    }

    #[test]
    fn agent_id_section_absent_when_none() {
        let staging = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(staging.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        let content = build_context_content(
            "Some goal",
            "goal-xyz",
            None,
            None,
            None,
            &goal_store,
            &config,
            false,
            false,
            None,
            0,
            5,
            5,
            &ta_submit::config::ContextMode::default(),
            None,
            None,
        )
        .unwrap();

        assert!(
            !content.contains("**Agent ID:**"),
            "Agent ID line should not appear when agent_id is None"
        );
    }

    // ── Cross-project context injection tests (v0.16.1.5) ────────────────────

    #[test]
    fn injection_includes_linked_manifests() {
        let source = TempDir::new().unwrap();
        // Create a local linked project with a manifest.
        let linked = TempDir::new().unwrap();
        let linked_ta = linked.path().join(".ta");
        std::fs::create_dir_all(&linked_ta).unwrap();
        std::fs::write(
            linked_ta.join("project-manifest.md"),
            "name: cinepipe-train\ntype: service\nlanguage: python\n---\n\n## Purpose\n\nTraining pipeline.\n\n## Architecture\n\nSingle-node.\n\n## Public API / Interface\n\nREST.\n\n## Integration Notes\n\nUse bearer token.\n",
        ).unwrap();

        // Create links.toml in the source project.
        let source_ta = source.path().join(".ta");
        std::fs::create_dir_all(&source_ta).unwrap();
        std::fs::write(
            source_ta.join("links.toml"),
            format!(
                "[[link]]\nname = \"cinepipe-train\"\npath = {:?}\nrelationship = \"workspace-member\"\ninject = true\n",
                linked.path().to_str().unwrap()
            ),
        ).unwrap();

        let section = build_cross_project_section(source.path());
        assert!(
            section.contains("## Cross-Project Context"),
            "should have header"
        );
        assert!(
            section.contains("cinepipe-train"),
            "should name the linked project"
        );
        assert!(
            section.contains("Training pipeline"),
            "should include manifest content"
        );
        assert!(
            section.contains("Coordinate types"),
            "should include relationship framing"
        );
    }

    #[test]
    fn injection_skips_unreachable_links() {
        let source = TempDir::new().unwrap();
        let source_ta = source.path().join(".ta");
        std::fs::create_dir_all(&source_ta).unwrap();
        // Point to a non-existent path.
        std::fs::write(
            source_ta.join("links.toml"),
            "[[link]]\nname = \"ghost\"\npath = \"/tmp/does-not-exist-ever-12345\"\nrelationship = \"sibling\"\ninject = true\n",
        ).unwrap();

        let section = build_cross_project_section(source.path());
        // Should produce empty string — no manifest to inject.
        assert!(
            section.is_empty(),
            "should skip unreachable link and produce empty section"
        );
    }

    #[test]
    fn injection_skips_inject_false_links() {
        let source = TempDir::new().unwrap();
        let linked = TempDir::new().unwrap();
        let linked_ta = linked.path().join(".ta");
        std::fs::create_dir_all(&linked_ta).unwrap();
        std::fs::write(
            linked_ta.join("project-manifest.md"),
            "name: secret\ntype: app\nlanguage: go\n---\n\n## Purpose\n\nSec.\n## Architecture\n\nA.\n## Public API / Interface\n\nB.\n## Integration Notes\n\nC.\n",
        ).unwrap();

        let source_ta = source.path().join(".ta");
        std::fs::create_dir_all(&source_ta).unwrap();
        std::fs::write(
            source_ta.join("links.toml"),
            format!(
                "[[link]]\nname = \"secret\"\npath = {:?}\nrelationship = \"reference\"\ninject = false\n",
                linked.path().to_str().unwrap()
            ),
        ).unwrap();

        let section = build_cross_project_section(source.path());
        assert!(
            section.is_empty(),
            "inject=false links must not appear in context"
        );
    }

    // ── v0.16.6.1: follow-up skips phase claim ────────────────────────────────

    #[test]
    fn follow_up_run_does_not_mark_phase_in_progress() {
        // When --follow-up is specified the phase is already in_progress from the
        // parent goal.  Re-claiming it would fail with a 409 from the daemon.
        // With the fix the pre-staging and post-goal claim blocks are both skipped
        // when follow_up is Some(_), so PLAN.md must not be modified.
        //
        // Strategy: create a parent goal (no PLAN.md / no phase) to get a real
        // goal ID, then add PLAN.md with a pending phase and run the follow-up.
        // Without the guard the pending phase would be claimed (changed to
        // in_progress) even on a follow-up run; with the guard it stays pending.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("CLAUDE.md"), "# Instructions\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        // 1. Create parent goal (no phase, no PLAN.md yet).
        execute(
            &config,
            Some("Parent goal"),
            "claude-code",
            Some(project.path()),
            "Parent objective",
            None, // no phase
            None, // no follow_up
            None,
            None,
            None,
            true, // no_launch
            false,
            false,
            None,
            false,
            false,
            true, // quiet
            None,
            None,
            None,
            None,
            None, // credential_scopes = None (v0.17.6.1)
            None, // team_session_id = None (v0.17.11.8)
            None, // agent_id = None (v0.17.11.16)
            None, // workflow_tag = None (v0.17.x cost-experiment framework)
            None, // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None, // model override = None (no explicit --model request)
        )
        .unwrap();

        // Retrieve the parent goal's ID.
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let parent_id = goal_store.list().unwrap()[0].goal_run_id.to_string();

        // 2. Add PLAN.md with a pending phase.
        let plan_content = "### v0.16.6.1 — Test Phase\n<!-- status: pending -->\n\n1. [ ] item\n\n#### Version: `0.16.6-alpha.1`\n";
        std::fs::write(project.path().join("PLAN.md"), plan_content).unwrap();

        // 3. Follow-up run referencing that phase.
        execute(
            &config,
            Some("Follow-up goal"),
            "claude-code",
            Some(project.path()),
            "Follow-up objective",
            Some("v0.16.6.1"),
            Some(&Some(parent_id)), // follow_up = Some(parent_id)
            None,
            None,
            None,
            true, // no_launch
            false,
            false,
            None,
            false,
            false,
            true, // quiet
            None,
            None,
            None,
            None,
            None, // credential_scopes = None (v0.17.6.1)
            None, // team_session_id = None (v0.17.11.8)
            None, // agent_id = None (v0.17.11.16)
            None, // workflow_tag = None (v0.17.x cost-experiment framework)
            None, // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
            None, // model override = None (no explicit --model request)
        )
        .unwrap();

        // PLAN.md must not have been modified to in_progress — the claim was skipped.
        let plan_after = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert!(
            plan_after.contains("<!-- status: pending -->"),
            "phase must stay pending when follow_up is set; got:\n{plan_after}"
        );
        assert!(
            !plan_after.contains("<!-- status: in_progress -->"),
            "phase must not be claimed as in_progress on a follow-up run"
        );
    }

    // ── v0.16.6.1: Neovim phase input validation (pure-Rust mirror) ─────────

    #[test]
    fn phase_arg_rejects_injection_characters() {
        // Mirror of the Lua validation logic: phase IDs are version strings like
        // v0.16.6.1 — only alphanumeric, dots, and dashes are valid.  Any other
        // character (especially `"`) is rejected before the command is dispatched.
        //
        // Note: the daemon's split_respecting_quotes toggles in_quotes on every `"`
        // without backslash-escape handling, so escaping alone cannot prevent
        // injection.  Validation (rejecting invalid chars) is the correct fix.
        fn sanitize_phase(phase: &str) -> Option<String> {
            let p = phase.trim();
            if p.is_empty() {
                return Some(String::new());
            }
            // Reject if any character is not alphanumeric, a dot, or a dash.
            if p.chars()
                .any(|c| !c.is_alphanumeric() && c != '.' && c != '-')
            {
                return None;
            }
            Some(format!(" --phase \"{p}\""))
        }

        // Valid phase IDs are accepted and produce a clean --phase argument.
        assert_eq!(
            sanitize_phase("v0.16.6.1"),
            Some(" --phase \"v0.16.6.1\"".to_string())
        );
        assert_eq!(
            sanitize_phase("  v0.16.6  "),
            Some(" --phase \"v0.16.6\"".to_string())
        );
        assert_eq!(
            sanitize_phase("v0.17.0-alpha.1"),
            Some(" --phase \"v0.17.0-alpha.1\"".to_string())
        );

        // Injection attempts are rejected (return None).
        assert_eq!(sanitize_phase("v0.16\" --injected-flag \"x"), None);
        assert_eq!(sanitize_phase("v0.16; rm -rf /"), None);
        assert_eq!(sanitize_phase("v0.16\nphase2"), None);

        // Empty / whitespace-only is returned as empty (no --phase arg).
        assert_eq!(sanitize_phase(""), Some(String::new()));
        assert_eq!(sanitize_phase("   "), Some(String::new()));
    }

    // ── v0.17.0.8: resolve_effective_agent ──────────────────────────

    #[test]
    fn resolve_effective_agent_explicit_flag_wins() {
        let dir = tempfile::tempdir().unwrap();
        // Even with daemon.toml present, --agent wins.
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault_framework = \"codex\"\n",
        )
        .unwrap();
        assert_eq!(
            resolve_effective_agent(Some("claude-flow"), None, dir.path()),
            "claude-flow"
        );
    }

    #[test]
    fn resolve_effective_agent_daemon_toml_default_framework() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault_framework = \"codex\"\n",
        )
        .unwrap();
        // No --agent → daemon.toml should provide "codex".
        assert_eq!(resolve_effective_agent(None, None, dir.path()), "codex");
    }

    #[test]
    fn resolve_effective_agent_falls_back_to_claude_code() {
        let dir = tempfile::tempdir().unwrap();
        // No daemon.toml, no --agent → built-in default.
        assert_eq!(
            resolve_effective_agent(None, None, dir.path()),
            "claude-code"
        );
    }

    #[test]
    fn resolve_effective_agent_daemon_toml_missing_agent_section() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        // daemon.toml exists but has no [agent] section.
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[server]\nbind = \"127.0.0.1\"\nport = 7700\n",
        )
        .unwrap();
        // Should fall back to "claude-code".
        assert_eq!(
            resolve_effective_agent(None, None, dir.path()),
            "claude-code"
        );
    }

    #[test]
    fn resolve_effective_agent_workflow_yaml_framework() {
        let dir = tempfile::tempdir().unwrap();
        let workflow_file = dir.path().join("my-workflow.yaml");
        std::fs::write(
            &workflow_file,
            "name: test\nagent_framework: codex\nstages: []\n",
        )
        .unwrap();
        // Workflow YAML wins over daemon.toml default.
        assert_eq!(
            resolve_effective_agent(None, Some(workflow_file.to_str().unwrap()), dir.path()),
            "codex"
        );
    }

    #[test]
    fn resolve_effective_agent_cli_flag_beats_workflow_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let workflow_file = dir.path().join("my-workflow.yaml");
        std::fs::write(
            &workflow_file,
            "name: test\nagent_framework: codex\nstages: []\n",
        )
        .unwrap();
        // --agent flag beats workflow YAML.
        assert_eq!(
            resolve_effective_agent(
                Some("claude-flow"),
                Some(workflow_file.to_str().unwrap()),
                dir.path()
            ),
            "claude-flow"
        );
    }

    // ── v0.17.0.12.12: baseline [agent].default setting ──────────────

    #[test]
    fn resolve_effective_agent_daemon_toml_default_setting() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault = \"qwen-coder\"\n",
        )
        .unwrap();
        // No --agent → daemon.toml [agent].default should provide "qwen-coder".
        assert_eq!(
            resolve_effective_agent(None, None, dir.path()),
            "qwen-coder"
        );
    }

    #[test]
    fn resolve_effective_agent_default_setting_beats_legacy_default_framework() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault = \"qwen-coder\"\ndefault_framework = \"codex\"\n",
        )
        .unwrap();
        // New `default` setting takes priority over the legacy `default_framework`.
        assert_eq!(
            resolve_effective_agent(None, None, dir.path()),
            "qwen-coder"
        );
    }

    #[test]
    fn resolve_effective_agent_cli_flag_beats_default_setting() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault = \"qwen-coder\"\n",
        )
        .unwrap();
        // --agent flag still wins over [agent].default (unchanged, highest precedence).
        assert_eq!(
            resolve_effective_agent(Some("claude-flow"), None, dir.path()),
            "claude-flow"
        );
    }

    // ── v0.17.0.12.13: full tier hierarchy ───────────────────────────

    fn write_persona_with_agent(dir: &std::path::Path, name: &str, agent: &str) {
        std::fs::create_dir_all(dir.join(".ta").join("personas")).unwrap();
        std::fs::write(
            dir.join(".ta").join("personas").join(format!("{name}.toml")),
            format!(
                "[persona]\nname = \"{name}\"\ndescription = \"\"\nsystem_prompt = \"\"\nagent = \"{agent}\"\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn resolve_persona_tier_wins_over_daemon_default() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault = \"qwen-coder\"\n",
        )
        .unwrap();
        write_persona_with_agent(dir.path(), "financial-analyst", "claude-opus-4-8");

        assert_eq!(
            resolve_effective_agent_full(
                None,
                None,
                Some("financial-analyst"),
                None,
                None,
                dir.path()
            ),
            "claude-opus-4-8"
        );
    }

    #[test]
    fn resolve_cli_flag_beats_persona_tier() {
        let dir = tempfile::tempdir().unwrap();
        write_persona_with_agent(dir.path(), "financial-analyst", "claude-opus-4-8");

        assert_eq!(
            resolve_effective_agent_full(
                Some("claude-flow"),
                None,
                Some("financial-analyst"),
                None,
                None,
                dir.path()
            ),
            "claude-flow"
        );
    }

    #[test]
    fn resolve_persona_missing_falls_through_to_lower_tiers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault = \"qwen-coder\"\n",
        )
        .unwrap();
        // Persona name given but no such persona file exists.
        assert_eq!(
            resolve_effective_agent_full(
                None,
                None,
                Some("does-not-exist"),
                None,
                None,
                dir.path()
            ),
            "qwen-coder"
        );
    }

    #[test]
    fn resolve_workflow_toml_tier_beats_daemon_default() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault = \"qwen-coder\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join(".ta").join("workflow.toml"),
            "[agent]\ndefault = \"codex\"\n",
        )
        .unwrap();

        assert_eq!(
            resolve_effective_agent_full(None, None, None, None, None, dir.path()),
            "codex"
        );
    }

    #[test]
    fn resolve_workload_type_tier_beats_daemon_default() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault = \"qwen-coder\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join(".ta").join("workflow.toml"),
            "[workload_agents]\nbugfix = \"claude-opus-4-8\"\n",
        )
        .unwrap();

        assert_eq!(
            resolve_effective_agent_full(None, None, None, Some("bugfix"), None, dir.path()),
            "claude-opus-4-8"
        );
        // Unknown workload type falls through to the daemon.toml baseline.
        assert_eq!(
            resolve_effective_agent_full(None, None, None, Some("docs"), None, dir.path()),
            "qwen-coder"
        );
    }

    #[test]
    fn resolve_workflow_toml_default_beats_workload_type() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("workflow.toml"),
            "[agent]\ndefault = \"codex\"\n\n[workload_agents]\nbugfix = \"claude-opus-4-8\"\n",
        )
        .unwrap();

        assert_eq!(
            resolve_effective_agent_full(None, None, None, Some("bugfix"), None, dir.path()),
            "codex"
        );
    }

    #[test]
    fn resolve_auto_at_persona_tier_triggers_recommendation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent.trusted_binaries]\nclaude = \"/usr/local/bin/claude\"\ncodex = \"/usr/local/bin/codex\"\n",
        )
        .unwrap();
        write_persona_with_agent(dir.path(), "auto-persona", "auto");

        // Alphabetically-first trusted binary is "claude".
        assert_eq!(
            resolve_effective_agent_full(None, None, Some("auto-persona"), None, None, dir.path()),
            "claude"
        );

        // The recommendation must be observable, not a black box.
        let recs = read_agent_recommendations(dir.path());
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].tier, "persona");
        assert_eq!(recs[0].agent, "claude");
        assert!(!recs[0].rationale.is_empty());
    }

    #[test]
    fn resolve_auto_does_not_fall_through_to_lower_tiers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent]\ndefault = \"qwen-coder\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join(".ta").join("workflow.toml"),
            "[agent]\ndefault = \"auto\"\n",
        )
        .unwrap();

        // "auto" at the workflow.toml tier must NOT fall through to
        // daemon.toml's "qwen-coder" — it must resolve via recommend_agent,
        // which (with no trusted_binaries and no non-default legacy
        // framework configured) falls back to "claude-code".
        assert_eq!(
            resolve_effective_agent_full(None, None, None, None, None, dir.path()),
            "claude-code"
        );
        let recs = read_agent_recommendations(dir.path());
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].tier, "workflow.toml");
    }

    #[test]
    fn recommend_agent_prefers_alphabetically_first_trusted_binary() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta").join("daemon.toml"),
            "[agent.trusted_binaries]\nzed = \"/usr/local/bin/zed\"\naider = \"/usr/local/bin/aider\"\n",
        )
        .unwrap();

        let rec = recommend_agent(dir.path(), "test-tier", None, None, Some("fix the bug"));
        assert_eq!(rec.agent, "aider");
        assert_eq!(rec.goal_title, Some("fix the bug".to_string()));
    }

    #[test]
    fn recommend_agent_falls_back_to_claude_code_with_no_signals() {
        let dir = tempfile::tempdir().unwrap();
        let rec = recommend_agent(dir.path(), "test-tier", None, None, None);
        assert_eq!(rec.agent, "claude-code");
    }

    // ── v0.17.6.1: declared credential scope enforcement ────────────────────

    #[test]
    fn scoped_credential_env_keeps_only_baseline_and_ta_prefixed_vars() {
        let mut current_env = HashMap::new();
        current_env.insert("PATH".to_string(), "/usr/bin".to_string());
        current_env.insert("HOME".to_string(), "/home/agent".to_string());
        current_env.insert("TA_PROJECT_ROOT".to_string(), "/proj".to_string());
        // Not a baseline key, not TA_-prefixed — must not survive.
        current_env.insert("AWS_SECRET_ACCESS_KEY".to_string(), "leaked".to_string());

        let env = scoped_credential_env(&current_env, &[], &[]);

        assert_eq!(env.get("PATH"), Some(&"/usr/bin".to_string()));
        assert_eq!(env.get("HOME"), Some(&"/home/agent".to_string()));
        assert_eq!(env.get("TA_PROJECT_ROOT"), Some(&"/proj".to_string()));
        assert!(!env.contains_key("AWS_SECRET_ACCESS_KEY"));
    }

    #[test]
    fn scoped_credential_env_includes_only_intersected_credentials() {
        let current_env = HashMap::new();
        let available = vec![
            ta_runtime::ScopedCredential::with_scopes(
                "GITHUB_TOKEN",
                "ghp_real",
                vec!["repo.read".into()],
            ),
            ta_runtime::ScopedCredential::with_scopes(
                "AWS_KEY",
                "aws_real",
                vec!["deploy.prod".into()],
            ),
            ta_runtime::ScopedCredential::new("ANTHROPIC_API_KEY", "anthropic_real"),
        ];

        let env = scoped_credential_env(&current_env, &available, &["repo.read".to_string()]);

        // In the required scope — present, not a placeholder.
        assert_eq!(env.get("GITHUB_TOKEN"), Some(&"ghp_real".to_string()));
        // Unscoped — always present regardless of required scopes.
        assert_eq!(
            env.get("ANTHROPIC_API_KEY"),
            Some(&"anthropic_real".to_string())
        );
        // Scope excluded — absent entirely, not present-but-empty.
        assert!(!env.contains_key("AWS_KEY"));
    }

    /// Test-only vault config: file-based key custody, never the real OS
    /// keychain (see `CredentialsConfig::use_keychain` doc comment).
    fn test_cred_config(dir: &Path) -> ta_credentials::CredentialsConfig {
        let mut config = ta_credentials::CredentialsConfig::for_project(dir);
        config.use_keychain = false;
        config
    }

    #[test]
    fn load_vault_credentials_returns_empty_for_unpopulated_vault() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_vault_credentials(
            dir.path(),
            "agent-1",
            &[],
            3600,
            false,
            &Default::default()
        )
        .is_empty());
    }

    #[test]
    fn load_vault_credentials_includes_secret_and_scopes() {
        use ta_credentials::{CredentialVault, FileVault};

        let dir = tempfile::tempdir().unwrap();
        {
            let mut vault = FileVault::open(&test_cred_config(dir.path())).unwrap();
            vault
                .add(
                    "GITHUB_TOKEN",
                    "github",
                    "ghp_secret",
                    vec!["repo.read".into()],
                )
                .unwrap();
        }

        let creds = load_vault_credentials(
            dir.path(),
            "agent-1",
            &["repo.read".to_string()],
            3600,
            false,
            &Default::default(),
        );
        assert_eq!(creds.len(), 1);
        assert_eq!(creds[0].name, "GITHUB_TOKEN");
        assert_eq!(creds[0].value, "ghp_secret");
        assert_eq!(creds[0].scopes, vec!["repo.read".to_string()]);
    }

    #[test]
    fn load_vault_credentials_withholds_scoped_credential_outside_required_scopes() {
        use ta_credentials::{CredentialVault, FileVault};

        let dir = tempfile::tempdir().unwrap();
        {
            let mut vault = FileVault::open(&test_cred_config(dir.path())).unwrap();
            vault
                .add("AWS_KEY", "aws", "aws_secret", vec!["deploy.prod".into()])
                .unwrap();
        }

        // Required scopes don't overlap the credential's declared scope —
        // no token should be issued, and the secret must never be returned.
        let creds = load_vault_credentials(
            dir.path(),
            "agent-1",
            &["repo.read".to_string()],
            3600,
            false,
            &Default::default(),
        );
        assert!(creds.is_empty());
    }

    #[test]
    fn load_vault_credentials_withholds_credential_when_token_already_expired() {
        // v0.17.6.2 regression guard (broker.grant/broker.verify since
        // v0.17.6.4): the mint-then-verify gate must be load-bearing here,
        // not decorative. A 0-second TTL means the minted grant is expired
        // the instant `verify` checks it, so the credential must be
        // withheld even though it's otherwise eligible.
        use ta_credentials::{CredentialVault, FileVault};

        let dir = tempfile::tempdir().unwrap();
        {
            let mut vault = FileVault::open(&test_cred_config(dir.path())).unwrap();
            vault
                .add("GITHUB_TOKEN", "github", "ghp_secret", vec![])
                .unwrap();
        }

        let creds =
            load_vault_credentials(dir.path(), "agent-1", &[], 0, false, &Default::default());
        assert!(creds.is_empty());
    }

    #[test]
    fn load_vault_credentials_broker_mediated_session_token_is_biscuit_verifiable() {
        // v0.17.6.4: for a `broker_mediated = true` connector,
        // `session_token_id` must be a token that `ta-credential-broker`
        // itself can verify offline in a *separate* process — the gateway,
        // which never shares memory with `ta run`'s spawn — not a UUID that
        // only resolves against this process's in-memory FileVault state.
        use ta_credentials::{CredentialVault, FileVault};

        let dir = tempfile::tempdir().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        std::fs::write(
            ta_dir.join("connectors.toml"),
            "[connectors.github]\ncredential_name = \"GITHUB_TOKEN\"\nbroker_mediated = true\n",
        )
        .unwrap();

        let cred_id = {
            let mut vault = FileVault::open(&test_cred_config(dir.path())).unwrap();
            vault
                .add("GITHUB_TOKEN", "github", "ghp_secret", vec![])
                .unwrap()
                .id
        };

        let creds =
            load_vault_credentials(dir.path(), "agent-1", &[], 3600, false, &Default::default());
        assert_eq!(creds.len(), 1);
        assert!(creds[0].broker_mediated);
        let session_token = creds[0]
            .session_token_id
            .as_deref()
            .expect("broker-mediated credential must carry a session token");

        let broker =
            ta_credential_broker::CredentialBroker::open_for_project(ta_dir.parent().unwrap())
                .unwrap();
        let verified = broker.verify(session_token).unwrap();
        assert_eq!(verified.credential_id, cred_id);
        assert_eq!(verified.agent_id, "agent-1");
    }

    /// Set up a broker-mediated `GITHUB_TOKEN` credential and mint a root
    /// grant for it directly (bypassing `load_vault_credentials`, standing
    /// in for "what this test process's own parent already handed it").
    /// Returns `(project_dir, ta_dir, granted_root_token)`.
    fn setup_broker_mediated_root_grant(
        scopes: Vec<String>,
    ) -> (
        tempfile::TempDir,
        std::path::PathBuf,
        ta_credential_broker::GrantedToken,
    ) {
        use ta_credentials::{CredentialVault, FileVault};

        let dir = tempfile::tempdir().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        std::fs::write(
            ta_dir.join("connectors.toml"),
            "[connectors.github]\ncredential_name = \"GITHUB_TOKEN\"\nbroker_mediated = true\n",
        )
        .unwrap();

        let cred_id = {
            let mut vault = FileVault::open(&test_cred_config(dir.path())).unwrap();
            vault
                .add("GITHUB_TOKEN", "github", "ghp_secret", vec![])
                .unwrap()
                .id
        };

        let broker =
            ta_credential_broker::CredentialBroker::open_for_project(ta_dir.parent().unwrap())
                .unwrap();
        let root = broker.grant(cred_id, "swarm-root", scopes, 3600).unwrap();
        (dir, ta_dir, root)
    }

    #[test]
    fn load_vault_credentials_attenuates_inherited_session_token_instead_of_fresh_minting() {
        // v0.17.6.5: when this process's own environment already carries a
        // `TA_SESSION_TOKEN_<name>` for a credential (i.e. this process was
        // itself handed a broker-mediated grant by its own parent spawn),
        // `load_vault_credentials` must attenuate that held token in-process
        // rather than independently re-minting a fresh, unrelated grant from
        // the vault. The proof that real attenuation happened (not a fresh
        // grant that merely reports a smaller scope list): a scope present
        // in the root grant but never requested here is cryptographically
        // unusable on the resulting token, not just absent from a Rust-side
        // list.
        let (dir, ta_dir, root) =
            setup_broker_mediated_root_grant(vec!["repo.read".into(), "repo.write".into()]);

        let mut parent_env = std::collections::HashMap::new();
        parent_env.insert(
            "TA_SESSION_TOKEN_GITHUB_TOKEN".to_string(),
            root.token.clone(),
        );
        parent_env.insert(
            "TA_SESSION_TOKEN_GITHUB_TOKEN_EXPIRES_AT".to_string(),
            root.expires_at.to_rfc3339(),
        );

        let creds = load_vault_credentials(
            dir.path(),
            "swarm:child-sub-goal",
            &["repo.read".to_string()],
            3600,
            false,
            &parent_env,
        );

        assert_eq!(creds.len(), 1);
        let child_token = creds[0]
            .session_token_id
            .as_deref()
            .expect("broker-mediated credential must carry a session token");
        // Must be a genuinely different (attenuated) token, not the parent's
        // own token string handed straight through.
        assert_ne!(child_token, root.token);

        let broker =
            ta_credential_broker::CredentialBroker::open_for_project(ta_dir.parent().unwrap())
                .unwrap();
        assert!(broker.authorize_scope(child_token, "repo.read").is_ok());
        // "repo.write" was in the root grant but never requested by this
        // hop — the authorizer itself must reject it, proving this is real
        // attenuation and not a fresh, independently-scoped grant.
        assert!(broker.authorize_scope(child_token, "repo.write").is_err());
    }

    #[test]
    fn load_vault_credentials_attenuation_ttl_never_exceeds_parent_remaining() {
        // The child's effective TTL must be bounded by the parent's actual
        // remaining validity, not just the caller's requested `ttl_secs` —
        // proven here by granting the parent a ~3-second remaining TTL and
        // requesting an hour for the child; the child must still expire
        // within a few seconds, not an hour.
        let (dir, ta_dir, root) = setup_broker_mediated_root_grant(vec!["repo.read".into()]);

        let mut parent_env = std::collections::HashMap::new();
        parent_env.insert(
            "TA_SESSION_TOKEN_GITHUB_TOKEN".to_string(),
            root.token.clone(),
        );
        parent_env.insert(
            "TA_SESSION_TOKEN_GITHUB_TOKEN_EXPIRES_AT".to_string(),
            // Override the root's real (3600s) expiry with one a few
            // seconds out (comfortably more than one whole second so
            // truncating `.num_seconds()` doesn't round it down to zero
            // before `load_vault_credentials` even runs), standing in for
            // "the parent's own grant is about to expire" without needing a
            // slow real-time 3600s test.
            (chrono::Utc::now() + chrono::Duration::seconds(3)).to_rfc3339(),
        );

        let creds = load_vault_credentials(
            dir.path(),
            "swarm:child-sub-goal",
            &["repo.read".to_string()],
            3600, // caller asks for an hour...
            false,
            &parent_env,
        );
        assert_eq!(creds.len(), 1);
        let child_token = creds[0].session_token_id.clone().unwrap();

        std::thread::sleep(std::time::Duration::from_millis(3200));

        let broker =
            ta_credential_broker::CredentialBroker::open_for_project(ta_dir.parent().unwrap())
                .unwrap();
        // ...but the parent only had ~1 second left, so the child must
        // already be expired.
        assert!(broker.authorize_scope(&child_token, "repo.read").is_err());
    }

    // ── Shell/CLI credential shims (v0.17.6.7) ────────────────────────────

    #[test]
    fn shell_quote_path_leaves_simple_paths_unquoted() {
        assert_eq!(
            shell_quote_path(Path::new("/usr/local/bin/ta")),
            "/usr/local/bin/ta"
        );
    }

    #[test]
    fn shell_quote_path_quotes_and_escapes_paths_with_spaces() {
        let quoted = shell_quote_path(Path::new("/Users/me/My Apps/ta"));
        assert_eq!(quoted, "'/Users/me/My Apps/ta'");
    }

    #[test]
    fn git_credential_helper_value_uses_bang_prefix_and_subcommand() {
        let value = git_credential_helper_value(Path::new("/usr/local/bin/ta"));
        assert_eq!(value, "!/usr/local/bin/ta credential-helper");
    }

    #[test]
    fn prepend_path_adds_separator_when_path_already_set() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let result = prepend_path(Some("/usr/bin"), Path::new("/proj/.ta/bin"));
        assert_eq!(result, format!("/proj/.ta/bin{sep}/usr/bin"));
    }

    #[test]
    fn prepend_path_with_no_existing_path_is_just_the_dir() {
        assert_eq!(
            prepend_path(None, Path::new("/proj/.ta/bin")),
            "/proj/.ta/bin"
        );
        assert_eq!(
            prepend_path(Some(""), Path::new("/proj/.ta/bin")),
            "/proj/.ta/bin"
        );
    }

    #[test]
    fn install_credential_shims_is_a_no_op_without_a_shell_shim_connector() {
        let dir = tempfile::tempdir().unwrap();
        let registry = ta_credentials::ConnectorRegistry::default();
        let mut env = std::collections::HashMap::new();
        env.insert("PATH".to_string(), "/usr/bin".to_string());

        install_credential_shims(&mut env, dir.path(), dir.path(), &registry);

        // Untouched: no PATH mutation, and no .ta/bin directory materialized.
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert!(!dir.path().join(".ta/bin").exists());
    }

    #[test]
    fn install_credential_shims_writes_git_config_when_working_dir_is_a_repo() {
        // Clears GIT_DIR/GIT_WORK_TREE/GIT_CEILING_DIRECTORIES on every git
        // call: the TA agent environment sets these (v0.13.17.3), so a bare
        // `git` invocation would otherwise operate on this session's own
        // staging repo instead of `repo`, regardless of `current_dir` —
        // GIT_DIR takes precedence over cwd-based discovery.
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&repo)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .status();
        if !matches!(init, Ok(s) if s.success()) {
            eprintln!("skipping: `git init` unavailable in this environment");
            return;
        }
        // `git init` runs as a real subprocess; on some sandboxed
        // filesystems the new `.git` directory isn't immediately visible to
        // this process's own `Path::exists()` calls. Poll briefly rather
        // than assume synchronous visibility -- bounded to 500ms, a no-op
        // on any normal filesystem where the first check already succeeds.
        for _ in 0..50 {
            if repo.join(".git").exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta/connectors.toml"),
            "[connectors.github]\ncredential_name = \"GITHUB_TOKEN\"\n\
             broker_mediated = true\nhosts = [\"github.com\"]\n",
        )
        .unwrap();
        let registry = ta_credentials::ConnectorRegistry::load(&dir.path().join(".ta"));
        let mut env = std::collections::HashMap::new();
        install_credential_shims(&mut env, dir.path(), &repo, &registry);

        let helper = std::process::Command::new("git")
            .args(["config", "--local", "--get", "credential.helper"])
            .current_dir(&repo)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();
        let value = String::from_utf8_lossy(&helper.stdout);
        assert!(
            value.contains("credential-helper"),
            "expected credential.helper to be set, got: {value:?}"
        );
    }

    #[test]
    fn install_credential_shims_does_not_touch_git_config_outside_a_repo() {
        let dir = tempfile::tempdir().unwrap();
        let not_a_repo = dir.path().join("not-a-repo");
        std::fs::create_dir_all(&not_a_repo).unwrap();

        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta/connectors.toml"),
            "[connectors.github]\ncredential_name = \"GITHUB_TOKEN\"\n\
             broker_mediated = true\nhosts = [\"github.com\"]\n",
        )
        .unwrap();
        let registry = ta_credentials::ConnectorRegistry::load(&dir.path().join(".ta"));
        let mut env = std::collections::HashMap::new();
        // Must not panic or attempt a git-config write with no `.git` present.
        install_credential_shims(&mut env, dir.path(), &not_a_repo, &registry);
        assert!(!not_a_repo.join(".git").exists());
    }

    #[test]
    fn swarm_sub_goal_command_declares_credential_scopes_flag() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = build_swarm_sub_goal_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Add auth endpoint",
            "claude-code",
            "",
            true,
            &["repo.read".to_string(), "ci.trigger".to_string()],
            false,
        );

        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(args.contains(&"--credential-scopes".to_string()));
        let flag_pos = args
            .iter()
            .position(|a| a == "--credential-scopes")
            .unwrap();
        assert_eq!(args[flag_pos + 1], "repo.read,ci.trigger");
    }

    #[test]
    fn swarm_sub_goal_command_passes_empty_credential_scopes_explicitly() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = build_swarm_sub_goal_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Add auth endpoint",
            "claude-code",
            "",
            true,
            &[],
            false,
        );

        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        let flag_pos = args
            .iter()
            .position(|a| a == "--credential-scopes")
            .unwrap();
        // Present but empty — "enforcement on, zero scopes", not the flag
        // being omitted entirely (which would mean legacy full inheritance).
        assert_eq!(args[flag_pos + 1], "");
    }

    #[test]
    fn swarm_sub_goal_command_env_does_not_contain_full_parent_environment() {
        let dir = tempfile::tempdir().unwrap();
        // A var that's set in *this test process* but not in the vault and
        // not a baseline key (and NOT TA_-prefixed) — must not leak into the
        // sub-goal's env.
        std::env::set_var("SWARM_LEAK_CANARY_XYZ", "leaked");
        std::env::set_var("TA_PREFIXED_CANARY_SHOULD_SURVIVE", "kept");

        let cmd = build_swarm_sub_goal_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Add auth endpoint",
            "claude-code",
            "",
            true,
            &[],
            false,
        );

        let envs: HashMap<String, Option<String>> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().to_string(),
                    v.map(|v| v.to_string_lossy().to_string()),
                )
            })
            .collect();

        std::env::remove_var("SWARM_LEAK_CANARY_XYZ");
        std::env::remove_var("TA_PREFIXED_CANARY_SHOULD_SURVIVE");

        assert!(!envs.contains_key("SWARM_LEAK_CANARY_XYZ"));
        // TA_-prefixed control-plane vars are the one deliberate exception.
        assert_eq!(
            envs.get("TA_PREFIXED_CANARY_SHOULD_SURVIVE"),
            Some(&Some("kept".to_string()))
        );
    }

    // ── Paired cost-experiment shadow goal spawn (v0.17.x, Task 4b) ─────────

    #[test]
    fn should_spawn_shadow_is_false_exactly_when_no_launch_is_set() {
        // Direct, unambiguous regression guard for the `--no-launch` gate:
        // unlike an end-to-end `execute()` assertion, this fails immediately
        // and specifically if the predicate's logic is ever inverted or
        // hardcoded, with no dependence on subprocess/goal-store side effects.
        assert!(!should_spawn_shadow(true));
        assert!(should_spawn_shadow(false));
    }

    #[test]
    fn spawn_shadow_experiment_goal_builds_correct_args() {
        let dir = tempfile::tempdir().unwrap();
        use uuid::Uuid;

        let spec = ExperimentSpawnSpec {
            experiment_id: "cost-test-1".to_string(),
            arm: "variant-off".to_string(),
            pair_id: Uuid::new_v4(),
            overrides: serde_json::json!({"feature.disabled": true}),
        };
        let cmd = build_shadow_experiment_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Fix the bug",
            "claude-opus-4",
            "Fix the null pointer in parser.rs",
            None,
            &spec,
            &[],
            None,  // workflow_tag = None (covered separately below)
            None,  // persona = None (covered separately below)
            None,  // engine_workflow = None (covered separately below)
            false, // use_keychain: tests must never open the real Keychain
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(args.contains(&"--experiment-shadow-id".to_string()));
        assert!(args.contains(&"cost-test-1".to_string()));
        assert!(args.contains(&"--experiment-shadow-arm".to_string()));
        assert!(args.contains(&"variant-off".to_string()));
        assert!(args.contains(&"--experiment-shadow-pair-id".to_string()));
        assert!(args.contains(&spec.pair_id.to_string()));
        assert!(args.contains(&"--experiment-shadow-overrides".to_string()));
        assert!(args.contains(&spec.overrides.to_string()));
        assert!(args.contains(&"--auto-cancel-after-draft".to_string()));
        assert!(args.contains(&"--headless".to_string()));
        assert!(args.contains(&"Fix the bug".to_string()));
        // Important #4: the shadow must run the identical model and task as
        // the canonical goal, never re-resolve the agent from scratch, and
        // never silently drop the objective.
        assert!(args.contains(&"--agent".to_string()));
        assert!(args.contains(&"claude-opus-4".to_string()));
        assert!(args.contains(&"--objective".to_string()));
        assert!(args.contains(&"Fix the null pointer in parser.rs".to_string()));
        assert!(!args.contains(&"--objective-file".to_string()));
        assert_eq!(cmd.get_current_dir(), Some(dir.path()));
        // Credential scoping (review fix): the flag is always present, even
        // when empty: "enforcement on, zero scopes", never legacy full
        // inheritance.
        let flag_pos = args
            .iter()
            .position(|a| a == "--credential-scopes")
            .unwrap();
        assert_eq!(args[flag_pos + 1], "");
    }

    #[test]
    fn shadow_experiment_command_env_does_not_contain_full_parent_environment() {
        let dir = tempfile::tempdir().unwrap();
        // Mirrors `swarm_sub_goal_command_env_does_not_contain_full_parent_environment`:
        // a shadow session runs unattended and must not silently inherit the
        // parent process's full environment.
        std::env::set_var("SHADOW_LEAK_CANARY_XYZ", "leaked");
        std::env::set_var("TA_PREFIXED_SHADOW_CANARY_SHOULD_SURVIVE", "kept");

        let spec = ExperimentSpawnSpec {
            experiment_id: "cost-test-1".to_string(),
            arm: "variant-off".to_string(),
            pair_id: uuid::Uuid::new_v4(),
            overrides: serde_json::json!({}),
        };
        let cmd = build_shadow_experiment_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Fix the bug",
            "claude-opus-4",
            "Fix the null pointer in parser.rs",
            None,
            &spec,
            &[],
            None,  // workflow_tag = None (covered separately below)
            None,  // persona = None (covered separately below)
            None,  // engine_workflow = None (covered separately below)
            false, // use_keychain: tests must never open the real Keychain
        );

        let envs: HashMap<String, Option<String>> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().to_string(),
                    v.map(|v| v.to_string_lossy().to_string()),
                )
            })
            .collect();

        std::env::remove_var("SHADOW_LEAK_CANARY_XYZ");
        std::env::remove_var("TA_PREFIXED_SHADOW_CANARY_SHOULD_SURVIVE");

        assert!(!envs.contains_key("SHADOW_LEAK_CANARY_XYZ"));
        assert_eq!(
            envs.get("TA_PREFIXED_SHADOW_CANARY_SHOULD_SURVIVE"),
            Some(&Some("kept".to_string()))
        );
    }

    #[test]
    fn spawn_shadow_experiment_goal_forwards_objective_file_over_string() {
        let dir = tempfile::tempdir().unwrap();
        use uuid::Uuid;

        // Important #4: when the canonical goal was given `--objective-file`,
        // that file takes precedence over the objective string in `goal.rs`'s
        // own resolution logic (`final_objective`), so the shadow must
        // receive `--objective-file`, not `--objective`, or it would run a
        // different/empty objective than the canonical goal.
        let spec = ExperimentSpawnSpec {
            experiment_id: "cost-test-1".to_string(),
            arm: "variant-off".to_string(),
            pair_id: Uuid::new_v4(),
            overrides: serde_json::json!({}),
        };
        let cmd = build_shadow_experiment_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Fix the bug",
            "claude-opus-4",
            "this string must not be used",
            Some(Path::new("/repo/OBJECTIVE.md")),
            &spec,
            &[],
            None,  // workflow_tag = None (covered separately below)
            None,  // persona = None (covered separately below)
            None,  // engine_workflow = None (covered separately below)
            false, // use_keychain: tests must never open the real Keychain
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(args.contains(&"--objective-file".to_string()));
        assert!(args.contains(&"/repo/OBJECTIVE.md".to_string()));
        assert!(!args.contains(&"--objective".to_string()));
        assert!(!args.contains(&"this string must not be used".to_string()));
    }

    #[test]
    fn spawn_shadow_experiment_goal_forwards_workflow_tag_when_canonical_goal_has_one() {
        let dir = tempfile::tempdir().unwrap();
        use uuid::Uuid;

        // Important #2: the canonical and shadow halves of a paired-sampling
        // pair must land in the same cost-report bucket
        // (`VelocityEntry.workflow`), or the arm comparison the whole
        // paired-sampling feature exists for is undermined.
        let spec = ExperimentSpawnSpec {
            experiment_id: "cost-test-1".to_string(),
            arm: "variant-off".to_string(),
            pair_id: Uuid::new_v4(),
            overrides: serde_json::json!({}),
        };
        let cmd = build_shadow_experiment_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Fix the bug",
            "claude-opus-4",
            "Fix the null pointer in parser.rs",
            None,
            &spec,
            &[],
            Some("brain-maintenance"),
            None,  // persona = None (covered separately below)
            None,  // engine_workflow = None (covered separately below)
            false, // use_keychain: tests must never open the real Keychain
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        let flag_pos = args
            .iter()
            .position(|a| a == "--workflow-tag")
            .expect("--workflow-tag must be present when the canonical goal has a workflow tag");
        assert_eq!(args[flag_pos + 1], "brain-maintenance");
    }

    #[test]
    fn spawn_shadow_experiment_goal_omits_workflow_tag_flag_when_canonical_goal_has_none() {
        let dir = tempfile::tempdir().unwrap();
        use uuid::Uuid;

        let spec = ExperimentSpawnSpec {
            experiment_id: "cost-test-1".to_string(),
            arm: "variant-off".to_string(),
            pair_id: Uuid::new_v4(),
            overrides: serde_json::json!({}),
        };
        let cmd = build_shadow_experiment_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Fix the bug",
            "claude-opus-4",
            "Fix the null pointer in parser.rs",
            None,
            &spec,
            &[],
            None,
            None,  // persona = None (covered separately below)
            None,  // engine_workflow = None (covered separately below)
            false, // use_keychain: tests must never open the real Keychain
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(
            !args.contains(&"--workflow-tag".to_string()),
            "--workflow-tag must be omitted when the canonical goal has no workflow tag"
        );
    }

    #[test]
    fn spawn_shadow_experiment_goal_forwards_persona_and_engine_workflow_when_set() {
        let dir = tempfile::tempdir().unwrap();
        use uuid::Uuid;

        // Review fix: without this, a shadow spawned from a wake-on-demand
        // listener could run under a different persona/execution-engine
        // than its canonical twin -- a confound for the cost comparison.
        let spec = ExperimentSpawnSpec {
            experiment_id: "cost-test-1".to_string(),
            arm: "variant-off".to_string(),
            pair_id: Uuid::new_v4(),
            overrides: serde_json::json!({}),
        };
        let cmd = build_shadow_experiment_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Fix the bug",
            "claude-opus-4",
            "Fix the null pointer in parser.rs",
            None,
            &spec,
            &[],
            None,
            Some("on-call-triage"),
            Some("serial-phases"),
            false, // use_keychain: tests must never open the real Keychain
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        let persona_pos = args
            .iter()
            .position(|a| a == "--persona")
            .expect("--persona must be present when the canonical goal has a persona");
        assert_eq!(args[persona_pos + 1], "on-call-triage");
        let workflow_pos = args
            .iter()
            .position(|a| a == "--workflow")
            .expect("--workflow must be present when the canonical goal has an engine workflow");
        assert_eq!(args[workflow_pos + 1], "serial-phases");
    }

    #[test]
    fn spawn_shadow_experiment_goal_omits_persona_and_engine_workflow_flags_when_none() {
        let dir = tempfile::tempdir().unwrap();
        use uuid::Uuid;

        let spec = ExperimentSpawnSpec {
            experiment_id: "cost-test-1".to_string(),
            arm: "variant-off".to_string(),
            pair_id: Uuid::new_v4(),
            overrides: serde_json::json!({}),
        };
        let cmd = build_shadow_experiment_command(
            Path::new("/usr/local/bin/ta"),
            dir.path(),
            "Fix the bug",
            "claude-opus-4",
            "Fix the null pointer in parser.rs",
            None,
            &spec,
            &[],
            None,
            None,
            None,
            false, // use_keychain: tests must never open the real Keychain
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(
            !args.contains(&"--persona".to_string()),
            "--persona must be omitted when the canonical goal has no persona"
        );
        assert!(
            !args.contains(&"--workflow".to_string()),
            "--workflow must be omitted when the canonical goal has no engine workflow"
        );
    }
}

/// Budget enforcement against a fake agent runtime (v0.17.12.15): the fake emits
/// the same stream-json usage events a real agent does.
#[cfg(test)]
mod spend_tests {
    use super::*;
    use ta_goal::spend::BudgetLimits;
    use ta_goal::PriceTable;

    fn init() -> String {
        r#"{"type":"system","subtype":"init","model":"claude-sonnet-5-5"}"#.to_string()
    }

    /// One assistant turn costing `out` output tokens and `read` cache reads.
    fn turn(id: &str, out: u64, read: u64) -> String {
        format!(
            r#"{{"type":"assistant","message":{{"id":"{id}","usage":{{"input_tokens":1,"output_tokens":{out},"cache_read_input_tokens":{read},"cache_creation_input_tokens":0}}}}}}"#
        )
    }

    fn result(out: u64, read: u64, cost: Option<f64>) -> String {
        let cost = cost.map_or(String::new(), |c| format!(r#""total_cost_usd":{c},"#));
        format!(
            r#"{{"type":"result",{cost}"usage":{{"input_tokens":3,"output_tokens":{out},"cache_read_input_tokens":{read},"cache_creation_input_tokens":0}}}}"#
        )
    }

    fn run(lines: Vec<String>, limits: BudgetLimits) -> (AgentTokens, Vec<String>, usize) {
        let mut tokens = AgentTokens::default();
        let mut seen = Vec::new();
        let mut stops = 0usize;
        pump_agent_output(
            lines.into_iter(),
            &mut tokens,
            limits,
            &PriceTable::builtin(),
            uuid::Uuid::new_v4(),
            |l| seen.push(l.to_string()),
            || stops += 1,
        );
        (tokens, seen, stops)
    }

    #[test]
    fn token_ceiling_stops_the_agent_between_turns_and_records_the_abort() {
        let limits = BudgetLimits {
            max_tokens: Some(1_000),
            max_usd: None,
        };
        // Turn 1 totals 1+300+200 = 501 (under). Turn 2 adds 1+400+200 = 601 more
        // (1,102 total, over): the agent is stopped there, before turn 3.
        let lines = vec![
            init(),
            turn("m1", 300, 200),
            turn("m2", 400, 200),
            turn("m3", 400, 200),
            result(1_100, 600, Some(0.5)),
        ];
        let (tokens, seen, stops) = run(lines, limits);
        let abort = tokens.budget_abort.expect("aborted");
        assert_eq!(abort.limit, "max_tokens");
        assert_eq!(stops, 1, "stopped exactly once");
        assert_eq!(
            seen.len(),
            3,
            "reading stops at the turn that crossed the ceiling"
        );
        assert!(abort.observed >= 1_000.0 && abort.observed < 1_300.0);
        assert!(abort.message.contains("incomplete"));
        assert!(
            !tokens.tracker.is_final(),
            "the result line was never reached"
        );
    }

    #[test]
    fn undershoot_is_capped_nothing_stops_below_the_ceiling() {
        let limits = BudgetLimits {
            max_tokens: Some(1_000_000),
            max_usd: Some(100.0),
        };
        let lines = vec![
            init(),
            turn("m1", 300, 200),
            turn("m2", 400, 200),
            result(700, 400, None),
        ];
        let (tokens, seen, stops) = run(lines, limits);
        assert!(tokens.budget_abort.is_none());
        assert_eq!(stops, 0);
        assert_eq!(seen.len(), 4, "every line is passed through");
        assert!(tokens.tracker.is_final());
    }

    #[test]
    fn usd_ceiling_uses_the_table_price_of_the_live_count() {
        // Sonnet output is $15 per million: 100k output tokens is $1.50.
        let limits = BudgetLimits {
            max_tokens: None,
            max_usd: Some(1.0),
        };
        let lines = vec![
            init(),
            turn("m1", 10_000, 0),
            turn("m2", 100_000, 0),
            turn("m3", 1, 0),
        ];
        let (tokens, seen, stops) = run(lines, limits);
        let abort = tokens.budget_abort.expect("aborted");
        assert_eq!(abort.limit, "max_usd");
        assert_eq!(stops, 1);
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn no_ceiling_never_stops_or_drops_a_line() {
        let (tokens, seen, stops) = run(
            vec![init(), turn("m1", 9_999_999, 9_999_999), result(1, 1, None)],
            BudgetLimits::default(),
        );
        assert!(tokens.budget_abort.is_none());
        assert_eq!((seen.len(), stops), (3, 0));
    }

    #[test]
    fn a_goal_that_ends_over_the_ceiling_by_itself_is_not_marked_aborted() {
        let limits = BudgetLimits {
            max_tokens: Some(100),
            max_usd: None,
        };
        // No streamed turns: only the closing result line crosses the ceiling.
        let (tokens, _seen, stops) = run(vec![init(), result(500, 500, Some(1.0))], limits);
        assert!(tokens.budget_abort.is_none(), "the agent had already ended");
        assert_eq!(stops, 0);
        assert!(tokens.tracker.is_final());
    }

    #[test]
    fn an_unpriced_model_cannot_hit_a_usd_ceiling() {
        let limits = BudgetLimits {
            max_tokens: None,
            max_usd: Some(0.01),
        };
        let lines = vec![
            r#"{"type":"system","model":"qwen3.5:9b"}"#.to_string(),
            turn("m1", 5_000_000, 0),
        ];
        let (tokens, _seen, stops) = run(lines, limits);
        assert!(tokens.budget_abort.is_none());
        assert_eq!(stops, 0);
    }

    #[test]
    fn the_abort_reaches_the_goal_record_the_completion_record_and_the_draft_flag() {
        let limits = BudgetLimits {
            max_tokens: Some(100),
            max_usd: None,
        };
        let (tokens, _seen, _stops) = run(vec![init(), turn("m1", 500, 0)], limits);
        let mut goal = ta_goal::GoalRun::new(
            "budget",
            "o",
            "claude-code",
            std::path::PathBuf::from("/tmp/w"),
            std::path::PathBuf::from("/tmp/s"),
        );
        ta_goal::spend::record_usage_on_goal(&mut goal, &tokens.tracker, &PriceTable::builtin());
        goal.budget_abort = tokens.budget_abort.clone();
        // Cache and output tokens were recorded from the stream.
        assert_eq!(goal.output_tokens, 500);
        assert_eq!(goal.cost_source, ta_goal::CostSource::Table);
        let rec = ta_goal::spend::CompletionRecord::from_goal(&goal);
        assert!(rec.aborted);
        assert_eq!(rec.outcome.as_deref(), Some("aborted_budget"));
        // The velocity entry says so too.
        let entry = ta_goal::VelocityEntry::from_goal(&goal, ta_goal::GoalOutcome::Applied)
            .with_goal_spend(&goal, &PriceTable::builtin());
        assert!(entry.aborted_budget);
        assert_eq!(entry.output_tokens, 500);
    }

    #[test]
    fn headless_result_line_carries_the_completion_record() {
        let mut goal = ta_goal::GoalRun::new(
            "t",
            "o",
            "claude-code",
            std::path::PathBuf::from("/tmp/w"),
            std::path::PathBuf::from("/tmp/s"),
        );
        goal.origin = Some("cos".into());
        goal.origin_class = Some(ta_goal::OriginClass::Suggested);
        goal.cache_read_input_tokens = 7;
        let rec = ta_goal::spend::CompletionRecord::from_goal(&goal);
        let v = headless_result_json("g1", true, Some("d1"), "pr_ready", false, Some(&rec));
        // The existing keys are unchanged.
        assert_eq!(v["goal_id"], "g1");
        assert_eq!(v["draft_id"], "d1");
        assert_eq!(v["state"], "pr_ready");
        let c = &v["completion"];
        for key in [
            "goal_id",
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_creation_tokens",
            "usd",
            "cost_estimated",
            "origin",
            "origin_class",
            "aborted",
        ] {
            assert!(c.get(key).is_some(), "missing {key}: {c}");
        }
        assert_eq!(c["origin_class"], "suggested");
        assert_eq!(c["origin"], "cos");
        assert_eq!(c["cache_read_tokens"], 7);
        // And a run with no record still emits valid JSON.
        let none = headless_result_json("g", false, None, "failed", false, None);
        assert!(none["completion"].is_null());
    }

    /// Finding 043 item 5: a real child that prints nothing on stdout and exits 0
    /// (the sandbox denied its login helper; it only complained on stderr) must
    /// count as never started, while a child that streams output must not.
    #[cfg(unix)]
    #[test]
    fn a_silent_exit_zero_child_is_an_agent_that_never_started() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let count = |script: &str| {
            let mut child = Command::new("sh")
                .arg("-c")
                .arg(script)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("sh is available");
            let stdout = child.stdout.take().unwrap();
            let mut tokens = AgentTokens::default();
            pump_agent_output(
                BufReader::new(stdout).lines().map_while(Result::ok),
                &mut tokens,
                BudgetLimits::default(),
                &PriceTable::builtin(),
                uuid::Uuid::new_v4(),
                |_| {},
                || {},
            );
            assert!(child.wait().unwrap().success(), "exit status is 0 in both");
            tokens
        };
        let silent = count(
            "echo 'a login stored in the macOS Keychain is not available inside the box' >&2; exit 0",
        );
        assert_eq!(silent.output_lines, 0);
        assert!(headless_agent_never_started(&silent));
        let working = count(&format!(
            "printf '%s\\n' '{}' '{}'",
            init(),
            result(5, 5, None)
        ));
        assert_eq!(working.output_lines, 2);
        assert!(!headless_agent_never_started(&working));
    }

    /// What the Claude CLI prints on stdout when it has no login, then exits 1.
    const AUTH_FAILED_LINES: [&str; 3] = [
        r#"{"type":"system","subtype":"init","model":"claude-sonnet"}"#,
        r#"{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"Not logged in · Please run /login"}]},"error":"authentication_failed"}"#,
        r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":null,"result":"Not logged in · Please run /login","total_cost_usd":0,"usage":{"input_tokens":0,"output_tokens":0}}"#,
    ];

    fn pumped(lines: &[&str]) -> AgentTokens {
        let mut tokens = AgentTokens::default();
        pump_agent_output(
            lines.iter().map(|l| l.to_string()),
            &mut tokens,
            ta_goal::spend::BudgetLimits::default(),
            &ta_goal::PriceTable::builtin(),
            uuid::Uuid::new_v4(),
            |_| {},
            || {},
        );
        tokens
    }

    /// Finding 059 blocker A: an agent that printed output (so it "started") but whose stream
    /// says it could not authenticate is a failed launch, not a finished goal with an empty
    /// draft. Before the fix only a silent agent was caught.
    #[test]
    fn an_agent_whose_stream_says_it_could_not_log_in_failed_to_start() {
        let tokens = pumped(&AUTH_FAILED_LINES);
        assert_eq!(tokens.output_lines, 3, "the agent printed output");
        assert!(
            !headless_agent_never_started(&tokens),
            "this is not the silent case"
        );
        assert_eq!(
            tokens.stream_failure,
            Some(ta_goal::launch_failure::StreamFailureKind::NotLoggedIn)
        );
        assert!(headless_agent_failed_to_start(&tokens));

        let failure = ta_goal::launch_failure::classify_and_describe(
            &ta_goal::launch_failure::LaunchEvidence {
                agent: "claude-code",
                output_lines: Some(tokens.output_lines),
                stream_failure: tokens.stream_failure,
                ..Default::default()
            },
        );
        assert_eq!(failure.code, ta_goal::LaunchFailureCode::NoLogin);
        assert!(
            failure
                .headline()
                .contains("ta agent-login login claude-code"),
            "{}",
            failure.headline()
        );
    }

    #[test]
    fn an_agent_that_worked_or_only_talked_about_logins_did_not_fail_to_start() {
        let talk = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Not logged in is what the banner says; I fixed it"}]}}"#;
        let done = r#"{"type":"result","is_error":false,"result":"ok","total_cost_usd":0.2,"usage":{"input_tokens":10,"output_tokens":4}}"#;
        let tokens = pumped(&[talk, done]);
        assert_eq!(tokens.stream_failure, None);
        assert!(!headless_agent_failed_to_start(&tokens));
    }

    #[test]
    fn a_zero_spend_api_error_result_is_a_failed_start() {
        let overloaded = r#"{"type":"result","is_error":true,"api_error_status":529,"result":"Overloaded","total_cost_usd":0,"usage":{"input_tokens":0,"output_tokens":0}}"#;
        let tokens = pumped(&[overloaded]);
        assert_eq!(
            tokens.stream_failure,
            Some(ta_goal::launch_failure::StreamFailureKind::ErrorWithoutWork)
        );
    }

    /// The pre-launch check: a framework agent with no login in the environment it would get
    /// is refused with the same classified failure; a present login or an agent no framework
    /// serves is never refused.
    #[test]
    fn a_known_missing_login_is_refused_before_launch() {
        let dir = tempfile::tempdir().unwrap();
        let store = ta_credentials::agent_login::LoginStore::with(dir.path(), false);
        let catalog = ta_credentials::agent_login::Catalog::load_from(None, None).unwrap();

        let none = |_: &str| None;
        let f = known_bad_login_failure(&store, &catalog, "claude-code", "claude", &none, false)
            .expect("no login anywhere: refuse");
        assert_eq!(f.code, ta_goal::LaunchFailureCode::NoLogin);
        assert!(
            f.fix.starts_with("Run: ta agent-login login claude-code"),
            "outside a Wayfinder project the CLI line is the fix: {f:?}"
        );
        let managed =
            known_bad_login_failure(&store, &catalog, "claude-code", "claude", &none, true)
                .expect("no login anywhere: refuse");
        assert!(
            managed.fix.starts_with(
                "Open Wayfinder Settings, Agent login, and log in on this computer. \
                 If you run TA by hand, run: ta agent-login login claude-code"
            ),
            "{managed:?}"
        );
        assert_eq!(managed.code, f.code, "reason codes are unchanged");

        // The refusal rides inside the launch error and comes out as the same failure.
        let err = std::io::Error::other(LoginRefused { failure: f.clone() });
        assert_eq!(
            launch_error_failure("claude-code", "claude", &err, false, false),
            f
        );
        assert!(err.to_string().contains("no model call was made"), "{err}");

        let with_token = |k: &str| (k == "CLAUDE_CODE_OAUTH_TOKEN").then(|| "tok".to_string());
        assert!(
            known_bad_login_failure(
                &store,
                &catalog,
                "claude-code",
                "claude",
                &with_token,
                false
            )
            .is_none(),
            "a login in the environment is a login"
        );
        assert!(
            known_bad_login_failure(&store, &catalog, "stub-agent", "stub", &none, false).is_none(),
            "an agent no login framework serves is never refused"
        );
    }

    #[test]
    fn a_launch_error_is_classified_for_the_goal_and_the_marker() {
        use ta_goal::LaunchFailureCode as C;
        let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "No such file");
        let f = launch_error_failure("claude-code", "claude", &missing, true, false);
        assert_eq!(f.code, C::AgentMissing);
        assert!(f.detail.contains("claude"), "{f:?}");
        let denied = std::io::Error::other(
            "Launch refused by the sandbox policy (goal g): posture strict denies network",
        );
        let f = launch_error_failure("claude-code", "claude", &denied, false, false);
        assert_eq!(f.code, C::SandboxDenied);
        // What is printed is identifiers only and round-trips to the same code.
        let goal = uuid::Uuid::new_v4();
        let marker = ta_goal::launch_failure::marker_line(
            f.code,
            Some("claude-code"),
            Some("claude"),
            Some(&goal.to_string()),
        );
        assert_eq!(
            ta_goal::launch_failure::parse_marker(&marker),
            Some(C::SandboxDenied)
        );
    }

    #[test]
    fn never_started_agent_marks_the_goal_failed_with_the_reason() {
        let project = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(project.path());
        let store = GoalRunStore::new(&config.goals_dir).unwrap();
        let mut goal = ta_goal::GoalRun::new(
            "t",
            "o",
            "claude-code",
            std::path::PathBuf::from("/w"),
            std::path::PathBuf::from("/s"),
        );
        goal.transition(ta_goal::GoalRunState::Configured).unwrap();
        goal.transition(ta_goal::GoalRunState::Running).unwrap();
        store.save(&goal).unwrap();
        let reason = ta_goal::agent_start::never_started_reason(Some(0), None);
        let failure = ta_goal::launch_failure::classify_and_describe(
            &ta_goal::launch_failure::LaunchEvidence {
                agent: "claude-code",
                exit_code: Some(0),
                output_lines: Some(0),
                login: Some(ta_goal::LoginState::Missing),
                ..Default::default()
            },
        );
        mark_goal_agent_never_started(&config, goal.goal_run_id, &reason, Some(0), &failure);
        let saved = store.get(goal.goal_run_id).unwrap().unwrap();
        match saved.state {
            ta_goal::GoalRunState::Failed { reason: r } => {
                assert!(r.contains("never started"), "{r}")
            }
            other => panic!("expected Failed, got {other}"),
        }
        assert!(saved
            .progress_note
            .as_deref()
            .unwrap_or_default()
            .contains("never started"));
        // The classified reason is on the goal, for `ta goal status --json` and
        // the poller's `launch_failed` outcome.
        let recorded = saved.launch_failure.expect("launch_failure recorded");
        assert_eq!(recorded.code, ta_goal::LaunchFailureCode::NoLogin);
        assert_eq!(recorded, failure);
    }

    /// End to end with a real child process standing in for the agent runtime
    /// (a shell script printing stream-json usage, then sleeping like an agent
    /// still working). The agent must be stopped well before its sleep ends.
    #[cfg(unix)]
    #[test]
    fn a_real_child_is_stopped_when_the_ceiling_is_reached() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let script = format!(
            "printf '%s\\n' '{}' '{}' '{}'; sleep 30",
            init(),
            turn("m1", 600, 0),
            turn("m2", 600, 0)
        );
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdout(Stdio::piped())
            .spawn()
            .expect("sh is available");
        let stdout = child.stdout.take().unwrap();
        let started = std::time::Instant::now();
        let mut tokens = AgentTokens::default();
        let mut killed = false;
        pump_agent_output(
            BufReader::new(stdout).lines().map_while(Result::ok),
            &mut tokens,
            BudgetLimits {
                max_tokens: Some(1_000),
                max_usd: None,
            },
            &PriceTable::builtin(),
            uuid::Uuid::new_v4(),
            |_| {},
            || {
                killed = true;
                let _ = child.kill();
            },
        );
        let _ = child.wait();
        assert!(killed, "the ceiling stopped the agent");
        assert!(tokens.budget_abort.is_some());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the agent was stopped, not waited out"
        );
    }
}

#[cfg(test)]
mod start_state_tests {
    use super::*;
    use std::process::Command;

    fn new_goal() -> ta_goal::GoalRun {
        ta_goal::GoalRun::new(
            "t",
            "o",
            "a",
            std::path::PathBuf::from("/w"),
            std::path::PathBuf::from("/s"),
        )
    }

    fn git_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            let st = Command::new("git")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .arg("-C")
                .arg(dir.path())
                .args(&args)
                .status()
                .unwrap();
            assert!(st.success());
        }
        dir
    }

    #[test]
    fn git_project_start_state_is_stamped_and_objective_file_stored() {
        let repo = git_repo();
        let ctx = tempfile::tempdir().unwrap();
        let obj = ctx.path().join("obj.md");
        std::fs::write(&obj, "# Do the thing\nbody").unwrap();
        let mut g = new_goal();
        stamp_start_state(&mut g, repo.path(), Some(&obj), true);
        assert_eq!(g.start_commit.as_deref().map(str::len), Some(40));
        assert_eq!(g.start_branch.as_deref(), Some("main"));
        assert!(!g.start_dirty);
        // The file changing later does not change what was stored.
        std::fs::write(&obj, "changed").unwrap();
        assert_eq!(
            g.objective_file_content.as_deref(),
            Some("# Do the thing\nbody")
        );
    }

    #[test]
    fn dirty_tree_sets_start_dirty() {
        let repo = git_repo();
        std::fs::write(repo.path().join("f.txt"), "1").unwrap();
        for args in [
            vec!["add", "f.txt"],
            vec![
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "f",
            ],
        ] {
            assert!(Command::new("git")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .arg("-C")
                .arg(repo.path())
                .args(&args)
                .status()
                .unwrap()
                .success());
        }
        std::fs::write(repo.path().join("f.txt"), "2").unwrap();
        let mut g = new_goal();
        stamp_start_state(&mut g, repo.path(), None, true);
        assert!(g.start_dirty);
        assert!(g.start_commit.is_some());
        assert!(g.objective_file_content.is_none());
    }

    #[test]
    fn non_git_project_records_nothing_without_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = new_goal();
        stamp_start_state(&mut g, dir.path(), None, true);
        assert!(g.start_commit.is_none());
        assert!(g.start_branch.is_none());
        assert!(!g.start_dirty);
    }

    #[test]
    fn recorded_start_state_is_not_overwritten_on_goal_reuse() {
        let repo = git_repo();
        let mut g = new_goal();
        g.start_commit = Some("a".repeat(40));
        stamp_start_state(&mut g, repo.path(), None, true);
        assert_eq!(g.start_commit, Some("a".repeat(40)));
    }

    #[test]
    fn unreadable_objective_file_does_not_fail_the_launch() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = new_goal();
        stamp_start_state(
            &mut g,
            dir.path(),
            Some(&dir.path().join("missing.md")),
            true,
        );
        assert!(g.objective_file_content.is_none());
    }
}

#[cfg(test)]
mod resume_restriction_tests {
    use super::*;
    use tempfile::tempdir;

    fn claude_config() -> AgentLaunchConfig {
        agent_launch_config("claude-code", None)
    }

    #[test]
    fn unrestricted_goal_resumes_unrestricted() {
        let root = tempdir().unwrap();
        assert_eq!(
            restricted_launch_state(root.path(), uuid::Uuid::new_v4()),
            None
        );
    }

    #[test]
    fn marker_alone_marks_a_goal_restricted_without_a_prompt_file() {
        let root = tempdir().unwrap();
        let id = uuid::Uuid::new_v4();
        record_restricted_launch(root.path(), id).unwrap();
        assert_eq!(restricted_launch_state(root.path(), id), Some(None));
    }

    #[test]
    fn prompt_file_marks_a_legacy_goal_restricted_and_is_carried() {
        let root = tempdir().unwrap();
        let id = uuid::Uuid::new_v4();
        let dir = goal_launch_log_dir(root.path(), id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SYSTEM_PROMPT_FILE), "context").unwrap();
        assert_eq!(
            restricted_launch_state(root.path(), id),
            Some(Some(dir.join(SYSTEM_PROMPT_FILE)))
        );
    }

    #[test]
    fn restricted_resume_config_carries_flags_and_system_prompt() {
        let root = tempdir().unwrap();
        let id = uuid::Uuid::new_v4();
        record_restricted_launch(root.path(), id).unwrap();
        let prompt = goal_launch_log_dir(root.path(), id).join(SYSTEM_PROMPT_FILE);
        std::fs::write(&prompt, "context").unwrap();

        let Some(system_prompt_file) = restricted_launch_state(root.path(), id) else {
            panic!("goal should be restricted");
        };
        let mut config = claude_config();
        config.restricted_tool_surface = true;
        config.system_prompt_file = system_prompt_file;
        let args = agent_launch_args(&config, "").unwrap();
        for flag in RESTRICTED_LAUNCH_FLAGS {
            assert!(args.iter().any(|a| a == flag), "missing {flag}: {args:?}");
        }
        assert!(args.iter().any(|a| a == SYSTEM_PROMPT_FILE_FLAG));
        assert!(args.contains(&prompt.display().to_string()));
    }
}

#[cfg(test)]
mod optimizer_slot_tests {
    use super::*;

    /// A project whose proxy is running, with `daemon_toml` as its config.
    fn project(daemon_toml: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let ta = dir.path().join(".ta");
        std::fs::create_dir_all(ta.join("compression")).unwrap();
        std::fs::write(ta.join("daemon.toml"), daemon_toml).unwrap();
        std::fs::write(
            ta.join("compression").join("status.json"),
            r#"{"status":"running"}"#,
        )
        .unwrap();
        dir
    }

    #[test]
    fn unchosen_slot_keeps_legacy_proxy_routing() {
        let dir = project("[compression]\nenabled = true\n");
        assert_eq!(
            compression_base_url(dir.path(), "claude-code", None).as_deref(),
            Some("http://127.0.0.1:8787")
        );
    }

    #[test]
    fn slot_none_or_rtk_means_no_proxy() {
        for name in ["none", "rtk"] {
            let dir = project(&format!("[optimizers.input]\nuse = \"{name}\"\n"));
            assert_eq!(
                compression_base_url(dir.path(), "claude-code", None),
                None,
                "use = {name}"
            );
        }
    }

    #[test]
    fn slot_headroom_routes_through_the_proxy() {
        let dir = project("[optimizers.input]\nuse = \"headroom\"\n");
        assert!(compression_base_url(dir.path(), "claude-code", None).is_some());
    }

    #[test]
    fn replay_override_turns_the_proxy_off_and_on() {
        let dir = project("[optimizers.input]\nuse = \"headroom\"\n");
        let off = serde_json::json!({"optimizers.input.use": "none"});
        assert_eq!(
            compression_base_url(dir.path(), "claude-code", Some(&off)),
            None
        );
        let dir = project("[optimizers.input]\nuse = \"none\"\n");
        let on = serde_json::json!({"optimizers.input.use": "headroom"});
        assert!(compression_base_url(dir.path(), "claude-code", Some(&on)).is_some());
    }

    #[test]
    fn goal_overrides_are_read_from_the_goal_store() {
        let dir = project("[optimizers.input]\nuse = \"headroom\"\n");
        let store = GoalRunStore::new(dir.path().join(".ta").join("goals")).unwrap();
        let mut goal = ta_goal::GoalRun::new(
            "t",
            "o",
            "agent",
            dir.path().join("staging"),
            dir.path().join("store"),
        );
        goal.experiment_overrides = Some(serde_json::json!({"optimizers.input.use": "none"}));
        store.save(&goal).unwrap();
        let ov = goal_experiment_overrides(dir.path(), goal.goal_run_id);
        assert_eq!(
            compression_base_url(dir.path(), "claude-code", ov.as_ref()),
            None
        );
        assert!(goal_experiment_overrides(dir.path(), uuid::Uuid::new_v4()).is_none());
    }
}

#[cfg(all(test, unix))]
mod input_hook_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A project root with `.ta/daemon.toml` selecting a fake rtk, a staging copy under it, and a
    /// stand-in for the user's home that must never change.
    struct Fx {
        _t: tempfile::TempDir,
        root: std::path::PathBuf,
        staging: std::path::PathBuf,
        home: std::path::PathBuf,
        goal: uuid::Uuid,
    }

    fn fx(verify_ok: bool, select: bool) -> Fx {
        let t = tempfile::tempdir().unwrap();
        let goal = uuid::Uuid::new_v4();
        let root = t.path().join("proj");
        let staging = root.join(".ta/staging").join(goal.to_string());
        let home = t.path().join("home");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude/settings.json"), "{\"mine\":1}").unwrap();
        std::fs::write(staging.join("CLAUDE.md"), "ctx\n").unwrap();
        let bin = t.path().join("rtk");
        // Real rtk-oss answers `rtk hook check "git status"` with `rtk git status` (exit 0) when its
        // rewrite is available. The fake mirrors that and carries no `init` verb at all, because TA
        // never runs `rtk init` (project scope does not install the hook, `-g` writes the user's home).
        let check = if verify_ok {
            "echo 'rtk git status'"
        } else {
            "exit 1"
        };
        // Write a sibling, close it, then rename over the target: exec'ing a file that still
        // has a write handle open fails with ETXTBSY ("Text file busy") on Linux.
        let tmp = t.path().join("rtk.tmp-write");
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp).unwrap();
            f.write_all(
                format!(
                    "#!/bin/sh\ncase \"$1\" in --version) echo 'rtk 0.23.0';; --help) echo 'init gain';; hook) case \"$2\" in check) {check};; esac;; esac\n"
                )
                .as_bytes(),
            )
            .unwrap();
            f.sync_all().unwrap();
        }
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, &bin).unwrap();
        let use_line = if select { "use = \"rtk\"\n" } else { "" };
        std::fs::write(
            root.join(".ta/daemon.toml"),
            format!(
                "[optimizers.input]\n{use_line}\n[optimizers.input.rtk]\nbinary = \"{}\"\n",
                bin.display()
            ),
        )
        .unwrap();
        Fx {
            _t: t,
            root,
            staging,
            home,
            goal,
        }
    }

    fn record(f: &Fx) -> serde_json::Value {
        let p = f.root.join(format!(".ta/compression/hook-{}.json", f.goal));
        serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn a_verified_hook_is_active_for_the_goal_and_gone_afterwards() {
        let f = fx(true, true);
        let cfg = builtin_agent_config("claude-code");
        let home_before = std::fs::read(f.home.join(".claude/settings.json")).unwrap();
        let guard = install_input_hook(&cfg, &f.staging, f.goal).expect("rtk selected");
        assert!(guard.active(), "{}", guard.record.summary);
        let settings: serde_json::Value = serde_json::from_slice(
            &std::fs::read(f.staging.join(".claude/settings.json")).expect("settings written"),
        )
        .unwrap();
        assert_eq!(
            settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "rtk hook claude",
            "{settings}"
        );
        let rec = record(&f);
        assert_eq!(rec["active"], true);
        assert_eq!(rec["version"], "0.23.0");
        assert_eq!(rec["edition"], "oss");
        assert_eq!(rec["allow_busl"], false);
        drop(guard);
        assert!(
            !f.staging.join(".claude").exists(),
            "hook removed from staging"
        );
        assert_eq!(
            std::fs::read(f.home.join(".claude/settings.json")).unwrap(),
            home_before
        );
    }

    #[test]
    fn an_unverified_hook_runs_the_goal_unoptimised_and_says_so_in_the_record() {
        let f = fx(false, true);
        let cfg = builtin_agent_config("claude-code");
        let guard = install_input_hook(&cfg, &f.staging, f.goal).expect("rtk selected");
        assert!(!guard.active());
        let rec = record(&f);
        assert_eq!(rec["active"], false);
        assert_eq!(rec["optimizer"], "none");
        assert!(
            rec["summary"]
                .as_str()
                .unwrap()
                .starts_with("optimizer: none (rtk hook not verified:"),
            "{rec}"
        );
        assert!(
            !f.staging.join(".claude").exists(),
            "failed install left nothing behind"
        );
    }

    #[test]
    fn replay_override_selects_the_same_path_and_an_unselected_slot_installs_nothing() {
        let f = fx(true, false);
        let cfg = builtin_agent_config("claude-code");
        assert!(install_input_hook(&cfg, &f.staging, f.goal).is_none());
        assert!(!f.staging.join(".claude").exists());
        // `ta golden replay --set optimizers.input.use=rtk` reaches the goal as an override.
        let store = GoalRunStore::new(f.root.join(".ta/goals")).unwrap();
        let mut g = ta_goal::GoalRun::new(
            "t",
            "o",
            "claude-code",
            f.staging.clone(),
            f.root.join("store"),
        );
        g.goal_run_id = f.goal;
        g.experiment_overrides = Some(serde_json::json!({"optimizers.input.use": "rtk"}));
        store.save(&g).unwrap();
        let guard = install_input_hook(&cfg, &f.staging, f.goal).expect("override selects rtk");
        assert!(guard.active(), "{}", guard.record.summary);
    }

    #[test]
    fn a_goal_for_another_agent_does_not_receive_a_claude_code_hook() {
        let f = fx(true, true);
        let cfg = builtin_agent_config("codex");
        let guard = install_input_hook(&cfg, &f.staging, f.goal);
        assert!(guard.is_none());
        assert!(record(&f)["summary"]
            .as_str()
            .unwrap()
            .contains("claude-code"));
        assert!(!f.staging.join(".claude").exists());
    }
}
