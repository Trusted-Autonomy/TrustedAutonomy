//! Daemon API bearer-token store format (`daemon-tokens.json`).
//!
//! The file lives in the per-user TA state directory, outside the project
//! tree. Both the daemon (which verifies bearer tokens) and `ta token`
//! (which mints and revokes them) use this one definition so the format
//! cannot drift.
//!
//! Entries are **hashed only**: each holds `digest`, the lowercase SHA-256 hex
//! of the secret. The secret itself is shown once at creation and never
//! stored (a [`TokenRecord`] never serializes its in-memory `token` field).
//!
//! Older versions also accepted an entry that holds the plaintext secret in
//! `token`. That form is no longer accepted: such an entry never
//! authenticates, writers refuse to touch a file that contains one, and the
//! one-time rewrite is [`migrate_file`] (`ta token migrate --kind daemon`, also
//! run by `ta doctor --fix`). The migration hashes the secret that is already
//! in the file, so every client that holds that secret keeps working.
//!
//! Secrets are compared by digest in constant time.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Duration, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The command that rewrites plaintext entries into hashed ones. Spelled out
/// in every refusal message.
pub const MIGRATE_COMMAND: &str = "ta token migrate --kind daemon";

/// Token permission scopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenScope {
    Read,
    /// Service-account scope for relays (the Wayfinder poller): may read the
    /// attention feed and call the relay endpoints (whiteboard, state
    /// changes), but is never accepted as a human for approve, deny, apply or
    /// answer. A relayed human action must carry that human's own assertion.
    Relay,
    Write,
    Admin,
}

impl TokenScope {
    pub fn allows_write(&self) -> bool {
        matches!(self, Self::Relay | Self::Write | Self::Admin)
    }

    /// Whether a bare token of this scope can stand in for a human on the
    /// gated routes (remote callers only; see `api::auth`). `Relay` cannot.
    pub fn counts_as_human(&self) -> bool {
        matches!(self, Self::Write | Self::Admin)
    }

    #[allow(dead_code)]
    pub fn allows_admin(&self) -> bool {
        matches!(self, Self::Admin)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Relay => "relay",
            Self::Write => "write",
            Self::Admin => "admin",
        }
    }

    /// Parse the scopes `ta token create --kind daemon` may mint. `admin` is
    /// deliberately not mintable from the CLI.
    pub fn parse_mintable(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "read" => Ok(Self::Read),
            "relay" => Ok(Self::Relay),
            "write" => Ok(Self::Write),
            other => Err(format!(
                "unknown daemon token scope '{other}'. Use one of: relay, read, write."
            )),
        }
    }
}

/// One entry in `daemon-tokens.json`.
#[derive(Clone, Serialize, Deserialize)]
pub struct TokenRecord {
    /// Plaintext secret. Only ever set in memory, on the record returned by a
    /// fresh mint, or on an old-format entry read from disk (so it can be
    /// detected and migrated). It is never serialized, so no writer can put a
    /// secret back into the file.
    #[serde(default, skip_serializing)]
    pub token: String,
    /// SHA-256 hex digest of the secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    /// Stable identifier shown by `ta token list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub scope: TokenScope,
    pub created_at: DateTime<Utc>,
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<DateTime<Utc>>,
}

// Hand-written so a `{:?}` of an old-format entry never prints its plaintext secret.
impl std::fmt::Debug for TokenRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenRecord")
            .field(
                "token",
                &if self.token.is_empty() {
                    ""
                } else {
                    "<redacted>"
                },
            )
            .field("digest", &self.digest)
            .field("id", &self.id)
            .field("scope", &self.scope)
            .field("created_at", &self.created_at)
            .field("label", &self.label)
            .field("expires_at", &self.expires_at)
            .field("revoked_at", &self.revoked_at)
            .finish()
    }
}

/// Lowercase SHA-256 hex of a secret.
pub fn digest_of(secret: &str) -> String {
    let d = Sha256::digest(secret.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time equality for two equal-purpose byte strings (digests).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

/// A fresh random secret in the daemon's `ta_<64 hex>` format.
pub fn generate_secret() -> String {
    let bytes: [u8; 32] = rand::thread_rng().gen();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("ta_{hex}")
}

fn new_id() -> String {
    let id_bytes: [u8; 4] = rand::thread_rng().gen();
    format!(
        "dt-{}",
        id_bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

impl TokenRecord {
    /// Whether `secret` is this record's secret. Compares digests in constant
    /// time; ignores expiry and revocation (see [`TokenRecord::is_active`]).
    /// An entry with no digest (an old plaintext entry) never matches.
    pub fn matches(&self, secret: &str) -> bool {
        match &self.digest {
            Some(d) => ct_eq(d.as_bytes(), digest_of(secret).as_bytes()),
            None => false,
        }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.map(|e| e <= now).unwrap_or(false)
    }

    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        !self.is_revoked() && !self.is_expired(now)
    }

    /// Identifier for display: the id, or a digest-derived one for an entry
    /// that has none (never derived from a plaintext secret).
    pub fn display_id(&self) -> String {
        match (&self.id, &self.digest) {
            (Some(i), _) => i.clone(),
            (None, Some(d)) => format!("dg-{}", &d[..8.min(d.len())]),
            (None, None) => "plaintext".into(),
        }
    }

    /// First 12 hex characters of the digest, for `list` output.
    pub fn short_digest(&self) -> String {
        self.digest
            .as_ref()
            .map(|d| d[..12.min(d.len())].to_string())
            .unwrap_or_else(|| "-".into())
    }

    /// Whether this entry, as read from disk, holds the secret in plain text
    /// (the old format). Such an entry is refused.
    pub fn carries_plaintext_secret(&self) -> bool {
        !self.token.is_empty()
    }
}

/// Mint a digest-only record. Returns `(record_to_store, secret)`; show the
/// secret once and store only the record.
pub fn mint(
    scope: TokenScope,
    label: Option<String>,
    expires_in: Option<Duration>,
) -> (TokenRecord, String) {
    let secret = generate_secret();
    let now = Utc::now();
    let rec = TokenRecord {
        token: String::new(),
        digest: Some(digest_of(&secret)),
        id: Some(new_id()),
        scope,
        created_at: now,
        label,
        expires_at: expires_in.map(|d| now + d),
        revoked_at: None,
    };
    (rec, secret)
}

/// Find the active record that `secret` belongs to. Every record is compared
/// (no early exit on the first byte difference).
pub fn verify<'a>(
    records: &'a [TokenRecord],
    secret: &str,
    now: DateTime<Utc>,
) -> Option<&'a TokenRecord> {
    let mut found = None;
    for r in records {
        if r.matches(secret) && r.is_active(now) {
            found = Some(r);
        }
    }
    found
}

/// Describe the plaintext entries of a file for a refusal message (labels and
/// ids only, never a secret).
fn describe_plaintext(records: &[TokenRecord]) -> String {
    records
        .iter()
        .filter(|r| r.carries_plaintext_secret())
        .map(|r| {
            format!(
                "'{}' (scope {})",
                r.label
                    .as_deref()
                    .or(r.id.as_deref())
                    .unwrap_or("unlabelled"),
                r.scope.as_str()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn plaintext_refusal(path: &Path, records: &[TokenRecord]) -> String {
    let n = records
        .iter()
        .filter(|r| r.carries_plaintext_secret())
        .count();
    format!(
        "the daemon token file {} holds {n} token(s) with the secret stored in plain text: {}. \
         TA no longer accepts that format. Run `{MIGRATE_COMMAND}` once to store only a SHA-256 \
         digest instead; the secrets stay the same, so clients that already hold them keep \
         working. `ta doctor --fix` does the same. Nothing was changed.",
        path.display(),
        describe_plaintext(records)
    )
}

/// Read the token file as it is, including old plaintext entries. A missing
/// file is an empty store; an unreadable or malformed file is an error. Used
/// to list and to migrate; every other caller wants [`load_file`] or
/// [`load_file_for_verify`].
pub fn load_file_raw(path: &Path) -> Result<Vec<TokenRecord>, String> {
    if !path.exists() {
        return Ok(vec![]);
    }
    let content = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "could not read the daemon token file {} ({e}). Check its permissions.",
            path.display()
        )
    })?;
    if content.trim().is_empty() {
        return Ok(vec![]);
    }
    serde_json::from_str(&content).map_err(|e| {
        format!(
            "the daemon token file {} is not valid JSON ({e}). Fix or remove it; nothing was changed.",
            path.display()
        )
    })
}

/// Read the token file for a writer (`ta token create`/`revoke`). Refuses a
/// file that still holds a plaintext entry, with the migration command, so a
/// writer can never rewrite (and so silently drop or keep) a plaintext secret.
pub fn load_file(path: &Path) -> Result<Vec<TokenRecord>, String> {
    let records = load_file_raw(path)?;
    if records.iter().any(TokenRecord::carries_plaintext_secret) {
        return Err(plaintext_refusal(path, &records));
    }
    Ok(records)
}

/// The records the daemon may verify against, plus the refusal text when old
/// plaintext entries were skipped (the daemon logs it; those entries never
/// authenticate, the hashed ones keep working).
pub fn load_file_for_verify(path: &Path) -> Result<(Vec<TokenRecord>, Option<String>), String> {
    let records = load_file_raw(path)?;
    if !records.iter().any(TokenRecord::carries_plaintext_secret) {
        return Ok((records, None));
    }
    let refusal = plaintext_refusal(path, &records);
    let hashed = records
        .into_iter()
        .filter(|r| !r.carries_plaintext_secret())
        .collect();
    Ok((hashed, Some(refusal)))
}

/// What [`migrate_file`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationOutcome {
    /// Display ids of the entries rewritten to hashed form.
    pub migrated: Vec<String>,
    /// Entries that were already hashed and were left as they were.
    pub already_hashed: usize,
}

/// One-time rewrite of old plaintext entries to hashed form. The digest is
/// computed from the secret already in the file, so the secret every client
/// holds keeps working. Scope, label, creation, expiry and revocation are
/// kept; an entry without an id gets one. The plaintext is not copied
/// anywhere (no backup file). Nothing is written when there is nothing to
/// migrate. Safe to re-run.
pub fn migrate_file(path: &Path) -> Result<MigrationOutcome, String> {
    let mut records = load_file_raw(path)?;
    let mut migrated = Vec::new();
    let mut already_hashed = 0usize;
    for r in &mut records {
        if !r.carries_plaintext_secret() {
            already_hashed += 1;
            continue;
        }
        if r.digest.is_none() {
            r.digest = Some(digest_of(&r.token));
        }
        r.token = String::new();
        if r.id.is_none() {
            r.id = Some(new_id());
        }
        migrated.push(r.display_id());
    }
    if migrated.is_empty() {
        return Ok(MigrationOutcome {
            migrated,
            already_hashed,
        });
    }
    save_file(path, &records).map_err(|e| {
        format!(
            "could not rewrite the daemon token file {} ({e}). It was left as it was. Check that \
             the directory is writable, then run `{MIGRATE_COMMAND}` again.",
            path.display()
        )
    })?;
    Ok(MigrationOutcome {
        migrated,
        already_hashed,
    })
}

/// Atomically write the token file (tmp + rename), owner-only on Unix. The
/// temporary name is unique per call, so two writers never share one.
pub fn save_file(path: &Path, records: &[TokenRecord]) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json =
        serde_json::to_string_pretty(records).map_err(|e| std::io::Error::other(e.to_string()))?;
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN_SECRET: &str = "ta_legacy_secret_for_test";

    fn plaintext_file(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("daemon-tokens.json");
        let json = format!(
            r#"[{{"token":"{PLAIN_SECRET}","scope":"write","created_at":"2026-01-01T00:00:00Z","label":"old-poller"}}]"#
        );
        std::fs::write(&path, json).unwrap();
        path
    }

    #[test]
    fn mint_stores_digest_not_secret() {
        let (rec, secret) = mint(TokenScope::Relay, Some("poller".into()), None);
        let json = serde_json::to_string(&rec).unwrap();
        assert!(!json.contains(&secret));
        assert!(json.contains(&digest_of(&secret)));
        assert!(rec.matches(&secret));
        assert!(!rec.matches("ta_other"));
    }

    #[test]
    fn a_plaintext_entry_never_authenticates() {
        let json = format!(
            r#"[{{"token":"{PLAIN_SECRET}","scope":"write","created_at":"2026-01-01T00:00:00Z","label":null}}]"#
        );
        let recs: Vec<TokenRecord> = serde_json::from_str(&json).unwrap();
        assert!(recs[0].carries_plaintext_secret());
        assert!(
            verify(&recs, PLAIN_SECRET, Utc::now()).is_none(),
            "a plaintext entry must not verify"
        );
    }

    #[test]
    fn a_record_can_never_serialize_a_plaintext_secret() {
        let (mut rec, secret) = mint(TokenScope::Write, None, None);
        rec.token = secret.clone();
        let json = serde_json::to_string(&rec).unwrap();
        assert!(!json.contains(&secret), "the secret must not be written");
    }

    #[test]
    fn writers_refuse_a_file_with_a_plaintext_entry_and_name_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let path = plaintext_file(dir.path());
        let before = std::fs::read_to_string(&path).unwrap();
        let err = load_file(&path).unwrap_err();
        assert!(err.contains(MIGRATE_COMMAND), "{err}");
        assert!(err.contains("old-poller"), "{err}");
        assert!(!err.contains(PLAIN_SECRET), "the secret must not be echoed");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn the_daemon_skips_plaintext_entries_but_keeps_hashed_ones_working() {
        let dir = tempfile::tempdir().unwrap();
        let path = plaintext_file(dir.path());
        let (hashed, secret) = mint(TokenScope::Relay, Some("poller".into()), None);
        let mut records = load_file_raw(&path).unwrap();
        records.push(hashed);
        // save_file never writes the plaintext, so splice the file by hand.
        let mut value: serde_json::Value = serde_json::to_value(&records).unwrap();
        value[0]["token"] = serde_json::Value::String(PLAIN_SECRET.into());
        std::fs::write(&path, value.to_string()).unwrap();

        let (usable, refusal) = load_file_for_verify(&path).unwrap();
        assert_eq!(usable.len(), 1);
        assert!(verify(&usable, &secret, Utc::now()).is_some());
        assert!(verify(&usable, PLAIN_SECRET, Utc::now()).is_none());
        let refusal = refusal.expect("the skipped entry is reported");
        assert!(refusal.contains(MIGRATE_COMMAND), "{refusal}");
    }

    #[test]
    fn migration_keeps_the_same_secret_working_and_removes_it_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = plaintext_file(dir.path());
        let out = migrate_file(&path).unwrap();
        assert_eq!(out.migrated.len(), 1);
        assert_eq!(out.already_hashed, 0);

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(PLAIN_SECRET), "plaintext must be gone: {raw}");
        assert!(raw.contains(&digest_of(PLAIN_SECRET)));
        let recs = load_file(&path).expect("the migrated file loads for writers");
        let found = verify(&recs, PLAIN_SECRET, Utc::now()).expect("same secret still works");
        assert_eq!(found.scope, TokenScope::Write);
        assert_eq!(found.label.as_deref(), Some("old-poller"));
        assert!(found.id.as_deref().unwrap().starts_with("dt-"));
        // No stray temporary or backup file holds the secret.
        for e in std::fs::read_dir(dir.path()).unwrap().flatten() {
            let text = std::fs::read_to_string(e.path()).unwrap_or_default();
            assert!(!text.contains(PLAIN_SECRET), "{}", e.path().display());
        }
    }

    #[test]
    fn migration_is_a_no_op_on_a_hashed_file_and_on_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon-tokens.json");
        let none = migrate_file(&path).unwrap();
        assert!(none.migrated.is_empty());
        assert!(!path.exists(), "nothing to migrate must not create a file");
        let (rec, _s) = mint(TokenScope::Read, None, None);
        save_file(&path, &[rec]).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let out = migrate_file(&path).unwrap();
        assert_eq!(out.already_hashed, 1);
        assert!(out.migrated.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn migration_keeps_revocation_and_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon-tokens.json");
        let json = format!(
            r#"[{{"token":"{PLAIN_SECRET}","scope":"read","created_at":"2026-01-01T00:00:00Z","label":"x","revoked_at":"2026-02-01T00:00:00Z"}}]"#
        );
        std::fs::write(&path, json).unwrap();
        migrate_file(&path).unwrap();
        let recs = load_file(&path).unwrap();
        assert!(recs[0].is_revoked());
        assert!(
            verify(&recs, PLAIN_SECRET, Utc::now()).is_none(),
            "a revoked legacy token must stay revoked"
        );
    }

    #[test]
    fn expired_and_revoked_are_rejected() {
        let (mut rec, secret) = mint(TokenScope::Read, None, Some(Duration::minutes(-1)));
        assert!(verify(std::slice::from_ref(&rec), &secret, Utc::now()).is_none());
        rec.expires_at = None;
        assert!(verify(std::slice::from_ref(&rec), &secret, Utc::now()).is_some());
        rec.revoked_at = Some(Utc::now());
        assert!(verify(&[rec], &secret, Utc::now()).is_none());
    }

    #[test]
    fn ct_eq_behaves() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }

    #[test]
    fn save_and_load_roundtrip_and_malformed_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon-tokens.json");
        assert!(load_file(&path).unwrap().is_empty());
        let (rec, secret) = mint(TokenScope::Write, Some("w".into()), None);
        save_file(&path, &[rec]).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(&secret));
        assert_eq!(load_file(&path).unwrap().len(), 1);
        std::fs::write(&path, "not json").unwrap();
        assert!(load_file(&path).is_err());
    }

    #[test]
    fn save_leaves_no_temporary_file_and_uses_a_fresh_name_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon-tokens.json");
        let (rec, _s) = mint(TokenScope::Read, None, None);
        save_file(&path, std::slice::from_ref(&rec)).unwrap();
        save_file(&path, &[rec]).unwrap();
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["daemon-tokens.json".to_string()], "{names:?}");
    }

    #[test]
    fn parse_mintable_rejects_admin() {
        assert!(TokenScope::parse_mintable("admin").is_err());
        assert_eq!(
            TokenScope::parse_mintable("Relay").unwrap(),
            TokenScope::Relay
        );
    }

    #[test]
    fn debug_output_does_not_contain_a_plaintext_secret() {
        let json = format!(
            r#"[{{"token":"{PLAIN_SECRET}","scope":"write","created_at":"2026-01-01T00:00:00Z","label":null}}]"#
        );
        let recs: Vec<TokenRecord> = serde_json::from_str(&json).unwrap();
        assert!(!format!("{:?}", recs[0]).contains(PLAIN_SECRET));
    }
}
