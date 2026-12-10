// document.rs — PolicyDocument: the unified policy configuration surface.
//
// All supervision configuration resolves to a single PolicyDocument.
//
// Users configure policy via `.ta/policy.yaml`; it is loaded over the
// built-in defaults. No other file is merged into the document.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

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
#[serde(from = "RawAutoApproveDraftConfig")]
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

/// The wire shape of [`AutoApproveDraftConfig`]: the same four keys, plus a look at
/// the keys that were removed from the policy (see [`REMOVED_VERIFY_ALLOW_NETWORK`]),
/// so a leftover one is reported instead of being dropped without a word.
#[derive(Deserialize)]
struct RawAutoApproveDraftConfig {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    auto_apply: bool,
    #[serde(default)]
    git_commit: bool,
    #[serde(default, deserialize_with = "conditions_noting_removed_keys")]
    conditions: AutoApproveConditions,
    /// Keys this struct does not know: a removed key written one level too high
    /// (next to `conditions` instead of inside it) is found here.
    #[serde(flatten)]
    other: BTreeMap<String, serde_json::Value>,
}

impl From<RawAutoApproveDraftConfig> for AutoApproveDraftConfig {
    fn from(raw: RawAutoApproveDraftConfig) -> Self {
        if let Some(value) = raw.other.get(REMOVED_VERIFY_ALLOW_NETWORK) {
            note_removed_verify_key(REMOVED_VERIFY_ALLOW_NETWORK, value);
        }
        Self {
            enabled: raw.enabled,
            auto_apply: raw.auto_apply,
            git_commit: raw.git_commit,
            conditions: raw.conditions,
        }
    }
}

fn conditions_noting_removed_keys<'de, D>(d: D) -> Result<AutoApproveConditions, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(d)?;
    if let Some(old) = value.get(REMOVED_VERIFY_ALLOW_NETWORK) {
        note_removed_verify_key(REMOVED_VERIFY_ALLOW_NETWORK, old);
    }
    AutoApproveConditions::deserialize(value).map_err(serde::de::Error::custom)
}

/// The auto-approve key that gave sandboxed verification commands the whole network.
/// It was removed; only [`AutoApproveConditions::verify_allow_hosts`] opens anything.
pub const REMOVED_VERIFY_ALLOW_NETWORK: &str = "verify_allow_network";

/// What a process has read of removed policy keys, and what it already announced.
#[derive(Default)]
struct RemovedKeyLog {
    /// Keys read with a value other than `false`.
    seen: Mutex<Vec<String>>,
    /// `key=false` / `key=set` entries already announced.
    announced: Mutex<Vec<String>>,
}

impl RemovedKeyLog {
    /// Record a key; the warning text the first time this key (with this kind of value)
    /// is read, `None` afterwards.
    fn note(&self, key: &str, value: &serde_json::Value) -> Option<String> {
        if !is_false(value) {
            let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            if !seen.iter().any(|k| k == key) {
                seen.push(key.to_string());
            }
        }
        let tag = format!("{key}={}", if is_false(value) { "false" } else { "set" });
        let mut announced = self.announced.lock().unwrap_or_else(|e| e.into_inner());
        if announced.contains(&tag) {
            return None;
        }
        announced.push(tag);
        Some(removed_verify_key_warning(key, value))
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

static REMOVED_KEYS: std::sync::LazyLock<RemovedKeyLog> =
    std::sync::LazyLock::new(RemovedKeyLog::default);

#[cfg(test)]
thread_local! {
    /// Every call of [`note_removed_verify_key`] on this thread, for the tests.
    static NOTED: std::cell::RefCell<Vec<(String, serde_json::Value)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn is_false(value: &serde_json::Value) -> bool {
    matches!(value, serde_json::Value::Bool(false))
}

/// The warning shown, once per process, when a policy still has a removed key.
pub fn removed_verify_key_warning(key: &str, value: &serde_json::Value) -> String {
    if is_false(value) {
        return format!(
            "`{key}: false` in .ta/policy.yaml: this key was removed and is ignored. It changes \
             nothing (verification commands have no network by default); delete the line. To \
             let verification commands reach the network, list the hosts under the same \
             `conditions:` block: `verify_allow_hosts: [\"crates.io\"]`."
        );
    }
    format!(
        "`{key}: {value}` in .ta/policy.yaml is NO LONGER HONOURED and is ignored: verification \
         commands run with NO network. The key used to give every sandboxed test, lint or build \
         command the whole internet, so code the agent wrote could send your files and secrets \
         anywhere; it was replaced by `verify_allow_hosts`, which opens only the hosts you name \
         (through a logging proxy). If verification needs the network (for example to download \
         crates), replace the key with `verify_allow_hosts: [\"index.crates.io\", \
         \"static.crates.io\"]` (or the hosts you need) in the same `conditions:` block (under \
         `defaults.auto_approve.drafts` or `agents.<name>.auto_approve`), then delete \
         `{key}`. Until then a verification command that needs the network will fail."
    )
}

/// Report a removed key found in a policy file: a warning on stderr and in the log, the
/// first time per process. A key whose value is not `false` is also remembered, so a
/// verification failure can point at it ([`removed_verify_keys_seen`]). Returns `true`
/// when this call was the one that announced it.
pub fn note_removed_verify_key(key: &str, value: &serde_json::Value) -> bool {
    #[cfg(test)]
    NOTED.with(|n| n.borrow_mut().push((key.to_string(), value.clone())));
    match REMOVED_KEYS.note(key, value) {
        Some(warning) => {
            tracing::warn!(key, %value, "{warning}");
            eprintln!("WARNING: {warning}");
            true
        }
        None => false,
    }
}

/// Removed policy keys this process has read with a value other than `false`.
pub fn removed_verify_keys_seen() -> Vec<String> {
    REMOVED_KEYS.seen()
}

/// The sentence appended to a verification failure when a removed key was seen: the
/// failure may be the blocked network, and what to write instead.
pub fn removed_verify_key_hint(keys: &[String]) -> String {
    let names = keys
        .iter()
        .map(|k| format!("`{k}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "NOTE: .ta/policy.yaml still contains {names}, a key that was removed and is ignored, \
         so this command ran with NO network. If the failure is a network error, replace it \
         with `verify_allow_hosts: [\"host\"]` (the hosts it needs) in the same `conditions:` \
         block and delete the old key."
    )
}

/// Find removed keys anywhere in a parsed policy document, at any depth. For readers
/// that do not deserialize the policy themselves (the CLI gates), so a leftover key is
/// reported at the point a run starts. Each hit is `(path, value)`; the path is dotted
/// (`defaults.auto_approve.drafts.conditions`).
pub fn find_removed_verify_keys(root: &serde_yaml::Value) -> Vec<(String, serde_json::Value)> {
    fn walk(v: &serde_yaml::Value, path: &str, out: &mut Vec<(String, serde_json::Value)>) {
        match v {
            serde_yaml::Value::Mapping(m) => {
                for (k, child) in m {
                    let name = k.as_str().unwrap_or("?");
                    if name == REMOVED_VERIFY_ALLOW_NETWORK {
                        let value = serde_json::to_value(child).unwrap_or(serde_json::Value::Null);
                        out.push((path.to_string(), value));
                    }
                    let next = if path.is_empty() {
                        name.to_string()
                    } else {
                        format!("{path}.{name}")
                    };
                    walk(child, &next, out);
                }
            }
            serde_yaml::Value::Sequence(items) => {
                for item in items {
                    walk(item, path, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut out);
    out
}

/// One leftover removed key found in the project's policy file.
#[derive(Debug, Clone, PartialEq)]
pub struct RemovedKeyHit {
    /// Dotted path of the table that holds the key, e.g.
    /// `defaults.auto_approve.drafts.conditions`.
    pub path: String,
    /// The value the owner wrote.
    pub value: serde_json::Value,
    /// `true` when this call was the one that told the owner (the warning is shown once
    /// per process); callers that audit the leftover do so only for these.
    pub announced: bool,
}

/// Read `<project_root>/.ta/policy.yaml` and report any removed key in it (see
/// [`note_removed_verify_key`]). A missing or unreadable file yields no hits (the policy
/// readers report those problems themselves).
pub fn check_policy_file_for_removed_keys(project_root: &std::path::Path) -> Vec<RemovedKeyHit> {
    let path = project_root.join(".ta").join("policy.yaml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(root) = serde_yaml::from_str::<serde_yaml::Value>(&text) else {
        return Vec::new();
    };
    find_removed_verify_keys(&root)
        .into_iter()
        .map(|(path, value)| {
            let announced = note_removed_verify_key(REMOVED_VERIFY_ALLOW_NETWORK, &value);
            RemovedKeyHit {
                path,
                value,
                announced,
            }
        })
        .collect()
}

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

    fn noted() -> Vec<(String, serde_json::Value)> {
        NOTED.with(|n| n.borrow().clone())
    }

    /// A policy that still carries the removed key at `defaults.auto_approve.drafts.
    /// conditions` is reported, and its value does not turn any network on.
    #[test]
    fn removed_key_in_the_default_conditions_is_reported_and_opens_nothing() {
        let yaml = "defaults:\n  auto_approve:\n    drafts:\n      enabled: true\n      \
                    conditions:\n        require_tests_pass: true\n        \
                    verify_allow_network: true\n";
        let doc: PolicyDocument = serde_yaml::from_str(yaml).unwrap();
        let c = &doc.defaults.auto_approve.drafts.conditions;
        assert!(c.require_tests_pass, "the rest of the policy still loads");
        assert!(c.verify_allow_hosts.is_empty(), "the old key opened a host");
        assert_eq!(
            noted(),
            vec![("verify_allow_network".to_string(), serde_json::json!(true))]
        );
    }

    #[test]
    fn removed_key_in_a_per_agent_override_is_reported() {
        let yaml = "agents:\n  codex:\n    auto_approve:\n      enabled: true\n      \
                    conditions:\n        verify_allow_network: true\n";
        let doc: PolicyDocument = serde_yaml::from_str(yaml).unwrap();
        let drafts = doc.agents["codex"].auto_approve.as_ref().unwrap();
        assert!(drafts.conditions.verify_allow_hosts.is_empty());
        assert_eq!(noted().len(), 1, "{:?}", noted());
    }

    /// Written next to `conditions` instead of inside it: still reported.
    #[test]
    fn removed_key_one_level_too_high_is_reported() {
        let yaml = "defaults:\n  auto_approve:\n    drafts:\n      enabled: true\n      \
                    verify_allow_network: true\n";
        let doc: PolicyDocument = serde_yaml::from_str(yaml).unwrap();
        assert!(doc
            .defaults
            .auto_approve
            .drafts
            .conditions
            .verify_allow_hosts
            .is_empty());
        assert_eq!(noted().len(), 1, "{:?}", noted());
    }

    #[test]
    fn a_policy_without_the_removed_key_reports_nothing() {
        let yaml = "defaults:\n  auto_approve:\n    drafts:\n      enabled: true\n      \
                    conditions:\n        verify_allow_hosts: [\"crates.io\"]\n";
        let doc: PolicyDocument = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(
            doc.defaults
                .auto_approve
                .drafts
                .conditions
                .verify_allow_hosts,
            vec!["crates.io"]
        );
        assert!(noted().is_empty(), "{:?}", noted());
    }

    /// The error for a bad host list still names the key and the entry, now that
    /// the conditions are read through the removed-key check.
    #[test]
    fn a_bad_host_list_still_fails_the_policy_with_its_message() {
        let yaml = "defaults:\n  auto_approve:\n    drafts:\n      conditions:\n        \
                    verify_allow_hosts: [\"*\"]\n";
        let err = serde_yaml::from_str::<PolicyDocument>(yaml)
            .unwrap_err()
            .to_string();
        assert!(err.contains("verify_allow_hosts"), "{err}");
        assert!(err.contains("List the hosts"), "{err}");
    }

    #[test]
    fn the_warning_is_shown_once_and_names_the_replacement() {
        let log = RemovedKeyLog::default();
        let yes = serde_json::json!(true);
        let first = log
            .note("verify_allow_network", &yes)
            .expect("first read warns");
        assert!(first.contains("NO LONGER HONOURED"), "{first}");
        assert!(first.contains("verify_allow_hosts"), "{first}");
        assert!(first.contains("NO network"), "{first}");
        assert!(
            log.note("verify_allow_network", &yes).is_none(),
            "warned twice"
        );
        assert_eq!(log.seen(), vec!["verify_allow_network"]);
    }

    /// `false` asked for nothing the default does not already give: it is mentioned
    /// once, but it is not something a failure should be blamed on.
    #[test]
    fn a_false_value_is_mentioned_but_not_remembered_as_a_cause() {
        let log = RemovedKeyLog::default();
        let no = serde_json::json!(false);
        let text = log.note("verify_allow_network", &no).expect("announced");
        assert!(text.contains("delete the line"), "{text}");
        assert!(log.seen().is_empty());
        // A later `true` still warns loudly.
        assert!(log
            .note("verify_allow_network", &serde_json::json!(true))
            .is_some());
        assert_eq!(log.seen(), vec!["verify_allow_network"]);
    }

    #[test]
    fn the_failure_hint_names_the_key_and_the_replacement() {
        let hint = removed_verify_key_hint(&["verify_allow_network".to_string()]);
        assert!(hint.contains("`verify_allow_network`"), "{hint}");
        assert!(hint.contains("verify_allow_hosts: [\"host\"]"), "{hint}");
        assert!(hint.contains("NO network"), "{hint}");
    }

    #[test]
    fn the_scan_finds_the_key_at_any_depth_with_its_path() {
        let root: serde_yaml::Value = serde_yaml::from_str(
            "defaults:\n  auto_approve:\n    drafts:\n      conditions:\n        \
             verify_allow_network: true\nagents:\n  a:\n    auto_approve:\n      conditions:\n        \
             verify_allow_network: false\n",
        )
        .unwrap();
        let hits = find_removed_verify_keys(&root);
        assert_eq!(
            hits,
            vec![
                (
                    "defaults.auto_approve.drafts.conditions".to_string(),
                    serde_json::json!(true)
                ),
                (
                    "agents.a.auto_approve.conditions".to_string(),
                    serde_json::json!(false)
                ),
            ]
        );
    }

    #[test]
    fn the_project_file_check_finds_the_key_and_ignores_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_policy_file_for_removed_keys(dir.path()).is_empty());
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta/policy.yaml"),
            "defaults:\n  auto_approve:\n    drafts:\n      conditions:\n        \
             verify_allow_network: true\n",
        )
        .unwrap();
        let hits = check_policy_file_for_removed_keys(dir.path());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "defaults.auto_approve.drafts.conditions");
        assert_eq!(hits[0].value, serde_json::json!(true));
        assert_eq!(noted().len(), 1);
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
