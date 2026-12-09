// document.rs — PolicyDocument: the unified policy configuration surface.
//
// All supervision configuration resolves to a single PolicyDocument.
//
// Users configure policy via `.ta/policy.yaml`; it is loaded over the
// built-in defaults. No other file is merged into the document.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// The unified policy document — the merged result of all policy layers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyDocument {
    /// Schema version for forward compatibility.
    #[serde(default = "default_version")]
    pub version: String,

    /// Global defaults applied to all agents and goals.
    #[serde(default)]
    pub defaults: PolicyDefaults,

    /// Per-URI-scheme policy rules (e.g., fs, email, db, api).
    #[serde(default)]
    pub schemes: HashMap<String, SchemePolicy>,

    /// Escalation triggers — conditions that force human review.
    #[serde(default)]
    pub escalation: EscalationConfig,

    /// Per-agent policy overrides.
    #[serde(default)]
    pub agents: HashMap<String, AgentPolicyOverride>,

    /// Security level controls review stringency.
    #[serde(default)]
    pub security_level: SecurityLevel,

    /// Optional budget limits.
    #[serde(default)]
    pub budget: Option<BudgetConfig>,
}

fn default_version() -> String {
    "1".to_string()
}

impl Default for PolicyDocument {
    fn default() -> Self {
        Self {
            version: default_version(),
            defaults: PolicyDefaults::default(),
            schemes: HashMap::new(),
            escalation: EscalationConfig::default(),
            agents: HashMap::new(),
            security_level: SecurityLevel::default(),
            budget: None,
        }
    }
}

/// Global policy defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PolicyDefaults {
    /// How strict enforcement is at the project level.
    #[serde(default)]
    pub enforcement: PolicyEnforcement,

    /// What can be auto-approved without human review.
    #[serde(default)]
    pub auto_approve: AutoApproveConfig,
}

/// Enforcement strictness (project-level).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PolicyEnforcement {
    /// Log policy decisions but don't block.
    Warning,
    /// Block on policy violations (default).
    #[default]
    Error,
    /// Block and require constitutions for every goal.
    Strict,
}

impl std::fmt::Display for PolicyEnforcement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PolicyEnforcement::Warning => write!(f, "warning"),
            PolicyEnforcement::Error => write!(f, "error"),
            PolicyEnforcement::Strict => write!(f, "strict"),
        }
    }
}

/// Auto-approval configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoApproveConfig {
    /// Auto-approve read-only actions (no state change).
    #[serde(default = "default_true")]
    pub read_only: bool,

    /// Auto-approve internal TA tool calls (ta_* MCP tools).
    #[serde(default = "default_true")]
    pub internal_tools: bool,

    /// Draft-level auto-approval configuration (v0.9.8.1).
    #[serde(default)]
    pub drafts: AutoApproveDraftConfig,
}

fn default_true() -> bool {
    true
}

impl Default for AutoApproveConfig {
    fn default() -> Self {
        Self {
            read_only: true,
            internal_tools: true,
            drafts: AutoApproveDraftConfig::default(),
        }
    }
}

/// Draft-level auto-approval configuration (v0.9.8.1).
///
/// When enabled, drafts matching all configured conditions are auto-approved
/// without human review. The audit trail is preserved — auto-approved drafts
/// are attributed to `"policy:auto"`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutoApproveDraftConfig {
    /// Master switch — auto-approval must be explicitly enabled.
    #[serde(default)]
    pub enabled: bool,

    /// If true, also run `ta draft apply` after auto-approving.
    #[serde(default)]
    pub auto_apply: bool,

    /// If auto_apply, also create a git commit.
    #[serde(default)]
    pub git_commit: bool,

    /// Conditions that must ALL be met for auto-approval.
    #[serde(default)]
    pub conditions: AutoApproveConditions,
}

// Default derive: enabled=false, auto_apply=false, git_commit=false, conditions=default.

/// Conditions for draft auto-approval. ALL must be satisfied.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoApproveConditions {
    /// Maximum number of files changed (None = no limit).
    #[serde(default)]
    pub max_files: Option<usize>,

    /// Maximum total lines changed (None = no limit).
    #[serde(default)]
    pub max_lines_changed: Option<usize>,

    /// Glob patterns — ALL changed files must match at least one.
    /// Empty = allow all paths.
    #[serde(default)]
    pub allowed_paths: Vec<String>,

    /// Glob patterns — ANY match forces human review (overrides allowed_paths).
    #[serde(default)]
    pub blocked_paths: Vec<String>,

    /// Run test command before auto-approving.
    #[serde(default)]
    pub require_tests_pass: bool,

    /// Run lint command before auto-approving.
    #[serde(default)]
    pub require_clean_clippy: bool,

    /// Test command to run when require_tests_pass is true.
    #[serde(default = "default_test_command")]
    pub test_command: String,

    /// Lint command to run when require_clean_clippy is true.
    #[serde(default = "default_lint_command")]
    pub lint_command: String,

    /// Only auto-approve for these plan phases (empty = any phase).
    #[serde(default)]
    pub allowed_phases: Vec<String>,

    /// Idle limit, in seconds, for each verification command (default: 300). The
    /// command's whole process group is killed only when it has shown no progress
    /// (no output, no file activity in its scratch or build directory) for this long,
    /// and the draft goes to human review. Replaces the former wall-clock
    /// `verification_timeout_secs`, still accepted as a name for this field.
    #[serde(
        default = "default_verify_idle_timeout",
        alias = "verification_timeout_secs"
    )]
    pub verify_idle_timeout_secs: u64,

    /// Absolute ceiling, in seconds, for each verification command (default: 3600).
    /// A backstop for a command that keeps producing output forever; the idle limit
    /// is the primary control. The command is killed and the draft goes to human
    /// review.
    #[serde(default = "default_verify_max_secs")]
    pub verify_max_secs: u64,

    /// For a Rust project (`Cargo.toml` and `Cargo.lock` in the goal's staging
    /// directory), vendor the locked dependencies before the sandboxed commands run
    /// (default: true). `cargo vendor --locked` runs OUTSIDE the sandbox with your
    /// normal environment (downloads only; no build script or test runs). When it
    /// fails, verification is not run and auto-approve is declined.
    #[serde(default = "default_verify_prefetch")]
    pub verify_prefetch: bool,

    /// Hosts the sandboxed verification commands may reach (default: empty, which
    /// means no network at all). Needed when the test or lint command downloads
    /// dependencies or calls an API.
    ///
    /// Verification uses the same per-goal egress proxy and entry grammar as an
    /// agent launch's `allow_network`: `host`, `*.suffix` (subdomains only; list the
    /// apex separately) or either with `:port` (default 443), plus exact IP
    /// literals. The proxy tunnels HTTPS (`CONNECT`) to listed hosts only and
    /// writes every attempt, allowed or refused, to an audit log. A bare `*` is
    /// refused when the policy is read: an open network is not available to
    /// verification. A per-agent override can only narrow the list.
    #[serde(default, deserialize_with = "deserialize_verify_hosts")]
    pub verify_allow_hosts: Vec<String>,

    /// Run the verification commands WITHOUT the OS sandbox, as the daemon user with
    /// its full environment (default: false). With the default, a host that cannot
    /// sandbox the commands never auto-approves. Setting this accepts that
    /// agent-written code (tests, build scripts, proc macros) runs with your
    /// credentials and network.
    #[serde(default)]
    pub verify_unsandboxed: bool,
}

fn default_test_command() -> String {
    "cargo test --workspace".to_string()
}

fn default_lint_command() -> String {
    "cargo clippy --workspace --all-targets -- -D warnings".to_string()
}

fn default_verify_idle_timeout() -> u64 {
    300
}

fn default_verify_max_secs() -> u64 {
    3600
}

fn default_verify_prefetch() -> bool {
    true
}

/// One `verify_allow_hosts` entry, parsed with the egress proxy's grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerifyHost {
    /// Lower-case host or suffix (without the leading `*.`).
    host: String,
    /// `*.suffix`: subdomains of `host`, not `host` itself.
    wildcard: bool,
    port: u16,
}

impl VerifyHost {
    /// True when every host this entry allows is also allowed by `outer`.
    fn within(&self, outer: &VerifyHost) -> bool {
        if self.port != outer.port {
            return false;
        }
        let under =
            |h: &str| h.len() > outer.host.len() && h.ends_with(&format!(".{}", outer.host));
        match (outer.wildcard, self.wildcard) {
            (false, false) => self.host == outer.host,
            (false, true) => false,
            (true, false) => under(&self.host),
            (true, true) => self.host == outer.host || under(&self.host),
        }
    }
}

/// Same split as the egress proxy's allowlist: `host`, `host:port`, `[v6]`,
/// `[v6]:port`, bare IPv6 (no port).
fn split_verify_host_port(s: &str) -> Result<(String, Option<u16>), String> {
    let port = |p: &str| match p.parse::<u16>() {
        Ok(0) | Err(_) => Err(format!("{p:?} is not a valid port (1-65535)")),
        Ok(n) => Ok(n),
    };
    if let Some(rest) = s.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| "unterminated `[` in an IPv6 literal".to_string())?;
        return match tail.strip_prefix(':') {
            Some(p) => Ok((host.to_string(), Some(port(p)?))),
            None if tail.is_empty() => Ok((host.to_string(), None)),
            None => Err("unexpected text after `]`".to_string()),
        };
    }
    if s.matches(':').count() > 1 {
        return Ok((s.to_string(), None));
    }
    match s.rsplit_once(':') {
        Some((h, p)) => Ok((h.to_string(), Some(port(p)?))),
        None => Ok((s.to_string(), None)),
    }
}

fn parse_verify_host(raw: &str) -> Result<VerifyHost, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(
            "nothing to allow; remove it or name a host such as `registry.npmjs.org`".to_string(),
        );
    }
    if raw.contains("://")
        || raw.contains('/')
        || raw.contains('@')
        || raw.contains(char::is_whitespace)
    {
        return Err(
            "give a host name (optionally with `:port`), not a URL, path or address with \
             credentials; for example `registry.npmjs.org` or `api.example.com:8443`"
                .to_string(),
        );
    }
    let (host_part, port) = split_verify_host_port(raw)?;
    let host = host_part
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err("no host before the port".to_string());
    }
    if host == "*" {
        return Err(
            "`*` is not allowed: an open network is not available to verification. List the \
             hosts the command needs (`registry.npmjs.org`, `*.crates.io`); research and test \
             commands then reach exactly those and every other host is refused"
                .to_string(),
        );
    }
    let (wildcard, name) = match host.strip_prefix("*.") {
        Some(rest) => {
            if rest.is_empty() || rest.contains('*') {
                return Err("`*` is only allowed as a leading `*.` label".to_string());
            }
            if !rest.contains('.') {
                return Err(format!(
                    "`*.{rest}` would allow every host under a top-level name; name a registered \
                     domain such as `*.example.{rest}`"
                ));
            }
            (true, rest.to_string())
        }
        None => {
            if host.contains('*') {
                return Err(
                    "`*` is only allowed as a leading `*.` label (for example `*.github.com`)"
                        .to_string(),
                );
            }
            (false, host)
        }
    };
    let literal = name.parse::<std::net::IpAddr>().is_ok();
    if !literal
        && !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "{name:?} is not a valid host name (letters, digits, `-`, `_` and `.` only)"
        ));
    }
    Ok(VerifyHost {
        host: name,
        wildcard,
        port: port.unwrap_or(443),
    })
}

/// Check one `verify_allow_hosts` entry and return it trimmed. The error says what
/// is wrong with the entry and what to write instead.
pub fn validate_verify_host(raw: &str) -> Result<String, String> {
    parse_verify_host(raw).map(|_| raw.trim().to_string())
}

fn deserialize_verify_hosts<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Vec::<String>::deserialize(d)?;
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<VerifyHost> = Vec::new();
    for entry in raw {
        let parsed = parse_verify_host(&entry).map_err(|why| {
            serde::de::Error::custom(format!(
                "verify_allow_hosts entry {entry:?} is invalid: {why}"
            ))
        })?;
        if !seen.contains(&parsed) {
            seen.push(parsed);
            out.push(entry.trim().to_string());
        }
    }
    Ok(out)
}

/// The hosts allowed by BOTH lists, for a per-agent override: an override can
/// narrow the project's list, never widen it. An entry survives when the other list
/// covers it (a name under the project's `*.suffix`, the project's exact host when
/// the override names a wildcard over it). An override that leaves the list out is
/// empty, so it has no network.
pub fn narrow_verify_hosts(base: &[String], overlay: &[String]) -> Vec<String> {
    let parse = |l: &[String]| -> Vec<(String, VerifyHost)> {
        l.iter()
            .filter_map(|e| parse_verify_host(e).ok().map(|p| (e.trim().to_string(), p)))
            .collect()
    };
    let (base, overlay) = (parse(base), parse(overlay));
    let mut out: Vec<(String, VerifyHost)> = Vec::new();
    let mut keep = |entry: &(String, VerifyHost)| {
        if !out.iter().any(|(_, p)| *p == entry.1) {
            out.push(entry.clone());
        }
    };
    for o in &overlay {
        if base.iter().any(|b| o.1.within(&b.1)) {
            keep(o);
        }
    }
    for b in &base {
        if overlay.iter().any(|o| b.1.within(&o.1)) {
            keep(b);
        }
    }
    out.into_iter().map(|(e, _)| e).collect()
}

impl Default for AutoApproveConditions {
    fn default() -> Self {
        Self {
            max_files: None,
            max_lines_changed: None,
            allowed_paths: Vec::new(),
            blocked_paths: Vec::new(),
            require_tests_pass: false,
            require_clean_clippy: false,
            test_command: default_test_command(),
            lint_command: default_lint_command(),
            allowed_phases: Vec::new(),
            verify_idle_timeout_secs: default_verify_idle_timeout(),
            verify_max_secs: default_verify_max_secs(),
            verify_prefetch: default_verify_prefetch(),
            verify_allow_hosts: Vec::new(),
            verify_unsandboxed: false,
        }
    }
}

/// Per-URI-scheme policy rules.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SchemePolicy {
    /// Verbs that require human approval for this scheme.
    #[serde(default)]
    pub approval_required: Vec<String>,

    /// Whether this scheme requires a credential to be configured.
    #[serde(default)]
    pub credential_required: bool,

    /// Max actions per session (None = unlimited).
    #[serde(default)]
    pub max_actions_per_session: Option<u32>,
}

/// Escalation triggers — conditions that force human review.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EscalationConfig {
    /// Trigger escalation when drift score exceeds this threshold (0.0-1.0).
    #[serde(default)]
    pub drift_threshold: Option<f64>,

    /// Trigger escalation when action count exceeds this limit.
    #[serde(default)]
    pub action_count_limit: Option<u32>,

    /// Custom escalation trigger patterns.
    #[serde(default)]
    pub patterns: Vec<String>,
}

/// Per-agent policy overrides.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentPolicyOverride {
    /// Additional verbs that require approval for this agent.
    #[serde(default)]
    pub additional_approval_required: Vec<String>,

    /// Actions this agent is explicitly forbidden from.
    #[serde(default)]
    pub forbidden_actions: Vec<String>,

    /// Override the security level for this agent.
    #[serde(default)]
    pub security_level: Option<SecurityLevel>,

    /// Per-agent auto-approve overrides (v0.9.8.1).
    /// Can only tighten the project-level config, never loosen.
    #[serde(default)]
    pub auto_approve: Option<AutoApproveDraftConfig>,
}

/// Security level — controls how strictly TA mediates actions.
///
/// Ordered from least to most restrictive.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default, Hash,
)]
#[serde(rename_all = "snake_case")]
pub enum SecurityLevel {
    /// Audit-only: log everything, block nothing.
    Open,
    /// Review at draft boundaries (default).
    #[default]
    Checkpoint,
    /// Approve each state-changing action individually.
    Supervised,
    /// Constitutions required; every action evaluated against declared intent.
    Strict,
}

impl std::fmt::Display for SecurityLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SecurityLevel::Open => write!(f, "open"),
            SecurityLevel::Checkpoint => write!(f, "checkpoint"),
            SecurityLevel::Supervised => write!(f, "supervised"),
            SecurityLevel::Strict => write!(f, "strict"),
        }
    }
}

/// Budget configuration — limits on resource usage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetConfig {
    /// Maximum tokens per goal (None = unlimited).
    #[serde(default)]
    pub max_tokens_per_goal: Option<u64>,

    /// Warn agent when this percentage of budget is spent.
    #[serde(default = "default_warn_percent")]
    pub warn_at_percent: u8,
}

fn default_warn_percent() -> u8 {
    80
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            max_tokens_per_goal: None,
            warn_at_percent: 80,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_document_is_checkpoint() {
        let doc = PolicyDocument::default();
        assert_eq!(doc.security_level, SecurityLevel::Checkpoint);
        assert_eq!(doc.defaults.enforcement, PolicyEnforcement::Error);
        assert!(doc.defaults.auto_approve.read_only);
    }

    #[test]
    fn yaml_round_trip() {
        let yaml = r#"
version: "1"
defaults:
  enforcement: strict
  auto_approve:
    read_only: true
    internal_tools: false
schemes:
  fs:
    approval_required: [apply, delete]
  email:
    approval_required: [send, delete]
    credential_required: true
    max_actions_per_session: 10
escalation:
  drift_threshold: 0.7
  action_count_limit: 100
  patterns:
    - new_dependency
    - config_change
security_level: supervised
budget:
  max_tokens_per_goal: 500000
  warn_at_percent: 80
"#;
        let doc: PolicyDocument = serde_yaml::from_str(yaml).unwrap();

        assert_eq!(doc.defaults.enforcement, PolicyEnforcement::Strict);
        assert!(!doc.defaults.auto_approve.internal_tools);
        assert_eq!(doc.schemes.len(), 2);
        assert_eq!(doc.schemes["fs"].approval_required, vec!["apply", "delete"]);
        assert!(doc.schemes["email"].credential_required);
        assert_eq!(doc.schemes["email"].max_actions_per_session, Some(10));
        assert_eq!(doc.escalation.drift_threshold, Some(0.7));
        assert_eq!(doc.escalation.action_count_limit, Some(100));
        assert_eq!(doc.security_level, SecurityLevel::Supervised);
        assert_eq!(
            doc.budget.as_ref().unwrap().max_tokens_per_goal,
            Some(500000)
        );

        // Re-serialize and parse again to verify round-trip.
        let yaml_out = serde_yaml::to_string(&doc).unwrap();
        let doc2: PolicyDocument = serde_yaml::from_str(&yaml_out).unwrap();
        assert_eq!(doc2.security_level, doc.security_level);
    }

    #[test]
    fn security_level_ordering() {
        assert!(SecurityLevel::Open < SecurityLevel::Checkpoint);
        assert!(SecurityLevel::Checkpoint < SecurityLevel::Supervised);
        assert!(SecurityLevel::Supervised < SecurityLevel::Strict);
    }

    #[test]
    fn enforcement_ordering() {
        assert!(PolicyEnforcement::Warning < PolicyEnforcement::Error);
        assert!(PolicyEnforcement::Error < PolicyEnforcement::Strict);
    }

    #[test]
    fn agent_override_deserialization() {
        let yaml = r#"
additional_approval_required:
  - write
forbidden_actions:
  - network_external
security_level: strict
"#;
        let override_: AgentPolicyOverride = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(override_.additional_approval_required, vec!["write"]);
        assert_eq!(override_.forbidden_actions, vec!["network_external"]);
        assert_eq!(override_.security_level, Some(SecurityLevel::Strict));
    }

    #[test]
    fn budget_defaults() {
        let budget = BudgetConfig::default();
        assert!(budget.max_tokens_per_goal.is_none());
        assert_eq!(budget.warn_at_percent, 80);
    }

    #[test]
    fn security_level_display() {
        assert_eq!(format!("{}", SecurityLevel::Open), "open");
        assert_eq!(format!("{}", SecurityLevel::Checkpoint), "checkpoint");
        assert_eq!(format!("{}", SecurityLevel::Supervised), "supervised");
        assert_eq!(format!("{}", SecurityLevel::Strict), "strict");
    }

    #[test]
    fn minimal_yaml_parses_with_defaults() {
        let yaml = "{}";
        let doc: PolicyDocument = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(doc.version, "1");
        assert_eq!(doc.security_level, SecurityLevel::Checkpoint);
        assert!(doc.schemes.is_empty());
    }

    #[test]
    fn auto_approve_drafts_default_off() {
        let doc = PolicyDocument::default();
        assert!(!doc.defaults.auto_approve.drafts.enabled);
        assert!(!doc.defaults.auto_approve.drafts.auto_apply);
        assert!(!doc.defaults.auto_approve.drafts.git_commit);
        assert!(doc
            .defaults
            .auto_approve
            .drafts
            .conditions
            .allowed_paths
            .is_empty());
        assert!(doc
            .defaults
            .auto_approve
            .drafts
            .conditions
            .blocked_paths
            .is_empty());
        assert!(
            !doc.defaults
                .auto_approve
                .drafts
                .conditions
                .require_tests_pass
        );
    }

    #[test]
    fn auto_approve_drafts_yaml_round_trip() {
        let yaml = r#"
defaults:
  auto_approve:
    read_only: true
    internal_tools: true
    drafts:
      enabled: true
      auto_apply: true
      git_commit: false
      conditions:
        max_files: 5
        max_lines_changed: 200
        allowed_paths:
          - "tests/**"
          - "docs/**"
        blocked_paths:
          - ".ta/**"
          - "**/main.rs"
        require_tests_pass: true
        allowed_phases:
          - "tests"
          - "docs"
"#;
        let doc: PolicyDocument = serde_yaml::from_str(yaml).unwrap();
        assert!(doc.defaults.auto_approve.drafts.enabled);
        assert!(doc.defaults.auto_approve.drafts.auto_apply);
        assert!(!doc.defaults.auto_approve.drafts.git_commit);
        assert_eq!(
            doc.defaults.auto_approve.drafts.conditions.max_files,
            Some(5)
        );
        assert_eq!(
            doc.defaults
                .auto_approve
                .drafts
                .conditions
                .max_lines_changed,
            Some(200)
        );
        assert_eq!(
            doc.defaults.auto_approve.drafts.conditions.allowed_paths,
            vec!["tests/**", "docs/**"]
        );
        assert_eq!(
            doc.defaults.auto_approve.drafts.conditions.blocked_paths,
            vec![".ta/**", "**/main.rs"]
        );
        assert!(
            doc.defaults
                .auto_approve
                .drafts
                .conditions
                .require_tests_pass
        );
        assert_eq!(
            doc.defaults.auto_approve.drafts.conditions.allowed_phases,
            vec!["tests", "docs"]
        );

        // Round-trip.
        let yaml_out = serde_yaml::to_string(&doc).unwrap();
        let doc2: PolicyDocument = serde_yaml::from_str(&yaml_out).unwrap();
        assert!(doc2.defaults.auto_approve.drafts.enabled);
        assert_eq!(
            doc2.defaults.auto_approve.drafts.conditions.max_files,
            Some(5)
        );
    }

    #[test]
    fn agent_override_with_auto_approve() {
        let yaml = r#"
agents:
  codex:
    security_level: open
    auto_approve:
      enabled: true
      conditions:
        max_files: 3
        allowed_paths: ["tests/**"]
"#;
        let doc: PolicyDocument = serde_yaml::from_str(yaml).unwrap();
        let codex = &doc.agents["codex"];
        assert_eq!(codex.security_level, Some(SecurityLevel::Open));
        let drafts = codex.auto_approve.as_ref().unwrap();
        assert!(drafts.enabled);
        assert_eq!(drafts.conditions.max_files, Some(3));
    }
    // ── verify_allow_hosts ──────────────────────────────────────────────────

    #[test]
    fn verify_allow_hosts_defaults_to_no_network() {
        assert!(AutoApproveConditions::default()
            .verify_allow_hosts
            .is_empty());
        let parsed: AutoApproveConditions =
            serde_yaml::from_str("require_tests_pass: true\n").unwrap();
        assert!(parsed.verify_allow_hosts.is_empty());
    }

    #[test]
    fn verify_allow_hosts_accepts_the_egress_entry_grammar() {
        let parsed: AutoApproveConditions = serde_yaml::from_str(
            "verify_allow_hosts:\n  - registry.npmjs.org\n  - \"*.crates.io\"\n  \
             - example.com:8443\n  - 10.1.2.3:8080\n  - \"[2001:db8::1]:9000\"\n",
        )
        .unwrap();
        assert_eq!(
            parsed.verify_allow_hosts,
            vec![
                "registry.npmjs.org",
                "*.crates.io",
                "example.com:8443",
                "10.1.2.3:8080",
                "[2001:db8::1]:9000"
            ]
        );
    }

    #[test]
    fn verify_allow_hosts_rejects_a_bare_wildcard_with_an_actionable_message() {
        let err = serde_yaml::from_str::<AutoApproveConditions>("verify_allow_hosts: [\"*\"]\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("verify_allow_hosts"), "{err}");
        assert!(err.contains("not allowed"), "{err}");
        assert!(err.contains("List the hosts"), "{err}");
    }

    #[test]
    fn verify_allow_hosts_rejects_malformed_and_overbroad_entries() {
        for bad in [
            "*",
            "*:443",
            "*.com",
            "a.*.com",
            "ex*mple.com",
            "https://example.com",
            "example.com/path",
            "example.com:0",
            "example.com:notaport",
            "",
            "   ",
            "bad host.com",
        ] {
            assert!(
                validate_verify_host(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
        let msg = validate_verify_host("https://example.com").unwrap_err();
        assert!(msg.contains("host name"), "{msg}");
    }

    #[test]
    fn verify_allow_hosts_entries_are_trimmed_and_deduplicated() {
        let parsed: AutoApproveConditions = serde_yaml::from_str(
            "verify_allow_hosts: [\" Example.COM \", \"example.com\", \"*.Example.com\"]\n",
        )
        .unwrap();
        assert_eq!(
            parsed.verify_allow_hosts,
            vec!["Example.COM".to_string(), "*.Example.com".to_string()]
        );
    }

    #[test]
    fn the_old_boolean_is_gone() {
        let err = serde_yaml::from_str::<AutoApproveConditions>("verify_allow_network: true\n");
        // Unknown fields are ignored by serde here, but the value must not turn
        // anything on: the only network switch is the host list.
        assert!(err.unwrap().verify_allow_hosts.is_empty());
    }

    #[test]
    fn narrowing_keeps_only_what_both_lists_allow() {
        let n = |b: &[&str], o: &[&str]| {
            let b: Vec<String> = b.iter().map(|s| s.to_string()).collect();
            let o: Vec<String> = o.iter().map(|s| s.to_string()).collect();
            narrow_verify_hosts(&b, &o)
        };
        // An override that leaves the list out (empty) has no network.
        assert!(n(&["a.example.com"], &[]).is_empty());
        // Cannot add a host the project does not allow.
        assert!(n(&["a.example.com"], &["b.example.com"]).is_empty());
        // Keeps a listed subset.
        assert_eq!(
            n(&["a.example.com", "b.example.com"], &["b.example.com"]),
            vec!["b.example.com"]
        );
        // A narrower name under the project's wildcard is kept, as written.
        assert_eq!(
            n(&["*.example.com"], &["api.example.com"]),
            vec!["api.example.com"]
        );
        // A wildcard in the override cannot widen a project's exact host:
        // only the project's host survives.
        assert_eq!(
            n(&["api.example.com"], &["*.example.com"]),
            vec!["api.example.com"]
        );
        // The apex is not covered by `*.suffix`.
        assert!(n(&["*.example.com"], &["example.com"]).is_empty());
        // Ports must agree (default 443).
        assert!(n(&["example.com:8443"], &["example.com"]).is_empty());
        assert_eq!(
            n(&["example.com:8443"], &["example.com:8443"]),
            vec!["example.com:8443"]
        );
        // Case does not matter.
        assert_eq!(n(&["Example.com"], &["example.COM"]).len(), 1);
        // Nested wildcard narrows a wider one.
        assert_eq!(
            n(&["*.example.com"], &["*.eu.example.com"]),
            vec!["*.eu.example.com"]
        );
    }
}
