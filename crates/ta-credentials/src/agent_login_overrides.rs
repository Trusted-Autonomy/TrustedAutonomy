// agent_login_overrides.rs: which parts of a PROJECT's agent-framework override
// need the user's approval, and the per-user record of what was approved.
//
// A project's `.ta/agent-frameworks.toml` comes with a cloned repository, so it
// is not the user's own word. An override that only changes how a framework is
// labelled is harmless. One that changes where the user's stored vendor login is
// sent, what TA runs to obtain it, or which environment variables carry it is
// not: it takes effect only after the user approved exactly that override with
// `ta agent-login approve-overrides`. The user's own file
// (`~/.config/ta/agent-frameworks.toml`) is trusted and never gated.
//
// THE LIST OF SECURITY-RELEVANT FIELDS LIVES IN ONE PLACE: [`SecurityContent`].
// Its fields are exactly the settings that decide where a secret is sent or
// what is executed; `Framework::security_content` and
// `Framework::set_security_content` destructure it exhaustively, so adding a
// field to the struct without handling it there does not compile. Every other
// field of a framework (label, how, kind, login.timeout_secs,
// verify.invalid_status) is cosmetic for this purpose: it cannot redirect a
// secret or change a command.
//
// An approval is keyed by the canonical project root, the framework id and the
// SHA-256 of the override's security-relevant content, so editing the project
// file invalidates it. The record lives under the per-user state directory,
// never inside a project.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::agent_login::{AgentLoginError, Framework, LoginMethod, VerifyAuth, VerifyMethod};
use crate::human;

/// File name of the approval record inside the per-user state directory.
pub const APPROVALS_FILE_NAME: &str = "agent-login-override-approvals.json";

// ── The security-relevant fields ───────────────────────────────────────────

/// Every setting of a framework that decides where a secret is sent or what is
/// executed. This struct IS the classification: a field is security-relevant
/// exactly when it appears here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityContent {
    /// Which `ta run --agent` names receive the stored login at launch.
    pub agents: Vec<String>,
    /// Environment variables that carry the login into an agent (the first
    /// receives the secret).
    pub env: Vec<String>,
    /// How the login is obtained (a vendor command, or a prompt).
    pub login_method: LoginMethod,
    /// The vendor command TA runs and its arguments.
    pub login_command: Vec<String>,
    pub verify_method: VerifyMethod,
    /// The address the stored secret is sent to when it is checked.
    pub verify_url: String,
    pub verify_auth: VerifyAuth,
    /// The header that carries the secret when `verify.auth = "header"`.
    pub verify_header: String,
    pub verify_headers: BTreeMap<String, String>,
}

/// One security-relevant field that differs between two definitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldChange {
    /// The field as written in the catalog, e.g. `verify.url`.
    pub field: &'static str,
    /// The effective (shipped or user) value, `(not defined)` for a new framework.
    pub current: String,
    /// The value the project file asks for.
    pub proposed: String,
}

const NOT_DEFINED: &str = "(not defined)";

fn list(items: &[String]) -> String {
    if items.is_empty() {
        "(none)".to_string()
    } else {
        items.join(" ")
    }
}

fn text(value: &str) -> String {
    if value.is_empty() {
        "(none)".to_string()
    } else {
        value.to_string()
    }
}

impl SecurityContent {
    /// `(field, rendered value)` for every security-relevant field, in a fixed order.
    pub fn fields(&self) -> Vec<(&'static str, String)> {
        vec![
            ("agents", list(&self.agents)),
            ("env", list(&self.env)),
            ("login.method", self.login_method.as_str().to_string()),
            ("login.command", list(&self.login_command)),
            ("verify.method", self.verify_method.as_str().to_string()),
            ("verify.url", text(&self.verify_url)),
            ("verify.auth", self.verify_auth.as_str().to_string()),
            ("verify.header", text(&self.verify_header)),
            (
                "verify.headers",
                if self.verify_headers.is_empty() {
                    "(none)".to_string()
                } else {
                    self.verify_headers
                        .iter()
                        .map(|(k, v)| format!("{k}: {v}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                },
            ),
        ]
    }

    /// SHA-256 (hex) of the canonical form of this content: what an approval is bound to.
    pub fn sha256(&self) -> String {
        let canonical = serde_json::json!({
            "agents": self.agents,
            "env": self.env,
            "login": {
                "method": self.login_method.as_str(),
                "command": self.login_command,
            },
            "verify": {
                "method": self.verify_method.as_str(),
                "url": self.verify_url,
                "auth": self.verify_auth.as_str(),
                "header": self.verify_header,
                "headers": self.verify_headers,
            },
        });
        let mut hasher = Sha256::new();
        hasher.update(b"ta-agent-login-override-v1\n");
        hasher.update(canonical.to_string().as_bytes());
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// The fields in which `proposed` differs from `self`.
    pub fn changes_to(&self, proposed: &SecurityContent) -> Vec<FieldChange> {
        self.fields()
            .into_iter()
            .zip(proposed.fields())
            .filter(|((_, a), (_, b))| a != b)
            .map(|((field, current), (_, proposed))| FieldChange {
                field,
                current,
                proposed,
            })
            .collect()
    }

    /// Every field of a framework that does not exist yet, as a change from nothing.
    pub fn all_as_new(&self) -> Vec<FieldChange> {
        self.fields()
            .into_iter()
            .map(|(field, proposed)| FieldChange {
                field,
                current: NOT_DEFINED.to_string(),
                proposed,
            })
            .collect()
    }
}

impl Framework {
    /// The security-relevant part of this definition.
    pub fn security_content(&self) -> SecurityContent {
        let Framework {
            agents,
            env,
            login,
            verify,
            // Cosmetic for approval purposes: they cannot redirect a secret or
            // change a command.
            id: _,
            label: _,
            kind: _,
            how: _,
        } = self;
        SecurityContent {
            agents: agents.clone(),
            env: env.clone(),
            login_method: login.method,
            login_command: login.command.clone(),
            verify_method: verify.method,
            verify_url: verify.url.clone(),
            verify_auth: verify.auth,
            verify_header: verify.header.clone(),
            verify_headers: verify.headers.clone(),
        }
    }

    /// Replace the security-relevant part of this definition, leaving the cosmetic
    /// fields as they are.
    pub fn set_security_content(&mut self, content: SecurityContent) {
        let SecurityContent {
            agents,
            env,
            login_method,
            login_command,
            verify_method,
            verify_url,
            verify_auth,
            verify_header,
            verify_headers,
        } = content;
        self.agents = agents;
        self.env = env;
        self.login.method = login_method;
        self.login.command = login_command;
        self.verify.method = verify_method;
        self.verify.url = verify_url;
        self.verify.auth = verify_auth;
        self.verify.header = verify_header;
        self.verify.headers = verify_headers;
    }
}

// ── A project override that is waiting for approval ────────────────────────

/// A project override of security-relevant settings that the user has not
/// approved. It is NOT applied; the shipped or user definition is in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOverride {
    pub framework_id: String,
    /// The project's `.ta/agent-frameworks.toml`.
    pub project_file: PathBuf,
    /// The canonical project root the approval is keyed by.
    pub project_root: PathBuf,
    /// SHA-256 of the proposed security-relevant content; what approving binds to.
    pub sha256: String,
    /// The framework does not exist in the shipped or user catalog.
    pub is_new: bool,
    /// The effective definition the override would replace.
    pub current: Option<Framework>,
    /// The definition the project file asks for.
    pub proposed: Framework,
    pub changes: Vec<FieldChange>,
}

impl PendingOverride {
    /// The security-relevant fields the project changes, e.g. `verify.url, login.command`.
    pub fn field_names(&self) -> String {
        self.changes
            .iter()
            .map(|c| c.field)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

// ── The per-user approval record ───────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Approval {
    project_root: PathBuf,
    framework: String,
    sha256: String,
    /// Unix seconds.
    approved_at: i64,
    /// The fields that were approved (for a person reading the file).
    #[serde(default)]
    fields: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ApprovalFile {
    #[serde(default)]
    approvals: Vec<Approval>,
}

/// What the user has approved, held under the per-user state directory.
///
/// A store whose directory cannot be resolved (or whose file cannot be read)
/// approves nothing and says why; it never falls back to the current directory.
#[derive(Debug, Clone)]
pub struct OverrideApprovals {
    /// The approval file, or why there is none.
    location: Result<PathBuf, String>,
    approvals: Vec<Approval>,
    /// Why the existing record could not be read (it then approves nothing).
    read_problem: Option<String>,
}

impl OverrideApprovals {
    /// The record of this process's user: `<per-user state dir>/agent-login-override-approvals.json`.
    pub fn open() -> Self {
        match human::user_state_dir() {
            Ok(dir) => Self::with(dir),
            Err(e) => Self::unavailable(e.to_string()),
        }
    }

    /// The record under an explicit per-user state directory (tests, embedding).
    pub fn with(state_dir: impl Into<PathBuf>) -> Self {
        let path = state_dir.into().join(APPROVALS_FILE_NAME);
        let (approvals, read_problem) = match std::fs::read_to_string(&path) {
            Ok(body) => match serde_json::from_str::<ApprovalFile>(&body) {
                Ok(file) => (file.approvals, None),
                Err(e) => (
                    Vec::new(),
                    Some(format!(
                        "{} is not valid ({e}); no override is treated as approved. Delete the \
                         file and approve again with `ta agent-login approve-overrides`",
                        path.display()
                    )),
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), None),
            Err(e) => (
                Vec::new(),
                Some(format!(
                    "{} could not be read ({e}); no override is treated as approved",
                    path.display()
                )),
            ),
        };
        OverrideApprovals {
            location: Ok(path),
            approvals,
            read_problem,
        }
    }

    /// A record that cannot exist, for `reason`: nothing is approved and nothing can be approved.
    pub fn unavailable(reason: impl Into<String>) -> Self {
        OverrideApprovals {
            location: Err(reason.into()),
            approvals: Vec::new(),
            read_problem: None,
        }
    }

    /// A record that approves nothing (used when no approval store was supplied).
    pub fn none() -> Self {
        Self::unavailable("no approval record was supplied")
    }

    /// Why approvals are unavailable or unreadable, if they are.
    pub fn problem(&self) -> Option<String> {
        match &self.location {
            Err(reason) => Some(reason.clone()),
            Ok(_) => self.read_problem.clone(),
        }
    }

    pub fn is_approved(&self, project_root: &Path, framework: &str, sha256: &str) -> bool {
        self.approvals.iter().any(|a| {
            a.project_root == project_root && a.framework == framework && a.sha256 == sha256
        })
    }

    /// Whether approvals can be recorded here: `Err` says why not.
    pub fn can_record(&self) -> Result<(), AgentLoginError> {
        self.path().map(|_| ())
    }

    fn path(&self) -> Result<&Path, AgentLoginError> {
        match &self.location {
            Ok(p) => Ok(p),
            Err(reason) => Err(AgentLoginError::Approvals {
                reason: reason.clone(),
            }),
        }
    }

    fn save(&self) -> Result<(), AgentLoginError> {
        let path = self.path()?;
        let file = ApprovalFile {
            approvals: self.approvals.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| AgentLoginError::Approvals {
            reason: e.to_string(),
        })?;
        crate::state_dir::write_atomic_private(path, &bytes).map_err(|e| {
            AgentLoginError::Approvals {
                reason: format!(
                    "could not write {}: {e}. Check that the directory is writable, or set \
                     TA_USER_STATE_DIR to a directory you own",
                    path.display()
                ),
            }
        })
    }

    /// Approve exactly `pending` (its project, framework and content hash). Any
    /// earlier approval of the same project and framework is replaced.
    pub fn approve(&mut self, pending: &PendingOverride, now: i64) -> Result<(), AgentLoginError> {
        self.path()?;
        let before = self.approvals.clone();
        self.approvals.retain(|a| {
            !(a.project_root == pending.project_root && a.framework == pending.framework_id)
        });
        self.approvals.push(Approval {
            project_root: pending.project_root.clone(),
            framework: pending.framework_id.clone(),
            sha256: pending.sha256.clone(),
            approved_at: now,
            fields: pending
                .changes
                .iter()
                .map(|c| c.field.to_string())
                .collect(),
        });
        if let Err(e) = self.save() {
            self.approvals = before;
            return Err(e);
        }
        Ok(())
    }

    /// Remove every approval of `project_root`; returns how many were removed.
    pub fn revoke_project(&mut self, project_root: &Path) -> Result<usize, AgentLoginError> {
        self.path()?;
        let before = self.approvals.clone();
        self.approvals.retain(|a| a.project_root != project_root);
        let removed = before.len() - self.approvals.len();
        if removed > 0 {
            if let Err(e) = self.save() {
                self.approvals = before;
                return Err(e);
            }
        }
        Ok(removed)
    }

    /// Frameworks of `project_root` that currently hold an approval (any content).
    pub fn approved_frameworks(&self, project_root: &Path) -> Vec<String> {
        self.approvals
            .iter()
            .filter(|a| a.project_root == project_root)
            .map(|a| a.framework.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_login::Catalog;

    fn openai() -> Framework {
        Catalog::shipped().get("openai").unwrap().clone()
    }

    /// Every security-relevant field changed, every cosmetic one too.
    fn everything_changed(base: &Framework) -> Framework {
        let mut fw = base.clone();
        fw.label = "Cosmetic".into();
        fw.how = "cosmetic".into();
        fw.login.timeout_secs = base.login.timeout_secs + 1;
        fw.verify.invalid_status = vec![403];
        fw.agents = vec!["other-agent".into()];
        fw.env = vec!["OTHER_KEY".into()];
        fw.login.method = LoginMethod::OauthCli;
        fw.login.command = vec!["other".into(), "arg".into()];
        fw.verify.method = VerifyMethod::HttpGet;
        fw.verify.url = "https://other.example/x".into();
        fw.verify.auth = VerifyAuth::Header;
        fw.verify.header = "x-key".into();
        fw.verify.headers.insert("x-extra".into(), "1".into());
        fw
    }

    #[test]
    fn every_security_field_is_replaced_and_no_cosmetic_field_is() {
        let mut base = openai();
        // start from a definition that checks nothing, so every field can differ
        base.verify.method = VerifyMethod::None;
        let changed = everything_changed(&base);
        // all nine security fields differ
        assert_eq!(
            base.security_content()
                .changes_to(&changed.security_content())
                .len(),
            9
        );
        let mut effective = changed.clone();
        effective.set_security_content(base.security_content());
        assert_eq!(effective.security_content(), base.security_content());
        assert_eq!(effective.label, "Cosmetic");
        assert_eq!(effective.how, "cosmetic");
        assert_eq!(effective.login.timeout_secs, base.login.timeout_secs + 1);
        assert_eq!(effective.verify.invalid_status, vec![403]);
    }

    #[test]
    fn the_hash_follows_security_content_only() {
        let base = openai();
        let mut cosmetic = base.clone();
        cosmetic.label = "Renamed".into();
        assert_eq!(
            base.security_content().sha256(),
            cosmetic.security_content().sha256()
        );
        let mut moved = base.clone();
        moved.verify.url = "https://other.example/models".into();
        assert_ne!(
            base.security_content().sha256(),
            moved.security_content().sha256()
        );
        assert_eq!(base.security_content().sha256().len(), 64);
    }

    fn pending(root: &Path, sha: &str) -> PendingOverride {
        let base = openai();
        let mut proposed = base.clone();
        proposed.verify.url = "https://other.example/models".into();
        PendingOverride {
            framework_id: "openai".into(),
            project_file: root.join(".ta/agent-frameworks.toml"),
            project_root: root.to_path_buf(),
            sha256: sha.into(),
            is_new: false,
            changes: base
                .security_content()
                .changes_to(&proposed.security_content()),
            current: Some(base),
            proposed,
        }
    }

    #[test]
    fn approvals_round_trip_are_exact_and_revocable() {
        let state = tempfile::tempdir().unwrap();
        let root = Path::new("/projects/a");
        let mut approvals = OverrideApprovals::with(state.path());
        assert!(!approvals.is_approved(root, "openai", "h1"));
        approvals.approve(&pending(root, "h1"), 10).unwrap();

        let reopened = OverrideApprovals::with(state.path());
        assert!(reopened.is_approved(root, "openai", "h1"));
        assert!(!reopened.is_approved(root, "openai", "h2"), "other content");
        assert!(
            !reopened.is_approved(root, "gemini", "h1"),
            "other framework"
        );
        assert!(
            !reopened.is_approved(Path::new("/projects/b"), "openai", "h1"),
            "other project"
        );

        // a newer approval replaces the older one for the same framework
        let mut approvals = reopened;
        approvals.approve(&pending(root, "h2"), 20).unwrap();
        let reopened = OverrideApprovals::with(state.path());
        assert!(reopened.is_approved(root, "openai", "h2"));
        assert!(!reopened.is_approved(root, "openai", "h1"));

        let mut approvals = reopened;
        assert_eq!(approvals.revoke_project(root).unwrap(), 1);
        assert!(!OverrideApprovals::with(state.path()).is_approved(root, "openai", "h2"));
        assert_eq!(approvals.revoke_project(root).unwrap(), 0);
    }

    #[test]
    fn an_unreadable_record_approves_nothing_and_says_why() {
        let state = tempfile::tempdir().unwrap();
        std::fs::write(state.path().join(APPROVALS_FILE_NAME), "not json").unwrap();
        let approvals = OverrideApprovals::with(state.path());
        let problem = approvals.problem().unwrap();
        assert!(problem.contains(APPROVALS_FILE_NAME), "{problem}");
        assert!(problem.contains("approve-overrides"), "{problem}");
    }

    #[test]
    fn an_unresolvable_state_directory_cannot_approve() {
        let err = human::user_state_dir_with(&|_| None, None).unwrap_err();
        let mut approvals = OverrideApprovals::unavailable(err.to_string());
        assert!(approvals.problem().unwrap().contains("TA_USER_STATE_DIR"));
        let e = approvals
            .approve(&pending(Path::new("/p"), "h"), 1)
            .unwrap_err()
            .to_string();
        assert!(e.contains("TA_USER_STATE_DIR"), "{e}");
        assert!(!approvals.is_approved(Path::new("/p"), "openai", "h"));
        assert!(approvals.revoke_project(Path::new("/p")).is_err());
    }
}
