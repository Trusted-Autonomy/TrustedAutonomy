// file_vault.rs — Filesystem-backed credential vault.
//
// Stores credentials as an age-encrypted blob at the configured vault path
// (v0.17.6.2). The age identity is held in the OS keychain where available,
// falling back to an owner-only key file in the per-user state directory for a
// project vault, never next to the vault (see `encryption::load_or_create_identity`).
// File permissions on the vault itself remain owner-only (0600) as a second
// layer of protection. The vault must be age ciphertext: a file that is not
// (including a plaintext-JSON vault from before encryption at rest) is refused
// with `VaultError::NotEncrypted`, never loaded, converted or overwritten.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use tracing::{debug, info};
use uuid::Uuid;

use crate::config::CredentialsConfig;
use crate::encryption::{self, KeyCustody};
use crate::error::VaultError;
use crate::vault::{Credential, CredentialSummary, CredentialVault, SessionToken};

/// Persistent state stored in the vault file.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct VaultData {
    credentials: Vec<Credential>,
    tokens: Vec<SessionToken>,
}

/// Filesystem-backed credential vault.
///
/// Credentials are stored as an age-encrypted blob (v0.17.6.2). File
/// permissions on the vault file additionally restrict access to the current
/// user. Session tokens are stored alongside credentials and cleaned up on
/// validation.
pub struct FileVault {
    vault_path: PathBuf,
    data: VaultData,
    identity: age::x25519::Identity,
    key_custody: KeyCustody,
}

impl FileVault {
    /// Open or create a vault at the configured path.
    ///
    /// A missing or zero-byte file is a fresh vault. Any other content must be
    /// age ciphertext; anything else is refused (`VaultError::NotEncrypted`)
    /// before a key is read or created, and the file is left untouched.
    pub fn open(config: &CredentialsConfig) -> Result<Self, VaultError> {
        let vault_path = config.vault_path.clone();
        let vault_dir = vault_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        // Read the vault first: whether it already holds ciphertext decides if a
        // missing key may be replaced. A fresh key can never decrypt an existing
        // vault, so with ciphertext on disk and no key in the active custody the
        // open fails (`VaultError::KeyMissing`) without creating one.
        let existing = if vault_path.exists() {
            Some(fs::read(&vault_path)?)
        } else {
            None
        }
        .filter(|raw| !raw.is_empty());
        if let Some(raw) = &existing {
            if !encryption::looks_like_age_ciphertext(raw) {
                return Err(VaultError::NotEncrypted {
                    path: vault_path,
                    found: encryption::describe_non_age(raw),
                });
            }
        }
        let creation = if existing.is_some() {
            encryption::KeyCreation::Forbidden {
                vault_path: vault_path.clone(),
            }
        } else {
            encryption::KeyCreation::Allowed
        };
        let (identity, key_custody) =
            encryption::load_identity(&vault_dir, config.use_keychain, creation)?;

        let data = if let Some(raw) = existing {
            debug!(?vault_path, "loading existing vault");
            let plaintext = encryption::decrypt(&identity, &vault_path, &raw)?;
            serde_json::from_slice(&plaintext)?
        } else {
            debug!(?vault_path, "creating new empty vault");
            VaultData::default()
        };

        Ok(Self {
            vault_path,
            data,
            identity,
            key_custody,
        })
    }

    /// Which key custody backend is protecting this vault's encryption key.
    pub fn key_custody(&self) -> &KeyCustody {
        &self.key_custody
    }

    /// Persist vault state to disk, encrypted to the vault's age identity.
    fn save(&self) -> Result<(), VaultError> {
        if let Some(parent) = self.vault_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let plaintext = serde_json::to_vec(&self.data)?;
        let ciphertext = encryption::encrypt(&self.identity, &plaintext)?;

        // Write a sibling temp file (owner-only from creation), flush it to
        // disk, then rename over the live vault: a crash or a full disk
        // leaves the previous vault intact instead of a truncated one.
        let mut tmp_name = self.vault_path.as_os_str().to_owned();
        tmp_name.push(format!(".{}.tmp", Uuid::new_v4().simple()));
        let tmp = PathBuf::from(tmp_name);
        let written = (|| -> std::io::Result<()> {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&tmp)?;
            f.write_all(&ciphertext)?;
            f.sync_all()?;
            fs::rename(&tmp, &self.vault_path)
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(VaultError::Other(format!(
                "could not write the credential vault at {}: {e}. The previous vault file \
                 was left unchanged. Check free disk space and that the directory is \
                 writable by this user.",
                self.vault_path.display()
            )));
        }
        Ok(())
    }

    /// Remove expired tokens from the vault.
    fn gc_expired_tokens(&mut self) {
        let before = self.data.tokens.len();
        self.data.tokens.retain(|t| !t.is_expired());
        let removed = before - self.data.tokens.len();
        if removed > 0 {
            debug!(removed, "garbage-collected expired session tokens");
        }
    }
}

impl CredentialVault for FileVault {
    fn add(
        &mut self,
        name: &str,
        service: &str,
        secret: &str,
        scopes: Vec<String>,
    ) -> Result<Credential, VaultError> {
        // Check for duplicate name.
        if self.data.credentials.iter().any(|c| c.name == name) {
            return Err(VaultError::DuplicateName(name.to_string()));
        }

        let cred = Credential {
            id: Uuid::new_v4(),
            name: name.to_string(),
            service: service.to_string(),
            secret: secret.to_string(),
            scopes,
            created_at: Utc::now(),
            expires_at: None,
        };

        self.data.credentials.push(cred.clone());
        self.save()?;
        info!(name, service, "credential added to vault");
        Ok(cred)
    }

    fn list(&self) -> Result<Vec<CredentialSummary>, VaultError> {
        Ok(self
            .data
            .credentials
            .iter()
            .map(CredentialSummary::from)
            .collect())
    }

    fn get(&self, id: Uuid) -> Result<Credential, VaultError> {
        self.data
            .credentials
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or(VaultError::NotFound(id))
    }

    fn update(&mut self, id: Uuid, secret: &str) -> Result<Credential, VaultError> {
        let cred = self
            .data
            .credentials
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or(VaultError::NotFound(id))?;
        cred.secret = secret.to_string();
        let updated = cred.clone();
        self.save()?;
        info!(%id, name = %updated.name, "credential secret rotated");
        Ok(updated)
    }

    fn revoke(&mut self, id: Uuid) -> Result<(), VaultError> {
        let before = self.data.credentials.len();
        self.data.credentials.retain(|c| c.id != id);
        if self.data.credentials.len() == before {
            return Err(VaultError::NotFound(id));
        }
        // Also revoke any tokens for this credential.
        self.data.tokens.retain(|t| t.credential_id != id);
        self.save()?;
        info!(%id, "credential revoked");
        Ok(())
    }

    fn issue_token(
        &mut self,
        credential_id: Uuid,
        agent_id: &str,
        scopes: Vec<String>,
        ttl_secs: u64,
    ) -> Result<SessionToken, VaultError> {
        // Verify the credential exists.
        if !self.data.credentials.iter().any(|c| c.id == credential_id) {
            return Err(VaultError::NotFound(credential_id));
        }

        self.gc_expired_tokens();

        let now = Utc::now();
        let token = SessionToken {
            token_id: Uuid::new_v4(),
            credential_id,
            agent_id: agent_id.to_string(),
            allowed_scopes: scopes,
            issued_at: now,
            expires_at: now + Duration::seconds(ttl_secs as i64),
        };

        self.data.tokens.push(token.clone());
        self.save()?;
        info!(%credential_id, agent_id, ttl_secs, "session token issued");
        Ok(token)
    }

    fn validate_token(&self, token_id: Uuid) -> Result<SessionToken, VaultError> {
        let token = self
            .data
            .tokens
            .iter()
            .find(|t| t.token_id == token_id)
            .cloned()
            .ok_or(VaultError::TokenNotFound(token_id))?;

        if token.is_expired() {
            return Err(VaultError::TokenExpired(token_id));
        }

        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_config(dir: &TempDir) -> CredentialsConfig {
        CredentialsConfig {
            vault_path: dir.path().join("vault.json"),
            // Never touch the real OS keychain from tests — it's a
            // process/OS-global resource, not scoped to this tempdir, so
            // using it here would make tests interfere with each other and
            // with the developer's real keychain (and can hang on macOS
            // waiting for a permission prompt in a headless run).
            use_keychain: false,
        }
    }

    #[test]
    fn add_and_list_credential() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let cred = vault
            .add("test-api", "test-service", "secret123", vec!["read".into()])
            .unwrap();
        assert_eq!(cred.name, "test-api");
        assert_eq!(cred.service, "test-service");

        let list = vault.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "test-api");
    }

    #[test]
    fn get_credential_includes_secret() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let cred = vault.add("test", "svc", "my-secret", vec![]).unwrap();
        let retrieved = vault.get(cred.id).unwrap();
        assert_eq!(retrieved.secret, "my-secret");
    }

    #[test]
    fn get_nonexistent_returns_not_found() {
        let dir = TempDir::new().unwrap();
        let vault = FileVault::open(&test_config(&dir)).unwrap();

        let result = vault.get(Uuid::new_v4());
        assert!(matches!(result, Err(VaultError::NotFound(_))));
    }

    #[test]
    fn revoke_credential() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let cred = vault.add("test", "svc", "secret", vec![]).unwrap();
        vault.revoke(cred.id).unwrap();
        assert!(vault.list().unwrap().is_empty());
    }

    #[test]
    fn update_rotates_secret_in_place() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let cred = vault
            .add("test", "svc", "old-secret", vec!["read".into()])
            .unwrap();
        let updated = vault.update(cred.id, "new-secret").unwrap();

        // id, name, service, scopes, created_at all preserved; only the
        // secret changes.
        assert_eq!(updated.id, cred.id);
        assert_eq!(updated.name, cred.name);
        assert_eq!(updated.service, cred.service);
        assert_eq!(updated.scopes, cred.scopes);
        assert_eq!(updated.created_at, cred.created_at);
        assert_eq!(updated.secret, "new-secret");

        // And it persists.
        assert_eq!(vault.get(cred.id).unwrap().secret, "new-secret");
    }

    #[test]
    fn update_persists_across_opens() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let cred_id;

        {
            let mut vault = FileVault::open(&config).unwrap();
            let cred = vault.add("test", "svc", "old-secret", vec![]).unwrap();
            cred_id = cred.id;
            vault.update(cred_id, "new-secret").unwrap();
        }

        let vault = FileVault::open(&config).unwrap();
        assert_eq!(vault.get(cred_id).unwrap().secret, "new-secret");
    }

    #[test]
    fn update_does_not_invalidate_existing_tokens() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let cred = vault.add("test", "svc", "old-secret", vec![]).unwrap();
        let token = vault.issue_token(cred.id, "agent-1", vec![], 3600).unwrap();
        vault.update(cred.id, "new-secret").unwrap();

        // Rotation changes the secret, not the credential's identity — a
        // token authorizing access to this credential id stays valid; the
        // next resolution of the secret just returns the new value.
        let validated = vault.validate_token(token.token_id).unwrap();
        assert_eq!(validated.credential_id, cred.id);
    }

    #[test]
    fn update_nonexistent_returns_not_found() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let result = vault.update(Uuid::new_v4(), "secret");
        assert!(matches!(result, Err(VaultError::NotFound(_))));
    }

    #[test]
    fn revoke_nonexistent_returns_not_found() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let result = vault.revoke(Uuid::new_v4());
        assert!(matches!(result, Err(VaultError::NotFound(_))));
    }

    #[test]
    fn duplicate_name_rejected() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        vault.add("dup", "svc", "secret1", vec![]).unwrap();
        let result = vault.add("dup", "svc", "secret2", vec![]);
        assert!(matches!(result, Err(VaultError::DuplicateName(_))));
    }

    #[test]
    fn issue_and_validate_token() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let cred = vault
            .add("test", "svc", "secret", vec!["read".into()])
            .unwrap();
        let token = vault
            .issue_token(cred.id, "agent-1", vec!["read".into()], 3600)
            .unwrap();

        let validated = vault.validate_token(token.token_id).unwrap();
        assert_eq!(validated.agent_id, "agent-1");
        assert_eq!(validated.credential_id, cred.id);
    }

    #[test]
    fn expired_token_rejected() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let cred = vault.add("test", "svc", "secret", vec![]).unwrap();
        // Issue with 0 TTL — immediately expired.
        let token = vault.issue_token(cred.id, "agent-1", vec![], 0).unwrap();

        let result = vault.validate_token(token.token_id);
        assert!(matches!(result, Err(VaultError::TokenExpired(_))));
    }

    #[test]
    fn token_for_nonexistent_credential_fails() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let result = vault.issue_token(Uuid::new_v4(), "agent-1", vec![], 3600);
        assert!(matches!(result, Err(VaultError::NotFound(_))));
    }

    #[test]
    fn vault_persists_across_opens() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);

        {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("persist-test", "svc", "secret", vec![]).unwrap();
        }

        let vault = FileVault::open(&config).unwrap();
        let list = vault.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "persist-test");
    }

    #[test]
    fn vault_file_is_encrypted_at_rest() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);

        let mut vault = FileVault::open(&config).unwrap();
        vault
            .add("test", "svc", "super-secret-value", vec![])
            .unwrap();

        let raw = fs::read(&config.vault_path).unwrap();
        assert!(encryption::looks_like_age_ciphertext(&raw));
        let raw_str = String::from_utf8_lossy(&raw);
        assert!(!raw_str.contains("super-secret-value"));
    }

    #[test]
    fn encrypted_vault_round_trips_across_opens() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);

        {
            let mut vault = FileVault::open(&config).unwrap();
            vault
                .add("test", "svc", "super-secret-value", vec!["read".into()])
                .unwrap();
        }

        let vault = FileVault::open(&config).unwrap();
        let creds = vault.list().unwrap();
        assert_eq!(creds.len(), 1);
        let full = vault.get(creds[0].id).unwrap();
        assert_eq!(full.secret, "super-secret-value");
        assert_eq!(
            *vault.key_custody(),
            KeyCustody::FallbackFile(dir.path().join(encryption::FALLBACK_KEY_FILENAME))
        );
    }

    fn plaintext_vault(config: &CredentialsConfig) -> Vec<u8> {
        // The shape a vault had before encryption at rest existed.
        let planted = VaultData {
            credentials: vec![Credential {
                id: Uuid::new_v4(),
                name: "planted".to_string(),
                service: "svc".to_string(),
                secret: "planted-secret".to_string(),
                scopes: vec![],
                created_at: Utc::now(),
                expires_at: None,
            }],
            tokens: vec![],
        };
        let bytes = serde_json::to_vec_pretty(&planted).unwrap();
        fs::write(&config.vault_path, &bytes).unwrap();
        bytes
    }

    #[test]
    fn plaintext_json_vault_is_refused_with_an_actionable_error_and_left_untouched() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let planted = plaintext_vault(&config);
        let key_path = dir.path().join(encryption::FALLBACK_KEY_FILENAME);

        for _ in 0..2 {
            let err = match FileVault::open(&config) {
                Err(e) => e,
                Ok(_) => panic!("a plaintext vault must never be loaded"),
            };
            assert!(
                matches!(err, VaultError::NotEncrypted { .. }),
                "got {err:?}"
            );
            let msg = err.to_string();
            // What the file is, what was attempted, what to do.
            assert!(
                msg.contains(&config.vault_path.display().to_string()),
                "{msg}"
            );
            assert!(msg.contains("not age-encrypted"), "{msg}");
            assert!(msg.contains("plaintext JSON"), "{msg}");
            assert!(msg.contains("never loads or converts"), "{msg}");
            assert!(msg.contains("left unchanged"), "{msg}");
            assert!(msg.contains("restore"), "{msg}");
            assert!(msg.contains("ta credentials add"), "{msg}");
            // The planted secret is never echoed back.
            assert!(!msg.contains("planted-secret"), "{msg}");
        }

        // Not rewritten, not deleted, and no key was minted for it.
        assert_eq!(fs::read(&config.vault_path).unwrap(), planted);
        assert!(!key_path.exists(), "refusal must not create a key");
    }

    #[test]
    fn plaintext_json_vault_with_leading_whitespace_is_refused() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let mut bytes = b"\n  ".to_vec();
        bytes.extend_from_slice(&plaintext_vault(&config));
        fs::write(&config.vault_path, &bytes).unwrap();
        assert!(matches!(
            FileVault::open(&config),
            Err(VaultError::NotEncrypted { .. })
        ));
        assert_eq!(fs::read(&config.vault_path).unwrap(), bytes);
    }

    #[test]
    fn arbitrary_non_age_bytes_are_refused_and_left_untouched() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let junk = vec![0xa9, 0x1b, 0x00, 0x02, b'x'];
        fs::write(&config.vault_path, &junk).unwrap();
        let err = match FileVault::open(&config) {
            Err(e) => e,
            Ok(_) => panic!("a non-age vault must never be loaded"),
        };
        assert!(
            matches!(err, VaultError::NotEncrypted { .. }),
            "got {err:?}"
        );
        assert!(!err.to_string().contains("plaintext JSON"));
        assert_eq!(fs::read(&config.vault_path).unwrap(), junk);
    }

    #[test]
    fn corrupt_ciphertext_fails_to_decrypt_and_is_left_untouched() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("test", "svc", "secret", vec![]).unwrap();
        }
        // Keep the age header, damage the payload.
        let mut raw = fs::read(&config.vault_path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        let mid = raw.len() - 8;
        raw[mid] ^= 0xff;
        fs::write(&config.vault_path, &raw).unwrap();

        let err = match FileVault::open(&config) {
            Err(e) => e,
            Ok(_) => panic!("corrupt ciphertext must not open"),
        };
        assert!(
            matches!(err, VaultError::DecryptionFailed { .. }),
            "got {err:?}"
        );
        assert_eq!(fs::read(&config.vault_path).unwrap(), raw);
    }

    #[test]
    fn truncated_ciphertext_fails_to_decrypt_and_is_left_untouched() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("test", "svc", "secret", vec![]).unwrap();
        }
        let mut raw = fs::read(&config.vault_path).unwrap();
        raw.truncate(encryption::AGE_MAGIC.len() + 4);
        fs::write(&config.vault_path, &raw).unwrap();
        assert!(matches!(
            FileVault::open(&config),
            Err(VaultError::DecryptionFailed { .. })
        ));
        assert_eq!(fs::read(&config.vault_path).unwrap(), raw);
    }

    #[test]
    fn missing_key_with_existing_encrypted_vault_is_refused_and_no_key_is_created() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);

        {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("test", "svc", "secret", vec![]).unwrap();
        }
        let encrypted_bytes_before = fs::read(&config.vault_path).unwrap();

        // Simulate the key being lost (e.g. the key file deleted, or custody
        // switched while the key stayed in the other store).
        let key_path = dir.path().join(encryption::FALLBACK_KEY_FILENAME);
        assert!(key_path.exists());
        fs::remove_file(&key_path).unwrap();

        // A fresh key could never decrypt the existing ciphertext, and storing
        // one would shadow the real key. Refuse, say what to do, create nothing.
        let err = match FileVault::open(&config) {
            Err(e) => e,
            Ok(_) => panic!("opening an encrypted vault with no key must fail"),
        };
        assert!(matches!(err, VaultError::KeyMissing { .. }), "got {err:?}");
        let msg = err.to_string();
        assert!(msg.contains("already holds encrypted credentials"), "{msg}");
        assert!(msg.contains("No replacement key was created"), "{msg}");
        assert!(msg.contains("ta credentials custody file"), "{msg}");
        assert!(msg.contains(".lost"), "{msg}");
        assert!(!key_path.exists(), "no replacement key may be written");

        // And again: the refusal is stable, not a one-off.
        assert!(matches!(
            FileVault::open(&config),
            Err(VaultError::KeyMissing { .. })
        ));
        assert!(!key_path.exists());

        // The original encrypted vault file must be untouched.
        let encrypted_bytes_after = fs::read(&config.vault_path).unwrap();
        assert_eq!(encrypted_bytes_before, encrypted_bytes_after);
    }

    #[test]
    fn no_vault_yet_creates_a_key_and_vault_with_key_opens() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let key_path = dir.path().join(encryption::FALLBACK_KEY_FILENAME);
        assert!(!config.vault_path.exists() && !key_path.exists());

        // No vault: creating a key is the normal first-use path.
        {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("n", "svc", "s", vec![]).unwrap();
        }
        assert!(key_path.exists(), "first open must create the key");
        let key_before = fs::read(&key_path).unwrap();

        // Vault and key: opens, and does not touch the key.
        let vault = FileVault::open(&config).unwrap();
        assert_eq!(vault.list().unwrap().len(), 1);
        assert_eq!(fs::read(&key_path).unwrap(), key_before);
    }

    #[test]
    fn restoring_the_key_makes_a_refused_vault_open_again() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("n", "svc", "kept", vec![]).unwrap();
        }
        let key_path = dir.path().join(encryption::FALLBACK_KEY_FILENAME);
        let saved_key = fs::read(&key_path).unwrap();
        fs::remove_file(&key_path).unwrap();
        assert!(matches!(
            FileVault::open(&config),
            Err(VaultError::KeyMissing { .. })
        ));
        fs::write(&key_path, saved_key).unwrap();
        let vault = FileVault::open(&config).unwrap();
        let id = vault.list().unwrap()[0].id;
        assert_eq!(vault.get(id).unwrap().secret, "kept");
    }

    #[test]
    fn missing_project_vault_key_in_the_state_dir_is_refused_and_not_recreated() {
        let project = TempDir::new().unwrap();
        let ta = project.path().join(".ta");
        fs::create_dir_all(&ta).unwrap();
        let config = CredentialsConfig {
            vault_path: ta.join("credentials.json"),
            use_keychain: false,
        };
        let key_file = {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("n", "svc", "s", vec![]).unwrap();
            match vault.key_custody() {
                KeyCustody::FallbackFile(p) => p.clone(),
                other => panic!("expected a state-dir key file, got {other:?}"),
            }
        };
        fs::remove_file(&key_file).unwrap();
        assert!(matches!(
            FileVault::open(&config),
            Err(VaultError::KeyMissing { .. })
        ));
        assert!(!key_file.exists(), "no replacement key may be written");
    }

    #[test]
    fn an_empty_vault_file_is_a_fresh_vault_and_is_encrypted_on_first_save() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        fs::write(&config.vault_path, b"").unwrap();
        // No ciphertext to protect and nothing to trust: a zero-byte file is a
        // fresh vault, key included.
        let mut vault = FileVault::open(&config).unwrap();
        assert!(vault.list().unwrap().is_empty());
        assert!(dir.path().join(encryption::FALLBACK_KEY_FILENAME).exists());
        vault.add("n", "svc", "fresh-secret", vec![]).unwrap();
        let raw = fs::read(&config.vault_path).unwrap();
        assert!(encryption::looks_like_age_ciphertext(&raw));
        assert!(!String::from_utf8_lossy(&raw).contains("fresh-secret"));
        let reopened = FileVault::open(&config).unwrap();
        assert_eq!(reopened.list().unwrap().len(), 1);
    }

    #[test]
    fn a_missing_vault_file_creates_a_fresh_encrypted_vault() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        assert!(!config.vault_path.exists());
        let mut vault = FileVault::open(&config).unwrap();
        assert!(vault.list().unwrap().is_empty());
        vault.add("n", "svc", "s", vec![]).unwrap();
        assert!(encryption::looks_like_age_ciphertext(
            &fs::read(&config.vault_path).unwrap()
        ));
    }

    #[test]
    fn corrupt_key_file_produces_actionable_error_not_data_loss() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);

        {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("test", "svc", "secret", vec![]).unwrap();
        }
        let encrypted_bytes_before = fs::read(&config.vault_path).unwrap();

        let key_path = dir.path().join(encryption::FALLBACK_KEY_FILENAME);
        fs::write(&key_path, "not-a-valid-age-identity").unwrap();

        let result = FileVault::open(&config);
        assert!(matches!(result, Err(VaultError::KeyUnreadable { .. })));

        let encrypted_bytes_after = fs::read(&config.vault_path).unwrap();
        assert_eq!(encrypted_bytes_before, encrypted_bytes_after);
    }

    #[test]
    fn project_vault_round_trips_without_a_key_file_in_the_project_tree() {
        let project = TempDir::new().unwrap();
        let ta = project.path().join(".ta");
        fs::create_dir_all(&ta).unwrap();
        let config = CredentialsConfig {
            vault_path: ta.join("credentials.json"),
            use_keychain: false,
        };
        {
            let mut vault = FileVault::open(&config).unwrap();
            vault.add("n", "svc", "tree-secret", vec![]).unwrap();
            match vault.key_custody() {
                KeyCustody::FallbackFile(p) => assert!(!p.starts_with(project.path())),
                other => panic!("expected a state-dir key file, got {other:?}"),
            }
        }
        assert!(!ta.join(encryption::FALLBACK_KEY_FILENAME).exists());
        let vault = FileVault::open(&config).unwrap();
        let id = vault.list().unwrap()[0].id;
        assert_eq!(vault.get(id).unwrap().secret, "tree-secret");
    }

    #[test]
    fn revoke_also_removes_tokens() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();

        let cred = vault.add("test", "svc", "secret", vec![]).unwrap();
        let token = vault.issue_token(cred.id, "agent-1", vec![], 3600).unwrap();
        vault.revoke(cred.id).unwrap();

        let result = vault.validate_token(token.token_id);
        assert!(matches!(result, Err(VaultError::TokenNotFound(_))));
    }

    #[test]
    #[cfg(unix)]
    fn save_replaces_the_vault_file_instead_of_rewriting_it_in_place() {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let mut vault = FileVault::open(&config).unwrap();
        vault.add("first", "svc", "s1", vec![]).unwrap();
        let before = fs::read(&config.vault_path).unwrap();

        // A reader holding the old file must keep seeing the complete old
        // contents while a save is in flight (or interrupted).
        let mut old_handle = fs::File::open(&config.vault_path).unwrap();
        vault.add("second", "svc", "s2", vec![]).unwrap();
        let mut seen = Vec::new();
        old_handle.read_to_end(&mut seen).unwrap();
        assert_eq!(
            seen, before,
            "the previous vault file was modified in place"
        );

        let mode = fs::metadata(&config.vault_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("tmp"))
            .collect();
        assert!(leftovers.is_empty(), "stray temp files: {leftovers:?}");
        let reopened = FileVault::open(&config).unwrap();
        assert_eq!(reopened.list().unwrap().len(), 2);
    }

    #[test]
    fn credential_debug_output_does_not_contain_the_secret() {
        let dir = TempDir::new().unwrap();
        let mut vault = FileVault::open(&test_config(&dir)).unwrap();
        let cred = vault.add("n", "svc", "hunter2-secret", vec![]).unwrap();
        assert!(!format!("{cred:?}").contains("hunter2-secret"));
    }
}
