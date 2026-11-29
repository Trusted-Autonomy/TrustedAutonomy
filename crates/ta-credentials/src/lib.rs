//! # ta-credentials
//!
//! Credential vault and identity broker for Trusted Autonomy.
//!
//! Agents must never hold raw credentials. TA acts as an identity broker —
//! agents request access, TA provides scoped, short-lived session tokens.
//!
//! ## Backends
//!
//! - **FileVault** (default): JSON file at `.ta/credentials.json` with
//!   restrictive file permissions. Suitable for local development.
//!
//! ## Usage
//!
//! ```ignore
//! let config = CredentialsConfig::for_project(".");
//! let mut vault = FileVault::open(&config)?;
//! let cred = vault.add("gmail", "google", "token...", vec!["gmail.send".into()])?;
//! let token = vault.issue_token(cred.id, "agent-1", vec!["gmail.send".into()], 3600)?;
//! ```

pub mod agent_login;
pub mod agent_login_overrides;
pub mod config;
pub mod connector_registry;
pub mod custody;
pub mod daemon_tokens;
pub mod encryption;
pub mod error;
pub mod file_vault;
pub mod human;
pub mod keychain;
pub mod outcome_keys;
pub mod state;
pub mod state_dir;
pub mod vault;

pub use config::CredentialsConfig;
pub use connector_registry::{ConnectorEntry, ConnectorRegistry};
pub use encryption::KeyCustody;
pub use error::VaultError;
pub use file_vault::FileVault;
pub use vault::{Credential, CredentialSummary, CredentialVault, SessionToken};
