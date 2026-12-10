// config.rs — Daemon configuration from `.ta/daemon.toml`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use ta_policy::AccessFilter;

pub use ta_extension::{ApiKeyEntry, LocalUserEntry, PluginsConfig};

/// Top-level daemon configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    pub server: ServerConfig,
    pub auth: AuthConfig,
    pub commands: CommandConfig,
    pub agent: AgentConfig,
    pub routing: RoutingConfig,
    pub channels: ChannelsConfig,
    /// MCP transport configuration (v0.13.2).
    /// Controls how agents connect to the TA MCP server.
    /// Default: stdio (backward-compatible with existing setups).
    #[serde(default)]
    pub transport: TransportConfig,
    /// Shell Q&A agent configuration (v0.11.4.2).
    #[serde(default)]
    pub shell: ShellQaConfig,
    /// Sandbox configuration for command validation (v0.10.16, item 3).
    /// When set, the orchestrator validates commands against the sandbox
    /// allowlist before execution.
    #[serde(default)]
    pub sandbox: Option<SandboxSection>,
    /// Operations configuration (v0.11.2.3): heartbeat, watchdog, etc.
    #[serde(default)]
    pub operations: Option<OperationsConfig>,
    /// Lifecycle management configuration (v0.13.1).
    #[serde(default)]
    pub lifecycle: LifecycleConfig,
    /// Power & sleep management configuration (v0.13.1.1).
    #[serde(default)]
    pub power: PowerConfig,
    /// Experimental feature flags (v0.13.17).
    ///
    /// Features gated here are incomplete, unstable, or untested in production.
    /// All flags default to `false` — opt in explicitly in `.ta/config.toml`:
    ///
    /// ```toml
    /// [experimental]
    /// ollama_agent = true   # ta-agent-ollama (preview — untested against real models)
    /// sandbox = true        # macOS sandbox-exec / Linux bwrap (preview)
    /// ```
    #[serde(default)]
    pub experimental: ExperimentalConfig,
    /// Plugin registration (v0.14.4).
    ///
    /// Maps each daemon extension point to a plugin binary name or path.
    /// Unset slots use TA's built-in local defaults. See `docs/PLUGIN-AUTHORING.md`.
    ///
    /// ```toml
    /// [plugins]
    /// # auth = "ta-auth-oidc"
    /// # workspace = "ta-workspace-s3"
    /// # review_queue = "ta-review-jira"
    /// # audit_storage = "ta-audit-splunk"
    /// ```
    #[serde(default)]
    pub plugins: PluginsConfig,
    /// Inbound webhook configuration (v0.14.8.3).
    ///
    /// Configure endpoints for receiving VCS events from GitHub, Perforce, and
    /// custom git hooks. Triggers matched workflow steps when events arrive.
    ///
    /// ```toml
    /// [webhooks.github]
    /// secret = "your-webhook-secret"
    ///
    /// [webhooks.vcs]
    /// secret = ""   # optional HMAC secret for remote senders
    ///
    /// [webhooks.relay]
    /// endpoint = "https://relay.secureautonomy.dev"
    /// secret = "your-relay-secret"
    /// ```
    #[serde(default)]
    pub webhooks: WebhooksConfig,

    /// Per-operation timeout overrides (v0.15.6.2).
    ///
    /// ```toml
    /// [timeouts]
    /// finalizing_s = 600   # seconds allowed for draft build after agent exits
    /// ```
    #[serde(default)]
    pub timeouts: TimeoutsConfig,

    /// Garbage collection policy (v0.15.6.2).
    ///
    /// ```toml
    /// [gc]
    /// failed_staging_retention_hours = 4   # delete failed-goal staging after 4h (default)
    /// max_staging_gb = 20                  # GC oldest dirs when total staging exceeds this
    /// gc_interval_hours = 6               # periodic GC interval (default: 6h)
    /// ```
    #[serde(default)]
    pub gc: GcConfig,

    /// `.ta/daemon.log` rotation policy (v0.17.0.12.18).
    ///
    /// The daemon checks its own log size on startup and on a periodic
    /// interval, rotating automatically instead of relying on a manually
    /// run `ta doctor --fix`.
    ///
    /// ```toml
    /// [log_rotation]
    /// max_size_mb = 500     # rotate when daemon.log reaches this size (0 disables)
    /// retention_count = 3   # keep this many rotated generations (daemon.log.1..N)
    /// check_interval_secs = 300   # periodic size check cadence
    /// ```
    #[serde(default)]
    pub log_rotation: LogRotationConfig,

    /// Context compression via headroom proxy (v0.17.0.7).
    ///
    /// When enabled, the daemon spawns `headroom proxy --port <port>` and sets
    /// `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>` in the agent subprocess
    /// environment so all API requests are compressed before forwarding.
    ///
    /// ```toml
    /// [compression]
    /// enabled = true
    /// port = 8787
    /// algorithms = ["smart-crusher", "code-compressor", "kompress"]
    /// cache_aligner = true
    /// headroom_learn = false   # always false — TA owns CLAUDE.md
    ///
    /// [compression.per_agent]
    /// "claude-code" = true
    /// "codex" = false
    /// ```
    #[serde(default)]
    pub compression: CompressionConfig,

    /// Swappable optimizer slots (v0.17.12.21): `[optimizers.input] use = "rtk"`.
    ///
    /// `use` is `none`, `rtk`, `headroom` or `proxy` for the input slot.
    /// `[compression.plugin]` is the `proxy` kind of the input slot. When the
    /// input slot is not chosen, `[compression] enabled` decides as before.
    #[serde(default)]
    pub optimizers: ta_context_opt::OptimizersConfig,

    /// Meridian analytics integration (v0.17.0.12.1).
    ///
    /// Set `binary` when `meridian` is installed outside your PATH, or to pin
    /// a specific version. TA auto-detects via PATH when this is omitted.
    ///
    /// ```toml
    /// [meridian]
    /// binary = "/usr/local/bin/meridian"   # full path — use when meridian is not on PATH
    /// ```
    #[serde(default)]
    pub meridian: MeridianConfig,

    /// Daemon self-update settings.
    ///
    /// ```toml
    /// [daemon]
    /// auto_update = "ask"            # "when_idle" | "ask" | "never"
    /// update_check_interval_secs = 300
    /// keychain_approval_timeout_secs = 60
    /// ```
    #[serde(default)]
    pub daemon: DaemonSettings,
}

/// Default seconds between self-update checks.
pub const DEFAULT_UPDATE_CHECK_INTERVAL_SECS: u64 = 300;

/// `[daemon]` section of `.ta/daemon.toml`.
///
/// `auto_update` decides what the daemon does when a newer `ta-daemon` is
/// installed next to it:
///
/// * `"ask"` (default): never restarts by itself. It reports "update
///   available" in `ta status` and the status API; the CLI's existing prompt
///   (`ta shell`, `ta dev`) or `ta daemon restart` applies it. Conservative
///   default: no process restarts without a person, exactly as before this
///   setting existed, and the daemon never blocks waiting for an answer.
/// * `"when_idle"`: restarts onto the new build as soon as nothing is running
///   (no goals, sessions, wake launches or draft apply). Never interrupts work.
/// * `"never"`: no self-check at all.
///
/// An invalid value logs a warning naming the accepted values and falls back
/// to `"ask"`; it does not discard the rest of `daemon.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonSettings {
    #[serde(deserialize_with = "lenient_auto_update")]
    pub auto_update: ta_lifecycle::AutoUpdateMode,
    /// Seconds between checks (default 300). `0` is treated as the default.
    pub update_check_interval_secs: u64,
    /// Seconds one keychain read may take (default 60; `0` is treated as the
    /// default; the `TA_KEYCHAIN_TIMEOUT_SECS` environment variable wins). At
    /// startup the daemon reads every keychain item it needs, so a macOS
    /// approval dialog appears then while `/health` keeps answering
    /// `starting`. On timeout the default posture starts degraded and the
    /// strict posture (`TA_POSTURE=strict`) refuses to start. The CLI applies
    /// the same wait to every keychain call it makes.
    pub keychain_approval_timeout_secs: u64,
}

impl Default for DaemonSettings {
    fn default() -> Self {
        Self {
            auto_update: ta_lifecycle::AutoUpdateMode::default(),
            update_check_interval_secs: DEFAULT_UPDATE_CHECK_INTERVAL_SECS,
            keychain_approval_timeout_secs: crate::startup::DEFAULT_KEYCHAIN_TIMEOUT_SECS,
        }
    }
}

impl DaemonSettings {
    /// Per-item wait for a keychain approval dialog (see
    /// [`ta_credentials::keychain::resolve_timeout`] for the precedence).
    pub fn keychain_timeout(&self) -> std::time::Duration {
        ta_credentials::keychain::resolve_timeout(self.keychain_approval_timeout_secs)
    }

    pub fn check_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(if self.update_check_interval_secs == 0 {
            DEFAULT_UPDATE_CHECK_INTERVAL_SECS
        } else {
            self.update_check_interval_secs
        })
    }
}

fn lenient_auto_update<'de, D>(d: D) -> Result<ta_lifecycle::AutoUpdateMode, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(d)?;
    Ok(raw.parse().unwrap_or_else(|e: String| {
        tracing::warn!(
            value = %raw,
            "[daemon] auto_update in daemon.toml is invalid ({e}); using \"ask\". \
             Fix the value in .ta/daemon.toml."
        );
        ta_lifecycle::AutoUpdateMode::default()
    }))
}

/// Meridian analytics configuration in `.ta/daemon.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MeridianConfig {
    /// Path to the `meridian` binary. Defaults to auto-detection via PATH.
    ///
    /// Set this when `meridian` is installed outside your PATH, or when you
    /// want to pin a specific version:
    ///
    /// ```toml
    /// [meridian]
    /// binary = "/usr/local/bin/meridian"
    /// ```
    ///
    /// Detection order (first match wins):
    /// 1. `TA_MERIDIAN_BINARY` env var
    /// 2. This `binary` field
    /// 3. `meridian` on PATH (cross-platform, handles Windows PATHEXT)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<PathBuf>,
}

/// Per-operation timeout configuration (v0.15.6.2 / v0.15.7.1).
///
/// Provides fine-grained timeout control per operation type without requiring
/// changes to `[operations]` defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeoutsConfig {
    /// Seconds a goal may spend in `Finalizing` state (draft build) before the
    /// watchdog declares it stuck. Default: 600s (10 min). Set to 0 to disable.
    /// Kept for backward compatibility; superseded by `heartbeat_timeout_secs`
    /// for goals that write heartbeats (v0.15.7.1).
    #[serde(default = "default_finalizing_timeout_s")]
    pub finalizing_s: u64,

    /// Seconds without a heartbeat before the watchdog declares a Finalizing
    /// background draft-build stuck and transitions the goal to Failed (v0.15.7.1).
    ///
    /// The background draft-build process writes a heartbeat to
    /// `.ta/heartbeats/<goal-id>` every `heartbeat_interval_secs`. If the mtime
    /// on that file exceeds this threshold, the build is considered hung.
    ///
    /// Default: 120s. Set to 0 to disable heartbeat checking (fall back to
    /// `finalizing_s`).
    #[serde(default = "default_heartbeat_timeout_s")]
    pub heartbeat_timeout_secs: u64,

    /// Seconds allowed for the background draft-build to write its first
    /// heartbeat before the watchdog considers it stuck (v0.15.7.1).
    ///
    /// This is the startup grace period: the background process may take a few
    /// seconds to initialise before writing its first heartbeat. After this
    /// window, the watchdog expects heartbeats at `heartbeat_interval_secs`.
    ///
    /// Default: 60s.
    #[serde(default = "default_agent_start_timeout_s")]
    pub agent_start_timeout_secs: u64,
}

fn default_finalizing_timeout_s() -> u64 {
    600
}

fn default_heartbeat_timeout_s() -> u64 {
    120
}

fn default_agent_start_timeout_s() -> u64 {
    60
}

impl Default for TimeoutsConfig {
    fn default() -> Self {
        Self {
            finalizing_s: default_finalizing_timeout_s(),
            heartbeat_timeout_secs: default_heartbeat_timeout_s(),
            agent_start_timeout_secs: default_agent_start_timeout_s(),
        }
    }
}

/// Garbage collection policy (v0.15.6.2).
///
/// Controls how aggressively TA reclaims disk space used by staging directories.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GcConfig {
    /// Hours to retain staging directories for `failed` goals (default: 4).
    ///
    /// Failed goals with no draft package have nothing to recover — staging is pure
    /// waste. 4 hours is enough for a human to notice and recover if needed.
    /// Set to 0 to delete failed staging immediately on the next GC pass.
    #[serde(default = "default_failed_staging_retention_hours")]
    pub failed_staging_retention_hours: u32,

    /// Maximum total staging size in GB before GC auto-runs on new goal start (default: 20).
    ///
    /// When total staging space exceeds this cap, the oldest failed/completed dirs
    /// are removed before a new goal is allowed to start. Set to 0 to disable the cap.
    #[serde(default = "default_max_staging_gb")]
    pub max_staging_gb: u32,

    /// How often (in hours) the daemon runs a periodic GC pass (default: 6).
    ///
    /// Each pass removes staging for goals in `failed`, `applied`, `completed`, or
    /// `denied` state that have exceeded their retention window. Set to 0 to disable.
    #[serde(default = "default_gc_interval_hours")]
    pub gc_interval_hours: u32,
}

fn default_failed_staging_retention_hours() -> u32 {
    4
}

fn default_max_staging_gb() -> u32 {
    20
}

fn default_gc_interval_hours() -> u32 {
    6
}

impl Default for GcConfig {
    fn default() -> Self {
        Self {
            failed_staging_retention_hours: default_failed_staging_retention_hours(),
            max_staging_gb: default_max_staging_gb(),
            gc_interval_hours: default_gc_interval_hours(),
        }
    }
}

/// `.ta/daemon.log` rotation policy (v0.17.0.12.18).
///
/// Rotation uses copy-truncate (not rename) so it's safe to run while the
/// daemon's own stdout/stderr are OS-redirected into this same file — see
/// `ta_workspace::log_rotation` for why a naive rename breaks a live writer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LogRotationConfig {
    /// Size in MB past which `daemon.log` is rotated (default: 500, matching
    /// the pre-existing `daemon_log_oversized` health-signal threshold).
    /// Set to 0 to disable automatic rotation.
    #[serde(default = "default_log_rotation_max_size_mb")]
    pub max_size_mb: u64,

    /// How many rotated generations to retain (`daemon.log.1` .. `daemon.log.N`)
    /// before the oldest is pruned (default: 3).
    #[serde(default = "default_log_rotation_retention_count")]
    pub retention_count: u32,

    /// How often (in seconds) the daemon checks `daemon.log`'s size for
    /// rotation, independent of the one-time startup check (default: 300 = 5 min).
    /// Set to 0 to disable the periodic check (startup check still runs).
    #[serde(default = "default_log_rotation_check_interval_secs")]
    pub check_interval_secs: u64,
}

fn default_log_rotation_max_size_mb() -> u64 {
    500
}

fn default_log_rotation_retention_count() -> u32 {
    3
}

fn default_log_rotation_check_interval_secs() -> u64 {
    300
}

impl Default for LogRotationConfig {
    fn default() -> Self {
        Self {
            max_size_mb: default_log_rotation_max_size_mb(),
            retention_count: default_log_rotation_retention_count(),
            check_interval_secs: default_log_rotation_check_interval_secs(),
        }
    }
}

/// Top-level inbound webhook configuration (v0.14.8.3).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WebhooksConfig {
    /// GitHub webhook configuration.
    pub github: GitHubWebhookConfig,
    /// Generic VCS webhook configuration.
    pub vcs: VcsWebhookConfig,
    /// SA cloud webhook relay configuration (design + stub).
    pub relay: Option<WebhookRelayConfig>,
}

/// GitHub inbound webhook configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GitHubWebhookConfig {
    /// HMAC secret configured in the GitHub webhook settings.
    /// Required for `X-Hub-Signature-256` validation.
    /// If empty, signature validation is skipped (NOT recommended for production).
    pub secret: String,
}

/// Generic VCS inbound webhook configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VcsWebhookConfig {
    /// Optional HMAC secret for authenticating requests from non-localhost senders.
    /// If empty and the request originates from a non-loopback address, the
    /// request is rejected with 401.
    pub secret: String,
}

/// SA cloud webhook relay configuration (v0.14.8.3 — design + stub).
///
/// The relay is an SA-hosted publicly-accessible HTTPS endpoint that
/// tunnels VCS events to the local TA daemon. The local daemon registers
/// with the relay at startup (when `endpoint` is non-empty) and receives
/// forwarded events over a long-poll connection.
///
/// Implementation is SA's responsibility; this struct defines the protocol
/// contract so SA can build against it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookRelayConfig {
    /// SA relay endpoint URL.
    pub endpoint: String,
    /// Shared secret for authenticating relay → daemon messages.
    pub secret: String,
    /// How long (in seconds) the daemon keeps the long-poll connection alive
    /// before reconnecting. Default: 30.
    #[serde(default = "default_relay_poll_secs")]
    pub poll_secs: u64,
}

fn default_relay_poll_secs() -> u64 {
    30
}

/// Shell Q&A agent configuration (v0.11.4.2).
///
/// Controls the persistent agent subprocess that handles natural language
/// questions in `ta shell`. Instead of spawning a new agent per question,
/// this keeps a single long-running process for the shell session's lifetime.
///
/// ```toml
/// [shell.qa_agent]
/// auto_start = true
/// agent = "claude-code"
/// idle_timeout_secs = 300
/// inject_memory = true
///
/// [shell.ui]
/// cursor_color = "#ffffff"
/// cursor_style = "block"
/// no_heartbeat_alert_secs = 30
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellQaConfig {
    /// Nested Q&A agent config.
    #[serde(default)]
    pub qa_agent: QaAgentConfig,
    /// Web shell UI configuration (v0.11.7).
    #[serde(default)]
    pub ui: ShellUiConfig,
    /// Studio Advisor configuration (v0.15.21).
    #[serde(default)]
    pub advisor: AdvisorConfig,
}

/// Studio Advisor configuration (v0.15.21).
///
/// Controls the advisor agent in TA Studio. The advisor replaces the QA agent
/// pattern with an opinionated, human-side assistant that can proactively flag
/// concerns and (depending on `security`) take limited autonomous actions.
///
/// ```toml
/// [shell.advisor]
/// security = "read_only"  # "read_only" (default) | "suggest" | "auto"
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvisorConfig {
    /// Security level controlling autonomous actions.
    ///
    /// - `read_only`: advisor answers questions only, shows commands as text
    /// - `suggest`: presents `ta run "..."` as a clickable button in Studio
    /// - `auto`: fires `ta run` directly at ≥80% intent confidence
    #[serde(default = "default_advisor_security")]
    pub security: String,
}

fn default_advisor_security() -> String {
    "read_only".to_string()
}

impl Default for AdvisorConfig {
    fn default() -> Self {
        Self {
            security: default_advisor_security(),
        }
    }
}

/// Web shell UI configuration (v0.11.7).
///
/// Controls visual elements of the web shell (cursor style, alert thresholds).
///
/// ```toml
/// [shell.ui]
/// cursor_color = "#ffffff"
/// cursor_style = "block"
/// no_heartbeat_alert_secs = 30
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellUiConfig {
    /// CSS color for the shell input cursor (default: "#ffffff").
    #[serde(default = "default_cursor_color")]
    pub cursor_color: String,
    /// Cursor style: "block", "bar", or "underline" (default: "block").
    #[serde(default = "default_cursor_style")]
    pub cursor_style: String,
    /// Seconds without a heartbeat before showing the no-heartbeat alert
    /// in the working indicator (default: 30).
    #[serde(default = "default_no_heartbeat_alert_secs")]
    pub no_heartbeat_alert_secs: u32,
}

fn default_cursor_color() -> String {
    "#ffffff".to_string()
}

fn default_cursor_style() -> String {
    "block".to_string()
}

fn default_no_heartbeat_alert_secs() -> u32 {
    30
}

impl Default for ShellUiConfig {
    fn default() -> Self {
        Self {
            cursor_color: default_cursor_color(),
            cursor_style: default_cursor_style(),
            no_heartbeat_alert_secs: default_no_heartbeat_alert_secs(),
        }
    }
}

/// Persistent Q&A agent subprocess configuration (v0.11.4.2 item 6-10).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct QaAgentConfig {
    /// Start agent on shell launch (default: true). If false, starts on first question.
    pub auto_start: bool,
    /// Which agent binary to use (default: "claude-code").
    pub agent: String,
    /// Kill after N seconds idle, restart on next question (default: 300 = 5 min).
    pub idle_timeout_secs: u64,
    /// Inject project memory context on start (default: true).
    pub inject_memory: bool,
    /// Maximum restart attempts per session before giving up (default: 3).
    pub max_restarts: u32,
    /// Graceful shutdown timeout in seconds (default: 5).
    pub shutdown_timeout_secs: u64,
}

impl Default for QaAgentConfig {
    fn default() -> Self {
        Self {
            auto_start: true,
            agent: "claude-code".to_string(),
            idle_timeout_secs: 300,
            inject_memory: true,
            max_restarts: 3,
            shutdown_timeout_secs: 5,
        }
    }
}

/// Operations configuration section (v0.11.2.3+).
///
/// ```toml
/// [operations]
/// heartbeat_interval_secs = 10
/// watchdog_interval_secs = 30
/// zombie_transition_delay_secs = 60
/// post_agent_grace_secs = 1800
/// stale_question_threshold_secs = 3600
/// prompt_dismiss_after_output_secs = 5
/// prompt_verify_timeout_secs = 10
/// goal_log_interval_secs = 300
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationsConfig {
    /// Heartbeat interval in seconds for long-running commands (default: 10).
    #[serde(default)]
    pub heartbeat_interval_secs: Option<u32>,

    /// How often (in seconds) to emit a structured "still running" log for in-flight goals
    /// (v0.12.6). Helps diagnose stuck agents from logs alone. Default: 300 (5 minutes).
    #[serde(default)]
    pub goal_log_interval_secs: Option<u32>,

    /// Watchdog check cycle in seconds (default: 30). Set to 0 to disable.
    #[serde(default = "default_watchdog_interval")]
    pub watchdog_interval_secs: u32,

    /// Auto-heal policy configuration (v0.13.1).
    #[serde(default)]
    pub auto_heal: AutoHealConfig,

    /// Seconds to wait after detecting a dead process before transitioning
    /// the goal state (default: 60). Prevents false positives from brief
    /// process restarts.
    #[serde(default = "default_zombie_delay")]
    pub zombie_transition_delay_secs: u64,

    /// Seconds a question can be pending before it's flagged as stale (default: 3600 = 1h).
    #[serde(default = "default_stale_question_threshold")]
    pub stale_question_threshold_secs: u64,

    /// Seconds to wait after a detected prompt before auto-dismissing it if
    /// the agent continues producing output (default: 5). A real prompt means
    /// the agent stopped — continued output means false positive.
    #[serde(default = "default_prompt_dismiss_after_output")]
    pub prompt_dismiss_after_output_secs: u64,

    /// Seconds to wait for Q&A agent prompt verification before giving up
    /// (default: 10). If the Q&A agent doesn't respond in time, the prompt
    /// stays visible (fail-open).
    #[serde(default = "default_prompt_verify_timeout")]
    pub prompt_verify_timeout_secs: u64,

    /// Maximum seconds a goal may spend in `Finalizing` state with a dead
    /// `ta run` process before the watchdog declares it stuck and transitions
    /// to `Failed` (v0.13.17).
    ///
    /// Default: 1800s (30 min). Prefer `[timeouts] finalizing_s` (v0.15.6.2)
    /// which takes precedence and defaults to 600s. This field is retained for
    /// backward compatibility with existing daemon.toml files.
    #[serde(default = "default_finalize_timeout")]
    pub finalize_timeout_secs: u64,

    /// Seconds a goal may stay `running` with an exited agent process while its
    /// owning `ta run` process is still alive (post-agent review and draft
    /// build) before the watchdog fails it (default: 1800 = 30 min).
    #[serde(default = "default_post_agent_grace")]
    pub post_agent_grace_secs: u64,
}

/// Auto-heal policy: which low-risk corrective actions the daemon can take without asking.
///
/// ```toml
/// [operations.auto_heal]
/// enabled = true
/// allowed = [
///   "restart_crashed_plugin",
///   "transition_zombie_to_failed",
///   "clean_applied_staging",
/// ]
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoHealConfig {
    /// Whether auto-heal is enabled (default: false — require explicit opt-in).
    pub enabled: bool,
    /// Action keys the daemon can execute without human approval.
    /// All other corrective actions are surfaced for human review.
    ///
    /// Well-known keys:
    /// - `"restart_crashed_plugin"` — restart a plugin that exited unexpectedly
    /// - `"transition_zombie_to_failed"` — mark dead-process goals as failed
    /// - `"clean_applied_staging"` — remove staging for successfully applied goals
    pub allowed: Vec<String>,
}

fn default_watchdog_interval() -> u32 {
    30
}

fn default_zombie_delay() -> u64 {
    60
}

fn default_stale_question_threshold() -> u64 {
    3600
}

fn default_prompt_dismiss_after_output() -> u64 {
    5
}

fn default_prompt_verify_timeout() -> u64 {
    10
}

fn default_finalize_timeout() -> u64 {
    1800
}

fn default_post_agent_grace() -> u64 {
    crate::watchdog::DEFAULT_POST_AGENT_GRACE_SECS
}

impl Default for OperationsConfig {
    fn default() -> Self {
        Self {
            heartbeat_interval_secs: None,
            goal_log_interval_secs: None,
            watchdog_interval_secs: default_watchdog_interval(),
            zombie_transition_delay_secs: default_zombie_delay(),
            stale_question_threshold_secs: default_stale_question_threshold(),
            prompt_dismiss_after_output_secs: default_prompt_dismiss_after_output(),
            prompt_verify_timeout_secs: default_prompt_verify_timeout(),
            finalize_timeout_secs: default_finalize_timeout(),
            post_agent_grace_secs: default_post_agent_grace(),
            auto_heal: AutoHealConfig::default(),
        }
    }
}

/// Sandbox configuration section in daemon.toml (v0.10.16).
///
/// ```toml
/// [sandbox]
/// enabled = true
/// config_path = ".ta/sandbox.toml"
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxSection {
    /// Whether sandbox command validation is active.
    pub enabled: bool,
    /// Path to a sandbox config file (relative to project root).
    /// If not set, uses the built-in `SandboxConfig::default()`.
    pub config_path: Option<String>,
}

/// Lifecycle compaction policy (v0.13.1).
///
/// Compaction ages applied/closed goals from "fat" storage (staging copies,
/// draft packages) down to slim audit-safe summaries, while the
/// `goal-history.jsonl` ledger preserves the essential facts.
///
/// ```toml
/// [lifecycle.compaction]
/// enabled = true
/// compact_after_days = 30
/// discard = ["staging_copy", "draft_package"]
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CompactionConfig {
    /// Whether automatic compaction is enabled (default: true).
    pub enabled: bool,
    /// Age (days) after which applied/closed goals are eligible for compaction (default: 30).
    pub compact_after_days: u32,
    /// What to discard on compaction. Valid values: "staging_copy", "draft_package".
    pub discard: Vec<String>,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            compact_after_days: 30,
            discard: vec!["staging_copy".to_string(), "draft_package".to_string()],
        }
    }
}

/// Lifecycle management configuration section (v0.13.1).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LifecycleConfig {
    /// Compaction policy for applied/closed goals.
    #[serde(default)]
    pub compaction: CompactionConfig,
}

/// Power & sleep management configuration (v0.13.1.1).
///
/// Controls how the daemon behaves when the host machine sleeps or enters
/// low-power mode. Prevents false no-heartbeat alerts on wake and keeps
/// agent goals running through sleep/wake cycles.
///
/// ```toml
/// [power]
/// wake_grace_secs = 60
/// prevent_sleep_during_active_goals = true
/// prevent_app_nap = true
/// connectivity_check_url = "https://api.anthropic.com"
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PowerConfig {
    /// Seconds to extend heartbeat deadlines after waking from sleep (default: 60).
    /// Prevents false no-heartbeat alerts before the agent has had a chance to
    /// resume and emit its first post-wake heartbeat.
    #[serde(default = "default_wake_grace_secs")]
    pub wake_grace_secs: u64,

    /// Whether to hold a power assertion while goals are running (default: true).
    ///
    /// macOS: holds `IOPMAssertionTypePreventUserIdleSystemSleep` via caffeinate.
    /// Linux: holds `systemd-inhibit --what=idle:sleep`.
    /// Windows: calls `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)`.
    #[serde(default = "default_true")]
    pub prevent_sleep_during_active_goals: bool,

    /// Whether to suppress macOS App Nap for the daemon process (default: true).
    /// App Nap throttles background processes not doing visible UI work.
    /// When `prevent_sleep_during_active_goals` is true, App Nap is also suppressed
    /// while goals are running via the same caffeinate invocation.
    #[serde(default = "default_true")]
    pub prevent_app_nap: bool,

    /// URL to ping for connectivity check after waking from sleep (default: Anthropic API).
    /// If unreachable, `ApiConnectionLost` event is emitted and the shell shows a
    /// "waiting for network..." indicator. Restored when reachable again.
    #[serde(default = "default_connectivity_check_url")]
    pub connectivity_check_url: String,
}

fn default_wake_grace_secs() -> u64 {
    60
}

fn default_true() -> bool {
    true
}

fn default_connectivity_check_url() -> String {
    "https://api.anthropic.com".to_string()
}

impl Default for PowerConfig {
    fn default() -> Self {
        Self {
            wake_grace_secs: default_wake_grace_secs(),
            prevent_sleep_during_active_goals: true,
            prevent_app_nap: true,
            connectivity_check_url: default_connectivity_check_url(),
        }
    }
}

/// MCP transport mode (v0.13.2).
///
/// Controls how agents connect to the TA MCP server.
///
/// ```toml
/// [transport]
/// mode = "stdio"   # default — backward-compatible, agent spawned as child process
///
/// # Unix socket (faster IPC, works across container boundaries via mount):
/// mode = "unix"
/// unix_socket_path = ".ta/mcp.sock"
///
/// # TCP (remote agents, optional TLS):
/// mode = "tcp"
/// tcp_addr = "127.0.0.1:7800"
/// auth_token = "secret-bearer-token"
///
/// # Optional TLS for TCP transport:
/// [transport.tls]
/// cert_path = "certs/server.pem"
/// key_path = "certs/server.key"
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TransportMode {
    /// Standard I/O (default). The daemon is launched by the MCP client
    /// as a child process; communication is over stdin/stdout.
    #[default]
    Stdio,
    /// Unix domain socket. The daemon creates a socket file and listens
    /// for MCP clients to connect. Useful for container boundary crossing
    /// (mount the socket path into the container).
    Unix,
    /// TCP socket. The daemon listens on a configurable address/port.
    /// Supports optional TLS and bearer token authentication.
    Tcp,
}

/// TLS certificate configuration for TCP transport (v0.13.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TlsConfig {
    /// Path to PEM-encoded TLS certificate file (server certificate + chain).
    pub cert_path: std::path::PathBuf,
    /// Path to PEM-encoded private key file.
    pub key_path: std::path::PathBuf,
}

/// MCP transport configuration (v0.13.2).
///
/// Selects and configures the transport layer used by the TA MCP server.
/// The default is `stdio` for full backward compatibility.
///
/// Place under `[transport]` in `.ta/daemon.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TransportConfig {
    /// Which transport to use (default: "stdio").
    pub mode: TransportMode,

    /// Unix socket path for `mode = "unix"` (relative to project root or absolute).
    /// Default: `.ta/mcp.sock`
    #[serde(default = "default_unix_socket_path")]
    pub unix_socket_path: String,

    /// TCP listen address for `mode = "tcp"`.
    /// Default: `127.0.0.1:7800`
    #[serde(default = "default_tcp_addr")]
    pub tcp_addr: String,

    /// TLS certificate configuration for `mode = "tcp"`.
    /// When set, the TCP listener uses TLS (encrypted transport).
    /// When absent, TCP is plaintext (suitable for localhost/VPN-protected deployments).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<TlsConfig>,

    /// Bearer token for connection authentication.
    ///
    /// When set, the MCP client must send `Bearer <token>\n` as the first
    /// line of the connection before any MCP messages. The server verifies
    /// the token before proceeding.
    ///
    /// - For `mode = "tcp"`: strongly recommended (especially without TLS).
    /// - For `mode = "unix"`: optional; filesystem permissions provide isolation.
    /// - For `mode = "stdio"`: ignored (process isolation provides security).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
}

fn default_unix_socket_path() -> String {
    ".ta/mcp.sock".to_string()
}

fn default_tcp_addr() -> String {
    "127.0.0.1:7800".to_string()
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            mode: TransportMode::Stdio,
            unix_socket_path: default_unix_socket_path(),
            tcp_addr: default_tcp_addr(),
            tls: None,
            auth_token: None,
        }
    }
}

impl DaemonConfig {
    /// Load config from `.ta/daemon.toml`, falling back to defaults.
    pub fn load(project_root: &Path) -> Self {
        let config_path = project_root.join(".ta").join("daemon.toml");
        if config_path.exists() {
            match std::fs::read_to_string(&config_path) {
                Ok(content) => match toml::from_str(&content) {
                    Ok(config) => return config,
                    Err(e) => {
                        tracing::warn!("Invalid daemon.toml, using defaults: {}", e);
                    }
                },
                Err(e) => {
                    tracing::warn!("Cannot read daemon.toml, using defaults: {}", e);
                }
            }
        }
        Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    pub port: u16,
    pub cors_origins: Vec<String>,
    /// Optional Unix domain socket path for local IPC (v0.10.16).
    /// Set to `""` to use the default `.ta/daemon.sock`, or provide a full path.
    /// Only used on Unix platforms; ignored on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_path: Option<String>,
    /// Optional TLS certificate path for the HTTP API server (v0.14.4).
    ///
    /// When set together with `tls_key_path`, the HTTP API is served over
    /// HTTPS. This is a no-op stub until a transport plugin activates it.
    /// Plugins read this field from `DaemonConfig::server` at startup.
    ///
    /// ```toml
    /// [server]
    /// tls_cert_path = "certs/server.pem"
    /// tls_key_path = "certs/server.key"
    /// ```
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_cert_path: Option<String>,
    /// Optional TLS private key path for the HTTP API server (v0.14.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_key_path: Option<String>,
    /// Serve the web UI at /ui (default: true). Set to false to disable the dashboard (v0.14.8).
    #[serde(default = "default_true")]
    pub web_ui: bool,
    /// Extra `Host` header values the daemon accepts (CR-36), beyond
    /// `localhost`, `*.localhost` and IP literals. Needed when the daemon is
    /// reached through a DNS name (a reverse proxy, a tunnel, a LAN name).
    /// Entries are bare host names without a port.
    ///
    /// ```toml
    /// [server]
    /// allowed_hosts = ["ta.example.com"]
    /// ```
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1".to_string(),
            port: 7700,
            cors_origins: vec!["*".to_string()],
            socket_path: None,
            tls_cert_path: None,
            tls_key_path: None,
            web_ui: true,
            allowed_hosts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    pub require_token: bool,
    /// Skip bearer-token auth for loopback callers. Applies to read-only
    /// routes only; the mutating routes listed in `api::auth::gated_routes`
    /// (approve, deny, apply, command execution, answering an agent question)
    /// need a human credential regardless (see `local_bypass_mutating`).
    pub local_bypass: bool,
    /// Escape hatch: also let loopback callers use the mutating routes without
    /// a human credential. Default `false`. Turning this on lets any process
    /// on this machine, including an agent with a shell, approve and apply its
    /// own drafts through the daemon. Only for throwaway sandboxes.
    #[serde(default)]
    pub local_bypass_mutating: bool,
    /// Named users for `LocalIdentityMiddleware` (v0.14.5).
    ///
    /// When non-empty, authenticated requests are matched against these entries
    /// by hashed bearer token. Use `LocalIdentityMiddleware` when you want
    /// user-level identity without an external SSO provider.
    ///
    /// ```toml
    /// [[auth.users]]
    /// user_id = "alice"
    /// display_name = "Alice Smith"
    /// roles = ["admin"]
    /// token_hash = "sha256:<hex SHA-256 of the bearer token>"
    /// ```
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<LocalUserEntry>,
    /// API key entries for `ApiKeyMiddleware` (v0.14.5).
    ///
    /// Suitable for CI pipelines and service accounts that present a
    /// `ta_key_`-prefixed bearer token.
    ///
    /// ```toml
    /// [[auth.api_keys]]
    /// label = "ci-pipeline"
    /// user_id = "ci"
    /// roles = ["read", "write"]
    /// key_hash = "sha256:<hex SHA-256 of the raw API key>"
    /// ```
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub api_keys: Vec<ApiKeyEntry>,
    /// Peer IP addresses allowed to present `X-Forwarded-For` (v0.17.11.4,
    /// TA-02). Empty by default — every request's locality is decided by
    /// its raw TCP peer address alone, exactly as before this field
    /// existed. Populate this with a reverse proxy's own address (commonly
    /// `127.0.0.1` for a same-host proxy) to have `auth_middleware` trust
    /// *that specific peer's* `X-Forwarded-For` header for the real
    /// client address, instead of treating the proxy's own loopback
    /// connection as "the caller is local." Never set this to a value an
    /// untrusted party could also present as their own peer address.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_proxies: Vec<String>,
    /// Explicit, honestly-named escape hatch for `validate_auth_posture`
    /// (v0.17.11.4, TA-01b) — set `true` to allow the daemon to start
    /// bound to a non-loopback address with `require_token = false`
    /// anyway (e.g. a deliberately open lab/demo instance). Default
    /// `false`: refuse to start in that combination rather than silently
    /// serving full Admin access to the network.
    #[serde(default)]
    pub allow_insecure_bind: bool,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            require_token: false,
            local_bypass: true,
            local_bypass_mutating: false,
            users: Vec::new(),
            api_keys: Vec::new(),
            trusted_proxies: Vec::new(),
            allow_insecure_bind: false,
        }
    }
}

impl AuthConfig {
    /// Build the appropriate `AuthMiddleware` for the current config (v0.14.5).
    ///
    /// Selection order:
    /// 1. If `[[auth.api_keys]]` are configured, return `ApiKeyMiddleware`.
    /// 2. If `[[auth.users]]` are configured, return `LocalIdentityMiddleware`.
    /// 3. Otherwise, return `NoopAuthMiddleware` (local single-user default).
    pub fn build_middleware(&self) -> Box<dyn ta_extension::AuthMiddleware> {
        if !self.api_keys.is_empty() {
            Box::new(ta_extension::ApiKeyMiddleware::new(self.api_keys.clone()))
        } else if !self.users.is_empty() {
            Box::new(ta_extension::LocalIdentityMiddleware::new(
                self.users.clone(),
            ))
        } else {
            Box::new(ta_extension::NoopAuthMiddleware)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandConfig {
    /// Allowed command patterns. Empty = allow all.
    /// Use `denied` to explicitly block specific commands (deny takes precedence).
    pub allowed: Vec<String>,
    /// Denied command patterns. Deny always takes precedence over allowed.
    #[serde(default)]
    pub denied: Vec<String>,
    pub write_commands: Vec<String>,
    pub timeout_secs: u64,
    /// Commands that launch long-running processes (agents, dev loops).
    /// These get `long_timeout_secs` instead of `timeout_secs`.
    pub long_running: Vec<String>,
    /// Timeout for long-running commands like `ta run` and `ta dev` (default: 1 hour).
    pub long_timeout_secs: u64,
    /// Maximum number of concurrent background tasks spawned by `POST /api/cmd` (v0.17.0.9).
    ///
    /// Each long-running command (`ta run`, `ta dev`) spawns a background task that holds
    /// resources until the command completes. Set higher on DGX Spark or multi-core machines.
    ///
    /// Default: 4. Separate from `max_parallel_goals` (concurrent `ta run` goals) and
    /// `max_sessions` (interactive agent sessions) — do not collapse these.
    #[serde(default = "default_max_background_tasks")]
    pub max_background_tasks: usize,
}

fn default_max_background_tasks() -> usize {
    4
}

impl CommandConfig {
    /// Get the unified AccessFilter for this command config.
    pub fn access_filter(&self) -> AccessFilter {
        AccessFilter::new(self.allowed.clone(), self.denied.clone())
    }
}

impl Default for CommandConfig {
    fn default() -> Self {
        Self {
            allowed: vec![
                "*".to_string(), // All commands allowed by default for local human operator.
            ],
            denied: vec![],
            write_commands: vec![
                "ta draft approve *".to_string(),
                "ta draft deny *".to_string(),
                "ta draft apply *".to_string(),
                "ta goal start *".to_string(),
                "ta run *".to_string(),
                "ta dev *".to_string(),
                "ta init *".to_string(),
                "ta release run *".to_string(),
            ],
            timeout_secs: 120,
            long_running: vec![
                "ta run *".to_string(),
                "run *".to_string(),
                "ta dev *".to_string(),
                "dev *".to_string(),
                "ta plan from *".to_string(),
                "plan from *".to_string(),
                "ta release run *".to_string(),
                "release *".to_string(),
                "ta draft apply *".to_string(),
                "draft apply *".to_string(),
            ],
            long_timeout_secs: 3600,
            max_background_tasks: default_max_background_tasks(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub max_sessions: usize,
    pub idle_timeout_secs: u64,
    pub default_agent: String,
    /// Baseline default agent for goal execution (`ta run`), added in
    /// v0.17.0.12.12 as the minimum viable slice of the `Switch` action
    /// (`docs/design/ta-action-reference.md`).
    ///
    /// Resolution order: `--agent` CLI flag (highest) → workflow YAML
    /// `agent_framework` → this field (falls back to the legacy
    /// `default_framework` field below if unset) → hardcoded `"claude-code"`
    /// fallback. Full per-workload/workflow/persona tiers and `agent = "auto"`
    /// land in v0.17.0.12.13 on top of this baseline.
    ///
    /// Example in daemon.toml:
    ///   [agent]
    ///   default = "codex"
    #[serde(default)]
    pub default: String,
    /// Default agent framework for goal execution (`ta run`).
    ///
    /// Legacy field, superseded by `default` above but still honored for
    /// backward compatibility when `default` is unset.
    /// Resolution order: goal --agent flag → workflow agent_framework → this field → "claude-code".
    ///
    /// Example in daemon.toml:
    ///   [agent]
    ///   default_framework = "codex"
    #[serde(default = "default_framework")]
    pub default_framework: String,
    /// Framework to use for automated QA / review goals (e.g., v0.13.7 workflow steps).
    ///
    /// When a workflow's stage specifies `role.type = "qa"` and no explicit framework is
    /// configured for that role, this framework is used.
    ///
    /// Example: `qa_framework = "qwen-coder"` runs QA checks on a fast local model.
    #[serde(default = "default_qa_framework")]
    pub qa_framework: String,
    /// Agent for shell Q&A sessions (natural language questions in `ta shell`).
    /// Defaults to `"claude-code"` — must be a prompt-capable agent, not a framework.
    /// Separate from `default_agent` which is used for goal execution (`ta run`).
    #[serde(default = "default_qa_agent")]
    pub qa_agent: String,
    /// Timeout for agent prompt responses (default: 300s / 5 minutes).
    /// Agent LLM calls can take minutes — this is separate from the command timeout.
    pub timeout_secs: u64,
    /// Agent-level tool access control (v0.10.16).
    /// Restricts which MCP tools agents can invoke.
    #[serde(default)]
    pub tool_access: AgentToolAccess,
    /// Maximum concurrent parallel agent sessions in the web shell (v0.11.5 item 16).
    /// Each /parallel command spawns one session. Default: 3.
    #[serde(default = "default_max_parallel_sessions")]
    pub max_parallel_sessions: usize,
    /// Idle timeout for parallel sessions in seconds (v0.11.5 item 16).
    /// Sessions exceeding this idle time are auto-closed. Default: 1800 (30 min).
    #[serde(default = "default_parallel_idle_timeout_secs")]
    pub parallel_idle_timeout_secs: u64,
    /// Trusted binary paths for agent commands (v0.17.0.9).
    ///
    /// Maps an agent command name to its absolute trusted path. Before spawning,
    /// TA resolves the command via `which` and compares it to the stored path.
    /// If they differ, the spawn is aborted with an actionable error.
    ///
    /// ```toml
    /// [agent.trusted_binaries]
    /// claude = "/home/user/.nvm/versions/node/v22.0.0/bin/claude"
    /// codex  = "/usr/local/bin/codex"
    /// ```
    ///
    /// Omitting an entry means no check is performed for that command.
    #[serde(default)]
    pub trusted_binaries: std::collections::HashMap<String, String>,
}

fn default_framework() -> String {
    "claude-code".to_string()
}

fn default_qa_framework() -> String {
    "claude-code".to_string()
}

fn default_qa_agent() -> String {
    "claude-code".to_string()
}

fn default_max_parallel_sessions() -> usize {
    3
}

fn default_parallel_idle_timeout_secs() -> u64 {
    1800
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_sessions: 3,
            idle_timeout_secs: 3600,
            default_agent: "claude-code".to_string(),
            default: String::new(),
            default_framework: "claude-code".to_string(),
            qa_framework: "claude-code".to_string(),
            qa_agent: "claude-code".to_string(),
            timeout_secs: 300,
            tool_access: AgentToolAccess::default(),
            max_parallel_sessions: default_max_parallel_sessions(),
            parallel_idle_timeout_secs: default_parallel_idle_timeout_secs(),
            trusted_binaries: std::collections::HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingConfig {
    pub use_shell_config: bool,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            use_shell_config: true,
        }
    }
}

/// Routing configuration from `.ta/shell.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    #[serde(default)]
    pub routes: Vec<RouteEntry>,
    #[serde(default)]
    pub shortcuts: Vec<ShortcutEntry>,
    /// Known `ta` subcommands. Bare words matching these are auto-prefixed
    /// with `ta ` so users can type `run ...` instead of `ta run ...`.
    #[serde(default = "default_ta_subcommands")]
    pub ta_subcommands: Vec<String>,
}

fn default_ta_subcommands() -> Vec<String> {
    [
        "goal",
        "draft",
        "audit",
        "run",
        "session",
        "plan",
        "context",
        "credentials",
        "events",
        "token",
        "dev",
        "setup",
        "init",
        "agent",
        "adapter",
        "release",
        "office",
        "plugin",
        "workflow",
        "policy",
        "config",
        "gc",
        "status",
        "serve",
        "sync",
        "verify",
        "conversation",
        "compression",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            routes: vec![
                RouteEntry {
                    prefix: "ta ".to_string(),
                    command: "ta".to_string(),
                    args: vec![],
                    strip_prefix: true,
                },
                RouteEntry {
                    prefix: "git ".to_string(),
                    command: "git".to_string(),
                    args: vec![],
                    strip_prefix: true,
                },
                RouteEntry {
                    prefix: "vcs ".to_string(),
                    command: "git".to_string(),
                    args: vec![],
                    strip_prefix: true,
                },
                RouteEntry {
                    prefix: "!".to_string(),
                    command: "sh".to_string(),
                    args: vec!["-c".to_string()],
                    strip_prefix: true,
                },
            ],
            shortcuts: vec![
                ShortcutEntry {
                    r#match: "approve".to_string(),
                    expand: "ta draft approve".to_string(),
                    bare_only: false,
                },
                ShortcutEntry {
                    r#match: "deny".to_string(),
                    expand: "ta draft deny".to_string(),
                    bare_only: false,
                },
                ShortcutEntry {
                    r#match: "view".to_string(),
                    expand: "ta draft view".to_string(),
                    bare_only: false,
                },
                ShortcutEntry {
                    r#match: "apply".to_string(),
                    expand: "ta draft apply".to_string(),
                    bare_only: false,
                },
                ShortcutEntry {
                    r#match: "status".to_string(),
                    expand: "ta status".to_string(),
                    bare_only: false,
                },
                ShortcutEntry {
                    r#match: "plan".to_string(),
                    expand: "ta plan list".to_string(),
                    bare_only: true,
                },
                ShortcutEntry {
                    r#match: "goals".to_string(),
                    expand: "ta goal list".to_string(),
                    bare_only: true,
                },
                ShortcutEntry {
                    r#match: "drafts".to_string(),
                    expand: "ta draft list".to_string(),
                    bare_only: true,
                },
                ShortcutEntry {
                    r#match: "release".to_string(),
                    expand: "ta release run --yes".to_string(),
                    bare_only: true,
                },
            ],
            ta_subcommands: default_ta_subcommands(),
        }
    }
}

impl ShellConfig {
    /// Load from `.ta/shell.toml`, falling back to defaults.
    pub fn load(project_root: &Path) -> Self {
        let config_path = project_root.join(".ta").join("shell.toml");
        if config_path.exists() {
            match std::fs::read_to_string(&config_path) {
                Ok(content) => match toml::from_str(&content) {
                    Ok(config) => return config,
                    Err(e) => {
                        tracing::warn!("Invalid shell.toml, using defaults: {}", e);
                    }
                },
                Err(e) => {
                    tracing::warn!("Cannot read shell.toml, using defaults: {}", e);
                }
            }
        }
        Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteEntry {
    pub prefix: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub strip_prefix: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortcutEntry {
    pub r#match: String,
    pub expand: String,
    /// When true, only fire for a bare word with no trailing text.
    /// If the user types `<match> <rest>`, routing falls through to
    /// `ta_subcommands`, building `ta <match> <rest>` instead.
    /// Use for shortcuts that expand to a terminal command (e.g. `ta plan list`)
    /// where the user may also type explicit subcommands (`plan status`).
    #[serde(default)]
    pub bare_only: bool,
}

/// Channel delivery configuration for external question routing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelsConfig {
    /// Default channels to deliver questions to when no routing hints are specified.
    /// Empty means questions are only available via the HTTP API / ta shell.
    pub default_channels: Vec<String>,
    pub slack: Option<SlackChannelConfig>,
    pub discord: Option<DiscordChannelConfig>,
    pub email: Option<EmailChannelConfig>,
    /// External channel plugins (v0.10.2).
    /// Each entry registers an out-of-process plugin via JSON-over-stdio or HTTP.
    #[serde(default)]
    pub external: Vec<ExternalChannelEntry>,
    /// Global channel access control (v0.10.16).
    /// Restricts which users/roles can interact with TA through channels.
    #[serde(default)]
    pub access_control: ChannelAccessControl,
    /// Discord listener auto-launch configuration (v0.12.1).
    ///
    /// When set, the daemon auto-starts `ta-channel-discord --listen` and
    /// monitors its health, restarting on crash.
    ///
    /// ```toml
    /// [channels.discord_listener]
    /// enabled = true
    /// # Optional: override the binary name (default: "ta-channel-discord")
    /// # binary = "ta-channel-discord"
    /// # Optional: extra env vars for the listener process
    /// # env = { TA_DISCORD_PREFIX = "bot " }
    /// ```
    #[serde(default)]
    pub discord_listener: DiscordListenerConfig,
}

/// Configuration for the daemon-managed Discord listener process (v0.12.1).
///
/// When `enabled = true` and `"discord"` is in `default_channels`, the daemon
/// spawns `ta-channel-discord --listen` and restarts it if it crashes.
///
/// The listener process inherits the daemon's environment, so
/// `TA_DISCORD_TOKEN` and `TA_DISCORD_CHANNEL_ID` must be set in the
/// daemon's environment (or in the system service unit file).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscordListenerConfig {
    /// Whether to auto-start the Discord listener. Default: false (opt-in).
    pub enabled: bool,
    /// Binary name or path. Defaults to `"ta-channel-discord"` (must be on PATH
    /// or in `.ta/plugins/channels/discord/`).
    #[serde(default = "default_discord_binary")]
    pub binary: String,
    /// Seconds between restart attempts after a crash. Default: 10.
    #[serde(default = "default_restart_delay_secs")]
    pub restart_delay_secs: u64,
    /// Maximum consecutive restarts before giving up. 0 = unlimited.
    #[serde(default = "default_max_restarts")]
    pub max_restarts: u32,
    /// Number of consecutive exit-code-1 failures before the manager writes a
    /// crash-state file to `.ta/discord-crash-state.json` (v0.16.1.8).
    ///
    /// The crash-state file captures the last 10 lines of stderr so `ta doctor`
    /// can diagnose the root cause (stale PID, missing env var, auth failure, etc.).
    /// Set to 0 to disable crash-state writing. Default: 5.
    #[serde(default = "default_restart_fail_threshold")]
    pub restart_fail_threshold: u32,
}

fn default_discord_binary() -> String {
    "ta-channel-discord".to_string()
}

fn default_restart_delay_secs() -> u64 {
    10
}

fn default_max_restarts() -> u32 {
    0 // unlimited by default
}

fn default_restart_fail_threshold() -> u32 {
    5
}

impl Default for DiscordListenerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            binary: default_discord_binary(),
            restart_delay_secs: default_restart_delay_secs(),
            max_restarts: default_max_restarts(),
            restart_fail_threshold: default_restart_fail_threshold(),
        }
    }
}

/// Inline external channel plugin configuration in daemon.toml.
///
/// ```toml
/// [[channels.external]]
/// name = "teams"
/// command = "ta-channel-teams"
/// protocol = "json-stdio"
///
/// [[channels.external]]
/// name = "pagerduty"
/// protocol = "http"
/// deliver_url = "https://my-service.com/ta/deliver"
/// auth_token_env = "TA_PAGERDUTY_TOKEN"
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalChannelEntry {
    /// Plugin name (used for routing, e.g., "teams", "pagerduty").
    pub name: String,
    /// Command to spawn (for json-stdio protocol).
    #[serde(default)]
    pub command: Option<String>,
    /// Additional arguments for the command.
    #[serde(default)]
    pub args: Vec<String>,
    /// Protocol: "json-stdio" or "http".
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// URL to POST questions to (for http protocol).
    #[serde(default)]
    pub deliver_url: Option<String>,
    /// Environment variable name containing an auth token.
    #[serde(default)]
    pub auth_token_env: Option<String>,
    /// Timeout in seconds (default: 30).
    #[serde(default = "default_plugin_timeout")]
    pub timeout_secs: u64,
    /// Per-channel access control (v0.10.16). Overrides global channel access control.
    #[serde(default)]
    pub access_control: Option<ChannelAccessControl>,
}

fn default_protocol() -> String {
    "json-stdio".to_string()
}

fn default_plugin_timeout() -> u64 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlackChannelConfig {
    pub bot_token: String,
    pub channel_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordChannelConfig {
    pub bot_token: String,
    pub channel_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailChannelConfig {
    pub send_endpoint: String,
    pub api_key: String,
    pub from_address: String,
    pub to_address: String,
}

/// Channel-level access control (v0.10.16, item 12).
///
/// Restricts which users and roles can interact with TA through external
/// channels (Slack, Discord, email, etc.). Uses the same deny-takes-precedence
/// semantics as `AccessFilter`.
///
/// ```toml
/// [channels.access_control]
/// allowed_users = ["U12345", "U67890"]
/// denied_users = ["U99999"]
/// allowed_roles = ["admin", "reviewer"]
/// denied_roles = ["guest"]
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelAccessControl {
    /// Users explicitly allowed. Empty = allow all (subject to deny list).
    pub allowed_users: Vec<String>,
    /// Users explicitly denied (takes precedence over allowed).
    pub denied_users: Vec<String>,
    /// Roles explicitly allowed. Empty = allow all (subject to deny list).
    pub allowed_roles: Vec<String>,
    /// Roles explicitly denied (takes precedence over allowed).
    pub denied_roles: Vec<String>,
}

impl ChannelAccessControl {
    /// Check whether a user is permitted based on their user_id and roles.
    ///
    /// Logic (deny takes precedence):
    ///   1. If user_id matches any denied_users → false
    ///   2. If any role matches denied_roles → false
    ///   3. If allowed_users is non-empty and user_id is not in it → false
    ///   4. If allowed_roles is non-empty and no role matches → false
    ///   5. Otherwise → true
    pub fn permits(&self, user_id: &str, roles: &[String]) -> bool {
        // Deny takes precedence.
        if self.denied_users.iter().any(|u| u == user_id) {
            return false;
        }
        if roles.iter().any(|r| self.denied_roles.contains(r)) {
            return false;
        }
        // Check allowed users.
        if !self.allowed_users.is_empty() && !self.allowed_users.iter().any(|u| u == user_id) {
            return false;
        }
        // Check allowed roles.
        if !self.allowed_roles.is_empty() && !roles.iter().any(|r| self.allowed_roles.contains(r)) {
            return false;
        }
        true
    }

    /// Returns true if no access control is configured (all users/roles permitted).
    pub fn is_unrestricted(&self) -> bool {
        self.allowed_users.is_empty()
            && self.denied_users.is_empty()
            && self.allowed_roles.is_empty()
            && self.denied_roles.is_empty()
    }
}

impl ChannelsConfig {
    /// The access control that applies to commands arriving from `channel`.
    ///
    /// A per-channel `[[channels.external]] access_control` wins when the entry's
    /// name matches `channel` (case-insensitive). Otherwise the global
    /// `[channels.access_control]` applies, including for channels with no entry.
    pub fn access_control_for(&self, channel: &str) -> &ChannelAccessControl {
        self.external
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(channel))
            .and_then(|e| e.access_control.as_ref())
            .unwrap_or(&self.access_control)
    }
}

/// Agent-level tool access control (v0.10.16, item 13).
///
/// Configures which MCP tools an agent is allowed or denied from using.
/// Applied per-agent via agent config YAML or daemon.toml.
///
/// ```toml
/// [agent.tool_access]
/// allowed_tools = ["ta_fs_read", "ta_fs_list", "ta_context"]
/// denied_tools = ["ta_fs_write"]
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentToolAccess {
    /// MCP tools the agent is allowed to call. Empty = allow all.
    pub allowed_tools: Vec<String>,
    /// MCP tools the agent is denied from calling. Deny takes precedence.
    pub denied_tools: Vec<String>,
}

impl AgentToolAccess {
    /// Create an access filter from the tool access configuration.
    #[allow(dead_code)] // Public API for gateway tool validation wiring (v0.11+).
    pub fn as_filter(&self) -> AccessFilter {
        AccessFilter::new(self.allowed_tools.clone(), self.denied_tools.clone())
    }
}

// Token record and scope types live in `ta-credentials` so `ta token` (which
// mints and revokes service-account tokens) and the daemon share one format.
pub use ta_credentials::daemon_tokens::{TokenRecord, TokenScope};

/// Manages bearer tokens stored in `daemon-tokens.json` in the per-user TA
/// state directory (outside the project tree; v0.17.0.9). An old-location
/// `.ta/daemon-tokens.json` is still read, with a warning, in the default
/// posture until `ta doctor --fix` moves it.
///
/// Uses an in-process `Mutex<Vec<TokenRecord>>` cache so `validate()` does not
/// hit disk on every request. Writes use atomic rename (write-to-tmp + rename)
/// for crash safety and to eliminate the TOCTOU race on concurrent creates.
pub struct TokenStore {
    tokens_path: PathBuf,
    /// In-process cache. `None` means the cache has not been loaded yet.
    cache: std::sync::Arc<std::sync::Mutex<TokenCache>>,
}

/// Cached records plus the on-disk stamp they were read at, so tokens minted
/// or revoked by `ta token` while the daemon runs take effect without a
/// restart.
#[derive(Default)]
struct TokenCache {
    records: Option<Vec<TokenRecord>>,
    stamp: Option<(std::time::SystemTime, u64)>,
}

impl Clone for TokenStore {
    fn clone(&self) -> Self {
        Self {
            tokens_path: self.tokens_path.clone(),
            cache: self.cache.clone(),
        }
    }
}

impl TokenStore {
    pub fn new(project_root: &Path) -> Self {
        let store = Self {
            tokens_path: Self::resolve_path(project_root),
            cache: std::sync::Arc::new(std::sync::Mutex::new(TokenCache::default())),
        };
        // Read once at startup so a refused plaintext entry is logged now,
        // with the migration command, not on the first request.
        let _ = store.load();
        store
    }

    #[cfg(test)]
    fn with_path(tokens_path: PathBuf) -> Self {
        Self {
            tokens_path,
            cache: std::sync::Arc::new(std::sync::Mutex::new(TokenCache::default())),
        }
    }

    fn resolve_path(project_root: &Path) -> PathBuf {
        use ta_credentials::state::{resolve_moved_path, MovedItem, ProjectState, StateLocator};
        let locator = match StateLocator::from_env() {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(
                    project = %project_root.display(),
                    error = %e,
                    "could not resolve the TA state directory; falling back to the project path for daemon tokens"
                );
                return project_root.join(".ta").join("daemon-tokens.json");
            }
        };
        match ProjectState::open(project_root, &locator) {
            Ok(ps) => match resolve_moved_path(&ps, MovedItem::DaemonTokens) {
                Ok(path) => path,
                Err(e) => {
                    // An old-location file exists: do NOT read it (any posture).
                    tracing::error!(error = %e, "daemon API tokens unavailable");
                    MovedItem::DaemonTokens.new_path(&ps)
                }
            },
            Err(e) => {
                tracing::error!(
                    project = %project_root.display(),
                    error = %e,
                    "could not open the TA state directory; falling back to the project path for daemon tokens"
                );
                project_root.join(".ta").join("daemon-tokens.json")
            }
        }
    }

    fn disk_stamp(&self) -> Option<(std::time::SystemTime, u64)> {
        std::fs::metadata(&self.tokens_path)
            .ok()
            .and_then(|m| m.modified().ok().map(|t| (t, m.len())))
    }

    /// Load all tokens. Served from the cache unless the file changed on disk
    /// (a `stat` per call), so `ta token create/revoke` apply immediately.
    pub fn load(&self) -> Vec<TokenRecord> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let stamp = self.disk_stamp();
        if let Some(cached) = guard.records.as_ref() {
            if guard.stamp == stamp {
                return cached.clone();
            }
        }
        let tokens = self.load_from_disk();
        guard.records = Some(tokens.clone());
        guard.stamp = stamp;
        tokens
    }

    /// The records the daemon verifies against. An old plaintext entry is
    /// skipped (it never authenticates) and reported at error level with the
    /// exact command that fixes it; the hashed entries keep working.
    fn load_from_disk(&self) -> Vec<TokenRecord> {
        match ta_credentials::daemon_tokens::load_file_for_verify(&self.tokens_path) {
            Ok((records, refusal)) => {
                if let Some(refusal) = refusal {
                    tracing::error!(
                        path = %self.tokens_path.display(),
                        command = ta_credentials::daemon_tokens::MIGRATE_COMMAND,
                        "{refusal}"
                    );
                }
                records
            }
            Err(e) => {
                tracing::error!(
                    path = %self.tokens_path.display(),
                    error = %e,
                    "daemon token file unreadable; no bearer tokens will be accepted until it is fixed"
                );
                vec![]
            }
        }
    }

    /// The records a writer must start from: the strict read, so a file that
    /// holds a plaintext entry (or is unreadable) is never rewritten from a
    /// partial view of it.
    fn load_for_write(&self) -> std::io::Result<Vec<TokenRecord>> {
        ta_credentials::daemon_tokens::load_file(&self.tokens_path).map_err(std::io::Error::other)
    }

    /// Persist `records` (digest-only for minted entries) and refresh the cache.
    fn write_locked(
        &self,
        guard: &mut TokenCache,
        records: Vec<TokenRecord>,
    ) -> std::io::Result<()> {
        ta_credentials::daemon_tokens::save_file(&self.tokens_path, &records)?;
        guard.stamp = self.disk_stamp();
        guard.records = Some(records);
        Ok(())
    }

    /// Write tokens to disk atomically (tmp + rename) and update the cache.
    #[allow(dead_code)]
    pub fn save(&self, tokens: &[TokenRecord]) -> std::io::Result<()> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        self.write_locked(&mut guard, tokens.to_vec())
    }

    /// Mint a token. Only the SHA-256 digest is persisted; the returned
    /// record carries the plaintext in `token` (in memory only) so the caller
    /// can show it once.
    #[allow(dead_code)]
    pub fn create(&self, scope: TokenScope, label: Option<String>) -> std::io::Result<TokenRecord> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut records = self.load_for_write()?;

        let (stored, secret) = ta_credentials::daemon_tokens::mint(scope, label, None);
        records.push(stored.clone());
        self.write_locked(&mut guard, records)?;

        let mut out = stored;
        out.token = secret;
        Ok(out)
    }

    /// Validate a token string and return its record if it is known, not
    /// expired and not revoked. Digests are compared in constant time.
    pub fn validate(&self, token: &str) -> Option<TokenRecord> {
        let records = self.load();
        ta_credentials::daemon_tokens::verify(&records, token, chrono::Utc::now()).cloned()
    }

    /// Remove the record whose secret is `token`.
    #[allow(dead_code)]
    pub fn revoke(&self, token: &str) -> std::io::Result<bool> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut records = self.load_for_write()?;
        let len_before = records.len();
        records.retain(|t| !t.matches(token));
        if records.len() < len_before {
            self.write_locked(&mut guard, records)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Invalidate the in-process cache, forcing the next `load()` to re-read from disk.
    #[allow(dead_code)]
    pub fn invalidate_cache(&self) {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.records = None;
        guard.stamp = None;
    }
}

/// Validate a `connectivity_check_url` against SSRF attack vectors (v0.17.0.9).
///
/// Accepts only HTTPS URLs with public (non-private) host addresses.
/// Returns `Ok(())` if the URL is safe or empty (empty = check disabled).
/// Returns `Err(reason)` if the URL is unsafe.
///
/// Rejected patterns:
/// - `http://` (must be HTTPS)
/// - RFC 1918 private: 10.x, 172.16-31.x, 192.168.x
/// - Loopback: 127.x, ::1
/// - Link-local: 169.254.x
/// - `localhost` hostname
pub fn validate_connectivity_url(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Ok(()); // Empty = disabled, not an error.
    }
    if !url.starts_with("https://") {
        return Err(format!(
            "connectivity_check_url '{}' must use HTTPS (got {}). \
             Plain HTTP is rejected to prevent SSRF attacks.",
            url,
            url.split("://").next().unwrap_or("unknown scheme")
        ));
    }
    // Extract hostname from https://host[:port]/path
    let host = url
        .strip_prefix("https://")
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");

    if host.eq_ignore_ascii_case("localhost") {
        return Err(format!(
            "connectivity_check_url '{}' resolves to localhost — rejected to prevent SSRF. \
             Use a public HTTPS endpoint (e.g., https://api.anthropic.com).",
            url
        ));
    }

    // Parse as IPv4 to check private/loopback ranges.
    if let Ok(addr) = host.parse::<std::net::IpAddr>() {
        match addr {
            std::net::IpAddr::V4(v4) => {
                let octets = v4.octets();
                let is_private = octets[0] == 10
                    || (octets[0] == 172 && (16..=31).contains(&octets[1]))
                    || (octets[0] == 192 && octets[1] == 168)
                    || octets[0] == 127
                    || (octets[0] == 169 && octets[1] == 254);
                if is_private {
                    return Err(format!(
                        "connectivity_check_url '{}' resolves to a private/loopback address — \
                         rejected to prevent SSRF. Use a public HTTPS endpoint.",
                        url
                    ));
                }
            }
            std::net::IpAddr::V6(v6) => {
                if v6.is_loopback() {
                    return Err(format!(
                        "connectivity_check_url '{}' is a loopback IPv6 address — rejected.",
                        url
                    ));
                }
            }
        }
    }

    Ok(())
}

/// Refuses (unlike `validate_connectivity_url`'s warn-only posture — this
/// gap is a live admin-access exposure, not an optional watchdog feature)
/// the combination of a non-loopback `[server] bind` with `[auth]
/// require_token = false` (v0.17.11.4, TA-01b). That combination serves
/// the daemon's full API — including draft apply, which writes to the real
/// project — to anyone who can reach the bound port with zero
/// authentication. `allow_insecure_bind = true` is the explicit, honestly-
/// named escape hatch for a deliberately open instance.
pub fn validate_auth_posture(server: &ServerConfig, auth: &AuthConfig) -> Result<(), String> {
    if auth.allow_insecure_bind {
        return Ok(());
    }
    let is_loopback_bind = server
        .bind
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or_else(|_| server.bind.eq_ignore_ascii_case("localhost"));
    if !is_loopback_bind && !auth.require_token {
        return Err(format!(
            "[server] bind = \"{bind}\" is not loopback-only, but [auth] require_token = false. \
             This would serve the full daemon API — including draft apply, which writes to the \
             real project — to anyone who can reach {bind}:{port} with zero authentication. Fix \
             by either setting [auth] require_token = true (and creating a token with `ta token \
             create`), or setting [server] bind back to \"127.0.0.1\" for local-only use. If this \
             is a deliberately open instance, set [auth] allow_insecure_bind = true to proceed \
             anyway.",
            bind = server.bind,
            port = server.port
        ));
    }
    Ok(())
}

/// Applies the command-line port flags to `server` and returns the port the
/// optional separate legacy web UI should bind, refusing any combination
/// that would bind two listeners on one port.
///
/// The rule is deliberately simple:
/// - `--port N` sets the API port (it overrides `[server] port`). The web
///   dashboard is already served by the API listener at `/ui`, so `--port`
///   alone always means exactly ONE listener.
/// - `--web-port M` (or the gateway's `web_ui_port`) additionally starts the
///   separate legacy web UI on M, which must differ from the API port.
///
/// Before this existed, `ta daemon start --port N` forwarded N as
/// `--web-port`, so the API (still on `[server] port`) and the legacy web UI
/// both bound N whenever daemon.toml also said N, and the daemon died with
/// "Address already in use".
pub fn apply_port_flags(
    server: &mut ServerConfig,
    api_port: Option<u16>,
    web_port: Option<u16>,
) -> Result<Option<u16>, String> {
    if let Some(p) = api_port {
        server.port = p;
    }
    if let Some(w) = web_port {
        if w == server.port {
            let api_source = if api_port.is_some() {
                "--port"
            } else {
                "[server] port in .ta/daemon.toml"
            };
            return Err(format!(
                "Two listeners are configured on port {w}: the daemon API ({api_source} = {}) \
                 and the separate legacy web UI (--web-port, or web_ui_port in the gateway \
                 config, = {w}). Only one process can bind a port. The API already serves the \
                 dashboard at http://{}:{}/ui, so the usual fix is to drop --web-port. \
                 Otherwise give the two settings different ports.",
                server.port, server.bind, server.port
            ));
        }
    }
    Ok(web_port)
}

/// Experimental feature flags — all default `false`.
///
/// Add `[experimental]` to `.ta/config.toml` to opt in:
///
/// ```toml
/// [experimental]
/// ollama_agent = true
/// sandbox = true
/// ```
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ExperimentalConfig {
    /// Enable the `ta-agent-ollama` agent backend (v0.13.16 preview).
    ///
    /// ta-agent-ollama is an experimental local model agent. Tool call
    /// parsing and CoT fallback behavior have not been validated against
    /// real Ollama instances. Expect rough edges.
    pub ollama_agent: bool,

    /// Enable macOS sandbox-exec / Linux bwrap sandbox enforcement (v0.14.0 preview).
    ///
    /// Sandbox profiles are coarse and may block legitimate agent operations
    /// (e.g., network to localhost:11434 for Ollama). Test thoroughly before
    /// enabling in workflows where agent actions must reach local services.
    pub sandbox: bool,
}

impl ExperimentalConfig {
    /// Returns true if any experimental feature is enabled.
    pub fn any_enabled(&self) -> bool {
        self.ollama_agent || self.sandbox
    }
}

/// Per-optimizer plugin configuration for `[compression.plugin]` in `daemon.toml`.
///
/// Defines the process to spawn as the compression proxy. headroom is the
/// built-in default; any HTTP proxy can be substituted via `command`/`args`/`env`
/// without changing daemon code.
///
/// ```toml
/// [compression.plugin]
/// name             = "headroom"
/// command          = "headroom"
/// args             = ["proxy", "--port", "8787"]
/// proxy_base_url   = "http://127.0.0.1:8787"
/// health_endpoint  = "http://127.0.0.1:8787/health"
/// env              = { HEADROOM_LEARN = "false" }
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PromptOptimizerPluginConfig {
    /// Human-readable plugin name (used in logs and `ta compression plugin show`).
    #[serde(default = "default_plugin_name")]
    pub name: String,
    /// Binary to spawn, resolved by the OS via PATH.
    #[serde(default = "default_plugin_command")]
    pub command: String,
    /// Arguments passed to the binary.
    #[serde(default = "default_plugin_args")]
    pub args: Vec<String>,
    /// Base URL injected as `ANTHROPIC_BASE_URL` in agent environments.
    #[serde(default = "default_proxy_base_url")]
    pub proxy_base_url: String,
    /// HTTP endpoint polled for liveness checks.
    #[serde(default = "default_health_endpoint")]
    pub health_endpoint: String,
    /// Extra environment variables forwarded to the plugin process.
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
}

fn default_plugin_name() -> String {
    "headroom".to_string()
}
fn default_plugin_command() -> String {
    "headroom".to_string()
}
fn default_plugin_args() -> Vec<String> {
    vec![
        "proxy".to_string(),
        "--port".to_string(),
        "8787".to_string(),
    ]
}
fn default_proxy_base_url() -> String {
    "http://127.0.0.1:8787".to_string()
}
fn default_health_endpoint() -> String {
    "http://127.0.0.1:8787/health".to_string()
}

impl Default for PromptOptimizerPluginConfig {
    fn default() -> Self {
        let mut env = std::collections::HashMap::new();
        env.insert("HEADROOM_LEARN".to_string(), "false".to_string());
        Self {
            name: default_plugin_name(),
            command: default_plugin_command(),
            args: default_plugin_args(),
            proxy_base_url: default_proxy_base_url(),
            health_endpoint: default_health_endpoint(),
            env,
        }
    }
}

/// Context compression configuration (v0.17.0.7).
///
/// Controls the optimizer proxy that compresses tool outputs, logs, and file
/// reads before they reach the Anthropic API, reducing token consumption by
/// 60–95%.  Enabled by default for `claude-code`; off by default for other
/// frameworks.
///
/// `headroom_learn` is always overridden to `false` in TA-managed runs to
/// prevent headroom from modifying `CLAUDE.md` (TA owns that file through its
/// CLAUDE.md injection/backup/restore cycle).
///
/// Use `[compression.plugin]` to replace headroom with a custom optimizer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressionConfig {
    /// Whether context compression is active (default: true).
    ///
    /// When false, the headroom supervisor is not started and
    /// `ANTHROPIC_BASE_URL` is not set for any agent.
    #[serde(default = "default_compression_enabled")]
    pub enabled: bool,

    /// Port the headroom proxy listens on (default: 8787).
    #[serde(default = "default_compression_port")]
    pub port: u16,

    /// Compression algorithms to use, in priority order (default: smart-crusher,
    /// code-compressor, kompress).  Passed to `headroom proxy --algorithms`.
    #[serde(default = "default_compression_algorithms")]
    pub algorithms: Vec<String>,

    /// Whether to activate headroom's cache-aligner to stabilize prompt prefixes
    /// for provider KV cache hits (default: true).
    #[serde(default = "default_compression_cache_aligner")]
    pub cache_aligner: bool,

    /// Whether headroom may learn from failed sessions and modify CLAUDE.md
    /// (default: false, always forced false in TA-managed runs).
    ///
    /// TA owns the CLAUDE.md lifecycle (inject on run start, restore before diff).
    /// Any headroom-driven mutation would be lost on restore or cause a spurious diff.
    /// This field is preserved in config so it can be serialised, but the daemon
    /// always enforces `false` regardless of what is written here.
    #[serde(default)]
    pub headroom_learn: bool,

    /// Per-agent opt-in / opt-out map.
    ///
    /// Keys are agent framework names (e.g. `"claude-code"`, `"codex"`).
    /// Values are `true` (enable) or `false` (disable).
    ///
    /// Agents not listed here use the framework default:
    ///   - `"claude-code"` → true (enabled by default)
    ///   - all others → false (disabled by default)
    #[serde(default = "default_per_agent")]
    pub per_agent: std::collections::HashMap<String, bool>,

    /// Plugin configuration (v0.17.0.10).
    ///
    /// When absent, defaults to the headroom built-in using the `port` field.
    /// Set `[compression.plugin]` to use a different optimizer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PromptOptimizerPluginConfig>,
}

fn default_compression_enabled() -> bool {
    true
}

fn default_compression_port() -> u16 {
    8787
}

fn default_compression_algorithms() -> Vec<String> {
    vec![
        "smart-crusher".to_string(),
        "code-compressor".to_string(),
        "kompress".to_string(),
    ]
}

fn default_compression_cache_aligner() -> bool {
    true
}

fn default_per_agent() -> std::collections::HashMap<String, bool> {
    let mut m = std::collections::HashMap::new();
    m.insert("claude-code".to_string(), true);
    m.insert("codex".to_string(), false);
    m
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            enabled: default_compression_enabled(),
            port: default_compression_port(),
            algorithms: default_compression_algorithms(),
            cache_aligner: default_compression_cache_aligner(),
            headroom_learn: false,
            per_agent: default_per_agent(),
            plugin: None,
        }
    }
}

impl CompressionConfig {
    /// Whether compression should be applied for a given agent framework.
    ///
    /// Uses the `per_agent` map first; falls back to the framework default
    /// (`claude-code` → true, everything else → false).
    pub fn is_enabled_for(&self, agent: &str) -> bool {
        if !self.enabled {
            return false;
        }
        self.per_agent
            .get(agent)
            .copied()
            .unwrap_or(agent == "claude-code")
    }

    /// Return the active plugin config, falling back to headroom defaults.
    ///
    /// When `[compression.plugin]` is absent, builds a headroom config using
    /// the `port` field for backwards compatibility.
    pub fn effective_plugin(&self) -> PromptOptimizerPluginConfig {
        if let Some(ref p) = self.plugin {
            return p.clone();
        }
        // Build headroom defaults using the configured port.
        let port = self.port;
        let mut env = std::collections::HashMap::new();
        env.insert("HEADROOM_LEARN".to_string(), "false".to_string());
        PromptOptimizerPluginConfig {
            name: "headroom".to_string(),
            command: "headroom".to_string(),
            args: vec!["proxy".to_string(), "--port".to_string(), port.to_string()],
            proxy_base_url: format!("http://127.0.0.1:{}", port),
            health_endpoint: format!("http://127.0.0.1:{}/health", port),
            env,
        }
    }
}

#[allow(dead_code)]
fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `[budget]` and `[usage]` live in daemon.toml but are read by
    /// `ta usage`, not the daemon; they must not break loading.
    #[test]
    fn budget_and_usage_tables_are_tolerated() {
        let cfg: DaemonConfig = toml::from_str(
            "[budget]\nwindow = \"week\"\nusd = 50.0\n[budget.model.\"opus\"]\ntokens = 100\n[usage]\nplan_max_age_minutes = 30\n[daemon]\nauto_update = \"never\"\n",
        )
        .unwrap();
        assert_eq!(cfg.daemon.auto_update, ta_lifecycle::AutoUpdateMode::Never);
    }

    #[test]
    fn auto_update_defaults_to_the_conservative_ask() {
        let cfg: DaemonConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.daemon.auto_update, ta_lifecycle::AutoUpdateMode::Ask);
        assert_eq!(cfg.daemon.check_interval().as_secs(), 300);
    }

    #[test]
    fn auto_update_accepts_each_documented_value() {
        for (raw, want) in [
            ("when_idle", ta_lifecycle::AutoUpdateMode::WhenIdle),
            ("ask", ta_lifecycle::AutoUpdateMode::Ask),
            ("never", ta_lifecycle::AutoUpdateMode::Never),
        ] {
            let cfg: DaemonConfig =
                toml::from_str(&format!("[daemon]\nauto_update = \"{raw}\"\n")).unwrap();
            assert_eq!(cfg.daemon.auto_update, want, "{raw}");
        }
    }

    #[test]
    fn invalid_auto_update_falls_back_to_ask_without_discarding_other_settings() {
        let cfg: DaemonConfig = toml::from_str(
            "[server]\nport = 7733\n[daemon]\nauto_update = \"always\"\nupdate_check_interval_secs = 60\n",
        )
        .unwrap();
        assert_eq!(cfg.daemon.auto_update, ta_lifecycle::AutoUpdateMode::Ask);
        assert_eq!(cfg.server.port, 7733);
        assert_eq!(cfg.daemon.check_interval().as_secs(), 60);
    }

    #[test]
    fn keychain_timeout_defaults_to_60s_and_is_configurable() {
        let cfg: DaemonConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.daemon.keychain_timeout().as_secs(), 60);
        let cfg: DaemonConfig =
            toml::from_str("[daemon]\nkeychain_approval_timeout_secs = 15\n").unwrap();
        assert_eq!(cfg.daemon.keychain_timeout().as_secs(), 15);
        let cfg: DaemonConfig =
            toml::from_str("[daemon]\nkeychain_approval_timeout_secs = 0\n").unwrap();
        assert_eq!(
            cfg.daemon.keychain_timeout().as_secs(),
            60,
            "0 means default"
        );
    }

    #[test]
    fn zero_check_interval_means_the_default() {
        let cfg: DaemonConfig =
            toml::from_str("[daemon]\nupdate_check_interval_secs = 0\n").unwrap();
        assert_eq!(cfg.daemon.check_interval().as_secs(), 300);
    }

    #[test]
    fn port_flag_sets_the_api_port_and_starts_no_second_listener() {
        // `ta daemon start --port 7710` with `[server] port = 7710` in
        // daemon.toml: one listener, on 7710.
        let mut server = ServerConfig {
            port: 7710,
            ..ServerConfig::default()
        };
        let web = apply_port_flags(&mut server, Some(7710), None).unwrap();
        assert_eq!(server.port, 7710);
        assert_eq!(web, None, "--port must never start a second listener");
    }

    #[test]
    fn port_flag_overrides_daemon_toml_port() {
        let mut server = ServerConfig::default();
        apply_port_flags(&mut server, Some(7720), None).unwrap();
        assert_eq!(server.port, 7720);
    }

    #[test]
    fn web_port_equal_to_api_port_is_refused_naming_both_settings() {
        let mut server = ServerConfig {
            port: 7710,
            ..ServerConfig::default()
        };
        let err = apply_port_flags(&mut server, None, Some(7710)).unwrap_err();
        assert!(err.contains("[server] port"), "{err}");
        assert!(err.contains("--web-port"), "{err}");
        let err = apply_port_flags(&mut server, Some(7730), Some(7730)).unwrap_err();
        assert!(err.contains("--port"), "{err}");
    }

    #[test]
    fn distinct_web_port_is_allowed() {
        let mut server = ServerConfig::default();
        assert_eq!(
            apply_port_flags(&mut server, Some(7700), Some(8080)).unwrap(),
            Some(8080)
        );
    }

    #[test]
    fn default_daemon_config() {
        let config = DaemonConfig::default();
        assert_eq!(config.server.port, 7700);
        assert_eq!(config.server.bind, "127.0.0.1");
        assert!(!config.auth.require_token);
        assert!(config.auth.local_bypass);
        assert_eq!(config.commands.timeout_secs, 120);
        assert_eq!(config.agent.max_sessions, 3);
    }

    #[test]
    fn validate_auth_posture_rejects_non_loopback_bind_with_no_token_required() {
        let server = ServerConfig {
            bind: "0.0.0.0".to_string(),
            ..Default::default()
        };
        let auth = AuthConfig {
            require_token: false,
            ..Default::default()
        };
        let err = validate_auth_posture(&server, &auth).unwrap_err();
        assert!(err.contains("require_token"));
    }

    #[test]
    fn validate_auth_posture_allows_non_loopback_bind_with_token_required() {
        let server = ServerConfig {
            bind: "0.0.0.0".to_string(),
            ..Default::default()
        };
        let auth = AuthConfig {
            require_token: true,
            ..Default::default()
        };
        assert!(validate_auth_posture(&server, &auth).is_ok());
    }

    #[test]
    fn validate_auth_posture_allows_default_loopback_bind_regardless_of_token_setting() {
        let server = ServerConfig::default();
        let auth = AuthConfig {
            require_token: false,
            ..Default::default()
        };
        assert!(validate_auth_posture(&server, &auth).is_ok());
    }

    #[test]
    fn validate_auth_posture_escape_hatch_allows_insecure_bind() {
        let server = ServerConfig {
            bind: "0.0.0.0".to_string(),
            ..Default::default()
        };
        let auth = AuthConfig {
            require_token: false,
            allow_insecure_bind: true,
            ..Default::default()
        };
        assert!(validate_auth_posture(&server, &auth).is_ok());
    }

    #[test]
    fn validate_auth_posture_treats_ipv6_loopback_and_localhost_as_safe() {
        let auth_open = AuthConfig {
            require_token: false,
            ..Default::default()
        };
        for bind in ["::1", "localhost"] {
            let server = ServerConfig {
                bind: bind.to_string(),
                ..Default::default()
            };
            assert!(
                validate_auth_posture(&server, &auth_open).is_ok(),
                "bind={bind} should be treated as loopback-safe"
            );
        }
    }

    #[test]
    fn default_shell_config() {
        let config = ShellConfig::default();
        assert!(!config.routes.is_empty());
        assert!(!config.shortcuts.is_empty());
        assert_eq!(config.routes[0].prefix, "ta ");
        assert_eq!(config.shortcuts[0].r#match, "approve");
        assert!(config.ta_subcommands.contains(&"run".to_string()));
        assert!(config.ta_subcommands.contains(&"dev".to_string()));
        assert!(config.ta_subcommands.contains(&"goal".to_string()));
    }

    #[test]
    fn daemon_config_roundtrip() {
        let config = DaemonConfig::default();
        let toml_str = toml::to_string_pretty(&config).unwrap();
        let parsed: DaemonConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.server.port, config.server.port);
    }

    #[test]
    fn log_rotation_config_defaults() {
        let config = LogRotationConfig::default();
        assert_eq!(config.max_size_mb, 500);
        assert_eq!(config.retention_count, 3);
        assert_eq!(config.check_interval_secs, 300);
    }

    #[test]
    fn log_rotation_config_defaults_when_section_absent() {
        // daemon.toml files predating v0.17.0.12.18 have no [log_rotation] section.
        let parsed: DaemonConfig = toml::from_str("").unwrap();
        assert_eq!(parsed.log_rotation.max_size_mb, 500);
        assert_eq!(parsed.log_rotation.retention_count, 3);
    }

    #[test]
    fn log_rotation_config_overridable_via_toml() {
        let toml_str =
            "[log_rotation]\nmax_size_mb = 100\nretention_count = 5\ncheck_interval_secs = 60\n";
        let parsed: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(parsed.log_rotation.max_size_mb, 100);
        assert_eq!(parsed.log_rotation.retention_count, 5);
        assert_eq!(parsed.log_rotation.check_interval_secs, 60);
    }

    #[test]
    fn shell_config_roundtrip() {
        let config = ShellConfig::default();
        let toml_str = toml::to_string_pretty(&config).unwrap();
        let parsed: ShellConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.routes.len(), config.routes.len());
    }

    #[test]
    fn token_scope_permissions() {
        assert!(!TokenScope::Read.allows_write());
        assert!(TokenScope::Write.allows_write());
        assert!(TokenScope::Admin.allows_write());
        assert!(!TokenScope::Read.allows_admin());
        assert!(!TokenScope::Write.allows_admin());
        assert!(TokenScope::Admin.allows_admin());
    }

    #[test]
    fn token_store_create_validate_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();

        let store = TokenStore::new(dir.path());

        // Create a token.
        let record = store.create(TokenScope::Read, Some("test".into())).unwrap();
        assert!(record.token.starts_with("ta_"));

        // Validate it.
        let found = store.validate(&record.token);
        assert!(found.is_some());
        assert_eq!(found.unwrap().scope, TokenScope::Read);

        // Validate unknown token.
        assert!(store.validate("bogus").is_none());

        // Revoke it.
        assert!(store.revoke(&record.token).unwrap());
        assert!(store.validate(&record.token).is_none());
    }

    #[test]
    fn token_store_persists_digest_only_and_rejects_expired_revoked() {
        use chrono::Duration;
        use ta_credentials::daemon_tokens as dt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon-tokens.json");
        let store = TokenStore::with_path(path.clone());

        let rec = store
            .create(TokenScope::Relay, Some("poller".into()))
            .unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(&rec.token), "secret must not be on disk");
        assert!(raw.contains(&dt::digest_of(&rec.token)));
        assert_eq!(store.validate(&rec.token).unwrap().scope, TokenScope::Relay);

        // An external writer (ta token create) adds expired and revoked entries;
        // the running store sees them.
        let mut records = dt::load_file(&path).unwrap();
        let (expired, expired_secret) =
            dt::mint(TokenScope::Read, None, Some(Duration::minutes(-5)));
        let (mut revoked, revoked_secret) = dt::mint(TokenScope::Write, None, None);
        revoked.revoked_at = Some(chrono::Utc::now());
        records.extend([expired, revoked]);
        dt::save_file(&path, &records).unwrap();

        assert!(store.validate(&expired_secret).is_none());
        assert!(store.validate(&revoked_secret).is_none());
        assert!(store.validate(&rec.token).is_some());
    }

    #[test]
    fn token_store_refuses_a_plaintext_entry_but_keeps_hashed_ones_and_never_rewrites_the_file() {
        use ta_credentials::daemon_tokens as dt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon-tokens.json");
        let store = TokenStore::with_path(path.clone());
        let hashed = store
            .create(TokenScope::Relay, Some("poller".into()))
            .unwrap();

        // An old-format plaintext entry appears next to the hashed one.
        let legacy_secret = format!("ta_legacy_{}", "x".repeat(8));
        let mut value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        value.as_array_mut().unwrap().push(serde_json::json!({
            "token": legacy_secret,
            "scope": "write",
            "created_at": "2026-01-01T00:00:00Z",
            "label": "old",
        }));
        std::fs::write(&path, value.to_string()).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        assert!(
            store.validate(&legacy_secret).is_none(),
            "a plaintext entry must not authenticate"
        );
        assert!(
            store.validate(&hashed.token).is_some(),
            "hashed tokens keep working"
        );
        // Writers refuse instead of rewriting the file from a partial view.
        let err = store
            .create(TokenScope::Read, Some("another".into()))
            .unwrap_err();
        assert!(err.to_string().contains(dt::MIGRATE_COMMAND), "{err}");
        assert!(store.revoke(&hashed.token).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        // After the migration the same legacy secret works again.
        dt::migrate_file(&path).unwrap();
        assert_eq!(
            store.validate(&legacy_secret).unwrap().scope,
            TokenScope::Write
        );
    }

    #[test]
    fn load_nonexistent_config() {
        let config = DaemonConfig::load(Path::new("/nonexistent"));
        assert_eq!(config.server.port, 7700);
    }

    #[test]
    fn operations_config_prompt_detection_defaults() {
        let config = OperationsConfig::default();
        assert_eq!(config.prompt_dismiss_after_output_secs, 5);
        assert_eq!(config.prompt_verify_timeout_secs, 10);
    }

    #[test]
    fn operations_config_prompt_detection_roundtrip() {
        let toml_str = r#"
            prompt_dismiss_after_output_secs = 3
            prompt_verify_timeout_secs = 15
        "#;
        let config: OperationsConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.prompt_dismiss_after_output_secs, 3);
        assert_eq!(config.prompt_verify_timeout_secs, 15);
    }

    #[test]
    fn channel_access_control_unrestricted() {
        let acl = ChannelAccessControl::default();
        assert!(acl.is_unrestricted());
        assert!(acl.permits("anyone", &[]));
        assert!(acl.permits("user1", &["admin".to_string()]));
    }

    #[test]
    fn channel_access_control_denied_user() {
        let acl = ChannelAccessControl {
            denied_users: vec!["banned".to_string()],
            ..Default::default()
        };
        assert!(!acl.permits("banned", &[]));
        assert!(acl.permits("allowed", &[]));
    }

    #[test]
    fn channel_access_control_denied_role() {
        let acl = ChannelAccessControl {
            denied_roles: vec!["guest".to_string()],
            ..Default::default()
        };
        assert!(!acl.permits("user1", &["guest".to_string()]));
        assert!(acl.permits("user1", &["admin".to_string()]));
    }

    #[test]
    fn channel_access_control_allowed_users_only() {
        let acl = ChannelAccessControl {
            allowed_users: vec!["alice".to_string(), "bob".to_string()],
            ..Default::default()
        };
        assert!(acl.permits("alice", &[]));
        assert!(acl.permits("bob", &[]));
        assert!(!acl.permits("charlie", &[]));
    }

    #[test]
    fn channel_access_control_allowed_roles() {
        let acl = ChannelAccessControl {
            allowed_roles: vec!["reviewer".to_string()],
            ..Default::default()
        };
        assert!(acl.permits("user1", &["reviewer".to_string()]));
        assert!(!acl.permits("user1", &["viewer".to_string()]));
    }

    #[test]
    fn channel_access_deny_takes_precedence() {
        let acl = ChannelAccessControl {
            allowed_users: vec!["alice".to_string()],
            denied_users: vec!["alice".to_string()],
            ..Default::default()
        };
        // Deny takes precedence even when user is in allowed list.
        assert!(!acl.permits("alice", &[]));
    }

    #[test]
    fn agent_tool_access_default_unrestricted() {
        let ata = AgentToolAccess::default();
        let filter = ata.as_filter();
        assert!(filter.permits("ta_fs_read"));
        assert!(filter.permits("ta_fs_write"));
    }

    #[test]
    fn agent_tool_access_denied_tools() {
        let ata = AgentToolAccess {
            allowed_tools: vec![],
            denied_tools: vec!["ta_fs_write".to_string()],
        };
        let filter = ata.as_filter();
        assert!(filter.permits("ta_fs_read"));
        assert!(!filter.permits("ta_fs_write"));
    }

    #[test]
    fn agent_tool_access_allowed_only() {
        let ata = AgentToolAccess {
            allowed_tools: vec!["ta_fs_read".to_string(), "ta_context".to_string()],
            denied_tools: vec![],
        };
        let filter = ata.as_filter();
        assert!(filter.permits("ta_fs_read"));
        assert!(filter.permits("ta_context"));
        assert!(!filter.permits("ta_fs_write"));
    }

    #[test]
    fn sandbox_section_defaults() {
        let sandbox = SandboxSection::default();
        assert!(!sandbox.enabled);
        assert!(sandbox.config_path.is_none());
    }

    #[test]
    fn server_config_socket_path_serialization() {
        let config = ServerConfig {
            socket_path: Some(".ta/daemon.sock".to_string()),
            ..Default::default()
        };
        let toml_str = toml::to_string_pretty(&config).unwrap();
        assert!(toml_str.contains("socket_path"));
        let parsed: ServerConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.socket_path.as_deref(), Some(".ta/daemon.sock"));
    }

    #[test]
    fn power_config_defaults() {
        let config = PowerConfig::default();
        assert_eq!(config.wake_grace_secs, 60);
        assert!(config.prevent_sleep_during_active_goals);
        assert!(config.prevent_app_nap);
        assert_eq!(config.connectivity_check_url, "https://api.anthropic.com");
    }

    #[test]
    fn power_config_roundtrip() {
        let toml_str = r#"
            [power]
            wake_grace_secs = 120
            prevent_sleep_during_active_goals = false
            prevent_app_nap = true
            connectivity_check_url = "https://example.com"
        "#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.power.wake_grace_secs, 120);
        assert!(!config.power.prevent_sleep_during_active_goals);
        assert!(config.power.prevent_app_nap);
        assert_eq!(config.power.connectivity_check_url, "https://example.com");
    }

    #[test]
    fn power_config_partial_override() {
        let toml_str = r#"
            [power]
            wake_grace_secs = 30
        "#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.power.wake_grace_secs, 30);
        assert!(config.power.prevent_sleep_during_active_goals); // default
        assert!(config.power.prevent_app_nap); // default
    }

    #[test]
    fn server_config_no_socket_path_omitted() {
        let config = ServerConfig::default();
        let toml_str = toml::to_string_pretty(&config).unwrap();
        // socket_path should be omitted when None.
        assert!(!toml_str.contains("socket_path"));
    }

    #[test]
    fn compression_config_defaults() {
        let config = CompressionConfig::default();
        assert!(config.enabled);
        assert_eq!(config.port, 8787);
        assert!(!config.headroom_learn);
        assert!(config.cache_aligner);
        assert!(config.algorithms.contains(&"smart-crusher".to_string()));
    }

    #[test]
    fn compression_config_roundtrip() {
        let toml_str = r#"
[compression]
enabled = true
port = 9090
cache_aligner = false
headroom_learn = false

[compression.per_agent]
"claude-code" = true
"codex" = false
"#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert!(config.compression.enabled);
        assert_eq!(config.compression.port, 9090);
        assert!(!config.compression.cache_aligner);
        assert_eq!(config.compression.per_agent.get("claude-code"), Some(&true));
        assert_eq!(config.compression.per_agent.get("codex"), Some(&false));
    }

    #[test]
    fn compression_disabled_when_enabled_false() {
        let cfg = CompressionConfig {
            enabled: false,
            ..Default::default()
        };
        assert!(!cfg.is_enabled_for("claude-code"));
        assert!(!cfg.is_enabled_for("codex"));
    }

    #[test]
    fn compression_per_agent_defaults() {
        let cfg = CompressionConfig::default();
        // claude-code defaults on
        assert!(cfg.is_enabled_for("claude-code"));
        // codex defaults off
        assert!(!cfg.is_enabled_for("codex"));
        // unknown agent defaults off
        assert!(!cfg.is_enabled_for("custom-agent"));
    }

    #[test]
    fn compression_per_agent_override() {
        let mut per = std::collections::HashMap::new();
        per.insert("custom-agent".to_string(), true);
        let cfg = CompressionConfig {
            per_agent: per,
            ..Default::default()
        };
        assert!(cfg.is_enabled_for("custom-agent"));
    }

    #[test]
    fn compression_headroom_learn_always_false_default() {
        let config = DaemonConfig::default();
        assert!(!config.compression.headroom_learn);
    }

    #[test]
    fn plugin_config_defaults_to_headroom() {
        let cfg = CompressionConfig::default();
        assert!(cfg.plugin.is_none());
        let plugin = cfg.effective_plugin();
        assert_eq!(plugin.name, "headroom");
        assert_eq!(plugin.command, "headroom");
        assert_eq!(plugin.proxy_base_url, "http://127.0.0.1:8787");
        assert_eq!(plugin.health_endpoint, "http://127.0.0.1:8787/health");
        assert_eq!(plugin.env.get("HEADROOM_LEARN"), Some(&"false".to_string()));
    }

    #[test]
    fn plugin_config_roundtrip() {
        let toml_str = r#"
[compression]
enabled = true

[compression.plugin]
name = "my-proxy"
command = "my-proxy-bin"
args = ["--port", "9090"]
proxy_base_url = "http://127.0.0.1:9090"
health_endpoint = "http://127.0.0.1:9090/health"
"#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        let plugin = config.compression.plugin.as_ref().unwrap();
        assert_eq!(plugin.name, "my-proxy");
        assert_eq!(plugin.command, "my-proxy-bin");
        assert_eq!(plugin.proxy_base_url, "http://127.0.0.1:9090");
    }

    #[test]
    fn effective_plugin_uses_port_from_compression_config() {
        let cfg = CompressionConfig {
            port: 9090,
            ..Default::default()
        };
        let plugin = cfg.effective_plugin();
        assert_eq!(plugin.proxy_base_url, "http://127.0.0.1:9090");
        assert_eq!(plugin.health_endpoint, "http://127.0.0.1:9090/health");
        assert!(plugin.args.contains(&"9090".to_string()));
    }

    #[test]
    fn explicit_plugin_overrides_port() {
        let mut env = std::collections::HashMap::new();
        env.insert("MY_ENV".to_string(), "val".to_string());
        let cfg = CompressionConfig {
            port: 8787,
            plugin: Some(PromptOptimizerPluginConfig {
                name: "custom".to_string(),
                command: "custom-bin".to_string(),
                args: vec!["--port".to_string(), "9191".to_string()],
                proxy_base_url: "http://127.0.0.1:9191".to_string(),
                health_endpoint: "http://127.0.0.1:9191/health".to_string(),
                env,
            }),
            ..Default::default()
        };
        let plugin = cfg.effective_plugin();
        assert_eq!(plugin.name, "custom");
        assert_eq!(plugin.proxy_base_url, "http://127.0.0.1:9191");
    }

    #[test]
    fn compression_config_absent_uses_defaults() {
        let toml_str = "[server]\nport = 7700\n";
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert!(config.compression.enabled);
        assert_eq!(config.compression.port, 8787);
    }

    #[test]
    fn shell_ui_config_defaults() {
        let config = ShellUiConfig::default();
        assert_eq!(config.cursor_color, "#ffffff");
        assert_eq!(config.cursor_style, "block");
        assert_eq!(config.no_heartbeat_alert_secs, 30);
    }

    #[test]
    fn shell_ui_config_roundtrip() {
        let toml_str = r##"
            [shell.ui]
            cursor_color = "#00d2ff"
            cursor_style = "bar"
            no_heartbeat_alert_secs = 60
        "##;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.shell.ui.cursor_color, "#00d2ff");
        assert_eq!(config.shell.ui.cursor_style, "bar");
        assert_eq!(config.shell.ui.no_heartbeat_alert_secs, 60);
    }

    #[test]
    fn shell_qa_config_defaults() {
        // v0.11.4.2 item 8: Default QA agent config.
        let config = ShellQaConfig::default();
        assert!(config.qa_agent.auto_start);
        assert_eq!(config.qa_agent.agent, "claude-code");
        assert_eq!(config.qa_agent.idle_timeout_secs, 300);
        assert!(config.qa_agent.inject_memory);
        assert_eq!(config.qa_agent.max_restarts, 3);
        assert_eq!(config.qa_agent.shutdown_timeout_secs, 5);
    }

    #[test]
    fn shell_qa_config_roundtrip() {
        // v0.11.4.2 item 8: Config survives TOML serialization.
        let toml_str = r#"
            [shell.qa_agent]
            auto_start = false
            agent = "codex"
            idle_timeout_secs = 600
            inject_memory = false
            max_restarts = 5
            shutdown_timeout_secs = 10
        "#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert!(!config.shell.qa_agent.auto_start);
        assert_eq!(config.shell.qa_agent.agent, "codex");
        assert_eq!(config.shell.qa_agent.idle_timeout_secs, 600);
        assert!(!config.shell.qa_agent.inject_memory);
        assert_eq!(config.shell.qa_agent.max_restarts, 5);
        assert_eq!(config.shell.qa_agent.shutdown_timeout_secs, 10);
    }

    #[test]
    fn shell_qa_config_partial_override() {
        // v0.11.4.2: Partial config should fill defaults for missing fields.
        let toml_str = r#"
            [shell.qa_agent]
            idle_timeout_secs = 120
        "#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert!(config.shell.qa_agent.auto_start); // default
        assert_eq!(config.shell.qa_agent.agent, "claude-code"); // default
        assert_eq!(config.shell.qa_agent.idle_timeout_secs, 120); // overridden
    }

    #[test]
    fn advisor_config_defaults() {
        let config = AdvisorConfig::default();
        assert_eq!(config.security, "read_only");
    }

    #[test]
    fn advisor_config_roundtrip() {
        let toml_str = r#"
            [shell.advisor]
            security = "suggest"
        "#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.shell.advisor.security, "suggest");
    }

    #[test]
    fn advisor_config_defaults_when_absent() {
        let toml_str = r#"
            [shell.qa_agent]
            idle_timeout_secs = 120
        "#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.shell.advisor.security, "read_only");
    }

    #[test]
    fn webhook_config_roundtrip() {
        let toml_str = r#"
[webhooks.github]
secret = "gh-secret-123"

[webhooks.vcs]
secret = "vcs-secret-456"

[webhooks.relay]
endpoint = "https://relay.example.com"
secret = "relay-secret"
"#;
        let config: DaemonConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.webhooks.github.secret, "gh-secret-123");
        assert_eq!(config.webhooks.vcs.secret, "vcs-secret-456");
        let relay = config.webhooks.relay.as_ref().unwrap();
        assert_eq!(relay.endpoint, "https://relay.example.com");
        assert_eq!(relay.poll_secs, 30);
    }
}
