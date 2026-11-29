//! The human credential this plugin presents to the daemon.
//!
//! The daemon refuses approve, deny, apply, command execution and answering an
//! agent question from any caller without it (loopback included). A person
//! creates it once with `ta login --file`; this plugin then reads it from
//! `$TA_HUMAN_CREDENTIAL` or the owner-only file in the per-user state
//! directory (an absolute `$TA_USER_STATE_DIR`, else `~/.config/ta/human`; an
//! unresolvable directory is an error, never the working directory). When absent the
//! daemon's refusal says "run `ta login`".

use std::path::{Path, PathBuf};

/// Header the daemon reads the credential from.
pub const CREDENTIAL_HEADER: &str = "x-ta-human-credential";

/// Advisory header telling the daemon this plugin runs under an agent, so
/// approvals it relays are labeled `agent_delegated` in the audit trail. Audit
/// only, not a security control (an agent can unset the variables).
pub const ACTOR_CONTEXT_HEADER: &str = "x-ta-actor-context";

/// Environment variables whose presence marks an agent launch (the same list
/// the `ta` CLI uses).
const AGENT_MARKER_VARS: &[&str] = &[
    "TA_AGENT_CONTEXT",
    "TA_IS_STAGING",
    "TA_AGENT_ID",
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
];
const MAX_REASONS: usize = 5;

/// The `X-TA-Actor-Context` value for this environment, or `None` for a person.
/// Format: `agent_delegated; reasons=<percent-encoded>,<...>`.
pub fn actor_context_value(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let mut reasons: Vec<String> = AGENT_MARKER_VARS
        .iter()
        .filter(|v| env(v).is_some_and(|x| !x.is_empty()))
        .map(|v| format!("{v} is set"))
        .collect();
    if let Some(mode) = env("TA_CALLER_MODE").filter(|m| !m.is_empty() && m != "normal") {
        reasons.push(format!("TA_CALLER_MODE={mode}"));
    }
    if env("TA_CHAT_MODE").is_some_and(|v| !v.is_empty()) {
        reasons.push("TA_CHAT_MODE is set".to_string());
    }
    if reasons.is_empty() {
        return None;
    }
    let encoded: Vec<String> = reasons
        .iter()
        .take(MAX_REASONS)
        .map(|r| {
            r.chars()
                .take(60)
                .collect::<String>()
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'=') {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect()
        })
        .collect();
    Some(format!("agent_delegated; reasons={}", encoded.join(",")))
}

const STATE_DIR_ENV: &str = "TA_USER_STATE_DIR";

/// Why the per-user state directory cannot be determined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateDirError {
    NoHome,
    RelativeOverride { value: String },
    RelativeHome { home: PathBuf },
}

impl std::fmt::Display for StateDirError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoHome => write!(
                f,
                "cannot determine the per-user TA state directory: {STATE_DIR_ENV} is not set and \
                 this process has no home directory (HOME/USERPROFILE is unset or empty). Set \
                 {STATE_DIR_ENV} to an absolute directory you own, or set HOME. The Discord \
                 plugin will not fall back to the current working directory."
            ),
            Self::RelativeOverride { value } => write!(
                f,
                "{STATE_DIR_ENV} is set to {value:?}, which is not an absolute path. A relative \
                 state directory would resolve differently in every working directory. Set \
                 {STATE_DIR_ENV} to an absolute directory, or unset it to use ~/.config/ta/human."
            ),
            Self::RelativeHome { home } => write!(
                f,
                "the home directory {home:?} is not an absolute path, so the per-user TA state \
                 directory cannot be derived from it. Set HOME to an absolute path, or set \
                 {STATE_DIR_ENV} to an absolute directory you own."
            ),
        }
    }
}

impl std::error::Error for StateDirError {}

/// The per-user state directory for the human credential. This plugin is a
/// separate workspace without a `ta-credentials` dependency, so it mirrors the
/// rule of `ta_credentials::human::user_state_dir_with`: an absolute
/// `$TA_USER_STATE_DIR` wins, else `<home>/.config/ta/human`; a missing or
/// relative location is an error, never the current directory. Keep the two
/// in step.
pub fn state_dir_with(env: &dyn Fn(&str) -> Option<String>) -> Result<PathBuf, StateDirError> {
    if let Some(dir) = env(STATE_DIR_ENV).filter(|v| !v.is_empty()) {
        if !Path::new(&dir).is_absolute() {
            return Err(StateDirError::RelativeOverride { value: dir });
        }
        return Ok(PathBuf::from(dir));
    }
    let home = env("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| env("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .ok_or(StateDirError::NoHome)?;
    if !home.is_absolute() {
        return Err(StateDirError::RelativeHome { home });
    }
    Ok(home.join(".config").join("ta").join("human"))
}

/// The credential, from the environment or the file in `dir`.
pub fn load_from(env_value: Option<String>, dir: &Path) -> Option<String> {
    env_value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| {
            std::fs::read_to_string(dir.join("credential"))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
}

/// An HTTP client that presents the credential (when one exists) on every request.
/// Fails when the state directory cannot be resolved (see [`state_dir_with`]).
pub fn client() -> Result<reqwest::Client, StateDirError> {
    let dir = state_dir_with(&|k| std::env::var(k).ok())?;
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(secret) = load_from(std::env::var("TA_HUMAN_CREDENTIAL").ok(), &dir) {
        if let Ok(mut v) = reqwest::header::HeaderValue::from_str(&secret) {
            v.set_sensitive(true);
            headers.insert(
                reqwest::header::HeaderName::from_static(CREDENTIAL_HEADER),
                v,
            );
        }
    }
    if let Some(value) = actor_context_value(&|k| std::env::var(k).ok()) {
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&value) {
            headers.insert(
                reqwest::header::HeaderName::from_static(ACTOR_CONTEXT_HEADER),
                v,
            );
        }
    }
    Ok(reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn state_dir_errors_without_override_or_home() {
        let err = state_dir_with(&env_of(&[])).unwrap_err();
        assert_eq!(err, StateDirError::NoHome);
        let msg = err.to_string();
        assert!(
            msg.contains("TA_USER_STATE_DIR") && msg.contains("HOME"),
            "{msg}"
        );
        assert_eq!(
            state_dir_with(&env_of(&[("HOME", ""), ("USERPROFILE", "")])).unwrap_err(),
            StateDirError::NoHome
        );
    }

    #[test]
    fn state_dir_rejects_relative_locations() {
        let err = state_dir_with(&env_of(&[("TA_USER_STATE_DIR", "state/human")])).unwrap_err();
        assert!(
            matches!(err, StateDirError::RelativeOverride { .. }),
            "{err}"
        );
        let err = state_dir_with(&env_of(&[("HOME", ".")])).unwrap_err();
        assert!(matches!(err, StateDirError::RelativeHome { .. }), "{err}");
    }

    #[test]
    fn state_dir_override_and_home_resolve() {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path().display().to_string();
        let over = format!("{t}/custom");
        assert_eq!(
            state_dir_with(&env_of(&[("TA_USER_STATE_DIR", &over), ("HOME", &t)])).unwrap(),
            tmp.path().join("custom")
        );
        assert_eq!(
            state_dir_with(&env_of(&[("USERPROFILE", &t)])).unwrap(),
            tmp.path().join(".config/ta/human")
        );
    }

    #[test]
    fn env_wins_then_file_then_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_from(None, dir.path()), None);
        std::fs::write(dir.path().join("credential"), "tahc_file\n").unwrap();
        assert_eq!(load_from(None, dir.path()).as_deref(), Some("tahc_file"));
        assert_eq!(
            load_from(Some(" tahc_env ".into()), dir.path()).as_deref(),
            Some("tahc_env")
        );
        assert_eq!(
            load_from(Some("  ".into()), dir.path()).as_deref(),
            Some("tahc_file")
        );
    }

    #[test]
    fn actor_context_header_only_for_agent_launches() {
        assert_eq!(actor_context_value(&|_| None), None);
        assert_eq!(
            actor_context_value(&|k| (k == "TA_CALLER_MODE").then(|| "normal".to_string())),
            None
        );
        let v = actor_context_value(&|k| (k == "CLAUDECODE").then(|| "1".to_string())).unwrap();
        assert_eq!(v, "agent_delegated; reasons=CLAUDECODE%20is%20set");
        let v =
            actor_context_value(&|k| (k == "TA_CALLER_MODE").then(|| "orchestrator".to_string()))
                .unwrap();
        assert!(v.contains("TA_CALLER_MODE=orchestrator"), "{v}");
    }
}
