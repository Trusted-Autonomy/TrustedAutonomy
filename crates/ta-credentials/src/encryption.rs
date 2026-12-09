// encryption.rs — Encryption-at-rest for FileVault (v0.17.6.2).
//
// `.ta/credentials.json` is encrypted with `age` (X25519 recipient/identity).
// Key custody prefers the OS keychain (macOS Keychain, Windows Credential
// Manager, Secret Service on Linux); when no backend is reachable, the key
// falls back to an owner-only file. For a vault at `<project>/.ta/credentials.json`
// that file lives in the per-user TA state directory (outside every project
// tree, see `state.rs`), NOT next to the vault: a key beside the vault lets
// any agent that can read the project decrypt it. A vault at any other path
// has no project, so its key file stays beside it. Callers are expected to
// surface `KeyCustody::FallbackFile` (weaker than the keychain) and
// `KeyCustody::InProjectFile` (unsafe: readable by agents) in `ta doctor`.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use age::secrecy::ExposeSecret;
use age::x25519::Identity;
use tracing::warn;

use crate::error::VaultError;
use crate::state::{
    self, ControlSecret, CustodyOpts, Posture, ProjectState, SecretOrigin, StateLocator,
};

use crate::keychain::{VAULT_ITEM as KEYRING_USER, VAULT_SERVICE as KEYRING_SERVICE};

/// Filename of the fallback key file, stored next to the vault file itself.
pub const FALLBACK_KEY_FILENAME: &str = "credentials.key";

/// Where the vault's age identity is actually stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCustody {
    /// Stored in the OS-native keychain/credential manager.
    Keychain,
    /// Stored in an owner-only file, used when no keychain backend is
    /// reachable (e.g. headless Linux with no Secret Service daemon). For a
    /// project vault this is a file in the per-user state directory.
    FallbackFile(PathBuf),
    /// Stored in `<project>/.ta/credentials.key`, next to the vault. Any
    /// agent that can read the project can decrypt the vault with it.
    /// `ta doctor --fix` moves it to the state directory.
    InProjectFile(PathBuf),
}

/// Environment variable that opts a process out of OS keychain use entirely.
/// Presence, not value, is what counts (same convention as
/// `CredentialsConfig::for_project`).
pub const NO_KEYCHAIN_ENV: &str = "TA_NO_KEYCHAIN";

/// Environment variable that forces the test-time keychain guard on, for
/// harnesses where the automatic detection in [`keychain_guard_active`]
/// cannot tell the process is a test (for example a custom test runner).
pub const FORBID_KEYCHAIN_ENV: &str = "TA_FORBID_REAL_KEYCHAIN";

/// Whether a path looks like a cargo-built test binary: those live in a
/// `deps` directory (`target/<profile>/deps/<name>-<hash>`). Installed and
/// `cargo run` binaries never do, so production behavior is unchanged.
fn is_cargo_test_binary_path(exe: &Path) -> bool {
    exe.parent()
        .and_then(Path::file_name)
        .map(|n| n == "deps")
        .unwrap_or(false)
}

/// True when the real OS keychain must be unreachable: this crate's own unit
/// tests (`cfg!(test)`), any cargo test binary in a dependent crate (detected
/// by its `deps/` location), or `TA_FORBID_REAL_KEYCHAIN` being set.
pub(crate) fn keychain_guard_active() -> bool {
    cfg!(test)
        || std::env::var_os(FORBID_KEYCHAIN_ENV).is_some()
        || std::env::current_exe()
            .map(|exe| is_cargo_test_binary_path(&exe))
            .unwrap_or(false)
}

/// Build the panic text for a blocked keychain access. Pure so it is directly
/// testable.
fn keychain_guard_message(operation: &str, vault_dir: &Path, test_name: &str, exe: &str) -> String {
    format!(
        "test tried to use the real OS keychain ({operation} for vault at {}). \
         Running in test `{test_name}` (binary {exe}). The real Keychain can \
         block on an interactive prompt and stall the whole test run. Fix: build \
         the vault with a tempfile::tempdir() and `CredentialsConfig {{ use_keychain: false, .. }}` \
         (or pass use_keychain = false to the function under test), or set \
         {NO_KEYCHAIN_ENV}=1. Production behavior is unaffected by this guard.",
        vault_dir.display()
    )
}

/// Panic loudly if the real keychain is about to be touched while tests run.
fn guard_real_keychain(operation: &str, vault_dir: &Path) {
    // An injected backend (a test double) is not the real keychain.
    if !keychain_guard_active() || !crate::keychain::is_real_backend() {
        return;
    }
    let thread = std::thread::current();
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    panic!(
        "{}",
        keychain_guard_message(
            operation,
            vault_dir,
            thread.name().unwrap_or("<unnamed thread>"),
            &exe
        )
    );
}

/// Load the vault's age identity, generating and persisting one on first use.
///
/// When `use_keychain` is true, tries the OS keychain first; on any failure
/// (no backend, locked session, etc.) falls back to a chmod-0600 file at
/// `<vault_dir>/credentials.key` and logs a loud warning so the gap is
/// observable outside of `ta doctor`. When `use_keychain` is false, the
/// keychain is never touched. `TA_NO_KEYCHAIN` and an explicit `file` custody
/// file always win over a `true` argument, so no caller can bypass it by building
/// its own config. Under tests the real keychain is unreachable: see
/// [`guard_real_keychain`].
pub fn load_or_create_identity(
    vault_dir: &Path,
    use_keychain: bool,
) -> Result<(Identity, KeyCustody), VaultError> {
    load_identity(vault_dir, use_keychain, KeyCreation::Allowed)
}

/// Whether a missing vault key may be replaced by a freshly generated one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCreation {
    /// No encrypted vault exists yet, so a new key has nothing to be wrong about.
    Allowed,
    /// An encrypted vault already exists at this path. A new key could never
    /// decrypt it, and storing one would shadow the real key (still in the
    /// other custody store) and make the vault look permanently lost.
    /// [`VaultError::KeyMissing`] is returned instead.
    Forbidden { vault_path: PathBuf },
}

/// [`load_or_create_identity`] with an explicit rule for what to do when no key
/// is found anywhere in the active custody. `FileVault::open` passes
/// [`KeyCreation::Forbidden`] when the vault file already holds ciphertext.
pub fn load_identity(
    vault_dir: &Path,
    use_keychain: bool,
    creation: KeyCreation,
) -> Result<(Identity, KeyCustody), VaultError> {
    let use_keychain = if use_keychain && crate::custody::opted_out_of_keychain() {
        tracing::debug!(
            vault_dir = %vault_dir.display(),
            "file custody is selected ({NO_KEYCHAIN_ENV} or the custody file); not using the OS keychain"
        );
        false
    } else {
        use_keychain
    };
    if use_keychain {
        guard_real_keychain("load_or_create_identity", vault_dir);
        match keyring_load_or_create(creation == KeyCreation::Allowed) {
            Ok(Some(identity)) => return Ok((identity, KeyCustody::Keychain)),
            // Forbidden to create and the keychain holds none: the key may be
            // in the owner-only fallback file, so look there before failing.
            Ok(None) => {}
            Err(reason) if crate::keychain::request_mode() => {
                // The daemon is serving requests: falling back to a fresh
                // file key here would shadow the real key in the keychain.
                return Err(VaultError::Other(format!(
                    "the credential vault key is held by the OS keychain and is not available \
                     while the daemon serves requests: {reason}"
                )));
            }
            Err(reason) => {
                warn!(
                    reason = %reason,
                    "OS keychain unavailable for vault encryption key; falling back to \
                     file-based key custody (chmod 0600). Run `ta doctor` for details."
                );
            }
        }
    }
    if let Some(project_root) = project_root_of(vault_dir) {
        return state_dir_identity(&project_root, use_keychain, &creation);
    }
    let key_path = vault_dir.join(FALLBACK_KEY_FILENAME);
    let identity = file_load_or_create(&key_path, &creation, use_keychain)?;
    Ok((identity, KeyCustody::FallbackFile(key_path)))
}

/// The project a vault directory belongs to: `<project>/.ta` yields
/// `<project>`. Any other directory (a test tempdir, a custom vault path) is
/// not a project vault.
fn project_root_of(vault_dir: &Path) -> Option<PathBuf> {
    if vault_dir.file_name().is_some_and(|n| n == ".ta") {
        vault_dir.parent().map(Path::to_path_buf)
    } else {
        None
    }
}

/// Fallback-file custody for a project vault: the owner-only
/// `secrets/vault-key` in the per-user state directory. Reuses the control
/// secret custody from `state.rs`: a leftover in-tree `credentials.key` is
/// read with a loud warning in the default posture and refused under
/// `strict`; `ta doctor --fix` migrates it with a verified copy.
fn state_dir_identity(
    project_root: &Path,
    keychain_searched: bool,
    creation: &KeyCreation,
) -> Result<(Identity, KeyCustody), VaultError> {
    let locator = StateLocator::from_env().map_err(|e| VaultError::Other(e.to_string()))?;
    let posture = Posture::resolve(&locator);
    state_dir_identity_with(project_root, &locator, posture, keychain_searched, creation)
}

/// [`state_dir_identity`] with the state locator and posture injected.
fn state_dir_identity_with(
    project_root: &Path,
    locator: &StateLocator,
    posture: Posture,
    keychain_searched: bool,
    creation: &KeyCreation,
) -> Result<(Identity, KeyCustody), VaultError> {
    let opts = CustodyOpts {
        use_keychain: false,
        posture,
    };
    let ps =
        ProjectState::open(project_root, locator).map_err(|e| VaultError::Other(e.to_string()))?;
    let found = state::load_secret(&ps, ControlSecret::VaultKey, opts)
        .map_err(|e| VaultError::Other(e.to_string()))?;
    if let Some(found) = found {
        let path = match &found.origin {
            SecretOrigin::StateFile(p) | SecretOrigin::Legacy(p) => p.clone(),
            SecretOrigin::Keychain => ps.secrets_dir().join(ControlSecret::VaultKey.name()),
        };
        let identity =
            Identity::from_str(found.value.trim()).map_err(|e| VaultError::KeyUnreadable {
                path: path.clone(),
                reason: e.to_string(),
            })?;
        let custody = match found.origin {
            SecretOrigin::Legacy(p) => KeyCustody::InProjectFile(p),
            _ => KeyCustody::FallbackFile(path),
        };
        return Ok((identity, custody));
    }
    if let KeyCreation::Forbidden { vault_path } = creation {
        return Err(VaultError::KeyMissing {
            vault_path: vault_path.clone(),
            searched: searched_description(
                keychain_searched,
                &ps.secrets_dir().join(ControlSecret::VaultKey.name()),
            ),
        });
    }
    let identity = Identity::generate();
    let outcome = state::store_secret(
        &ps,
        ControlSecret::VaultKey,
        identity.to_string().expose_secret(),
        opts,
    )
    .map_err(|e| VaultError::Other(e.to_string()))?;
    let path = match outcome.custody {
        crate::human::Custody::File(p) => p,
        crate::human::Custody::Keychain => ps.secrets_dir().join(ControlSecret::VaultKey.name()),
    };
    Ok((identity, KeyCustody::FallbackFile(path)))
}

/// Non-mutating probe of current key custody, for `ta doctor`. Returns `None`
/// when neither a keychain entry nor a fallback file exists yet (no vault
/// key has been created). Skips the keychain when file custody is selected
/// (`TA_NO_KEYCHAIN` or the custody file).
pub fn probe_key_custody(vault_dir: &Path) -> Option<KeyCustody> {
    if !crate::custody::opted_out_of_keychain() {
        guard_real_keychain("probe_key_custody", vault_dir);
        if matches!(
            crate::keychain::get(KEYRING_SERVICE, KEYRING_USER),
            Ok(Some(_))
        ) {
            return Some(KeyCustody::Keychain);
        }
    }
    let key_path = vault_dir.join(FALLBACK_KEY_FILENAME);
    if let Some(project_root) = project_root_of(vault_dir) {
        return probe_project_file_custody(&project_root, &StateLocator::from_env().ok()?);
    }
    if key_path.exists() {
        return Some(KeyCustody::FallbackFile(key_path));
    }
    None
}

fn probe_project_file_custody(project_root: &Path, locator: &StateLocator) -> Option<KeyCustody> {
    let in_tree = project_root.join(".ta").join(FALLBACK_KEY_FILENAME);
    if in_tree.is_file() {
        return Some(KeyCustody::InProjectFile(in_tree));
    }
    if let Ok(Some(ps)) = ProjectState::locate(project_root, locator) {
        let file = ps.secrets_dir().join(ControlSecret::VaultKey.name());
        if file.is_file() {
            return Some(KeyCustody::FallbackFile(file));
        }
    }
    None
}

/// Where the key was looked for, for [`VaultError::KeyMissing`].
fn searched_description(keychain_searched: bool, key_file: &Path) -> String {
    if keychain_searched {
        format!(
            "the OS keychain (service {KEYRING_SERVICE}, item {KEYRING_USER}) or the key file {}",
            key_file.display()
        )
    } else {
        format!(
            "the key file {} (file custody: the OS keychain was not searched)",
            key_file.display()
        )
    }
}

/// `Ok(None)` only when `create` is false and the keychain holds no key.
fn keyring_load_or_create(create: bool) -> Result<Option<Identity>, String> {
    match crate::keychain::get(KEYRING_SERVICE, KEYRING_USER) {
        Ok(Some(secret)) => Identity::from_str(&secret)
            .map(Some)
            .map_err(|e| format!("stored age identity is corrupt: {e}")),
        Ok(None) if !create => Ok(None),
        Ok(None) => {
            let identity = Identity::generate();
            crate::keychain::set(
                KEYRING_SERVICE,
                KEYRING_USER,
                identity.to_string().expose_secret(),
            )
            .map_err(|e| format!("keyring write error: {e}"))?;
            Ok(Some(identity))
        }
        Err(e) => Err(format!("keyring read error: {e}")),
    }
}

fn file_load_or_create(
    key_path: &Path,
    creation: &KeyCreation,
    keychain_searched: bool,
) -> Result<Identity, VaultError> {
    if key_path.exists() {
        let content = fs::read_to_string(key_path)?;
        Identity::from_str(content.trim()).map_err(|e| VaultError::KeyUnreadable {
            path: key_path.to_path_buf(),
            reason: e.to_string(),
        })
    } else if let KeyCreation::Forbidden { vault_path } = creation {
        Err(VaultError::KeyMissing {
            vault_path: vault_path.clone(),
            searched: searched_description(keychain_searched, key_path),
        })
    } else {
        let identity = Identity::generate();
        // Created owner-only (0600, new parents 0700) from the first byte,
        // never written with the umask's mode and tightened afterwards.
        crate::human::write_private(key_path, identity.to_string().expose_secret()).map_err(
            |e| {
                VaultError::Other(format!(
                    "could not store the vault key at {}: {e}. Check that the directory is \
                     writable by this user.",
                    key_path.display()
                ))
            },
        )?;
        Ok(identity)
    }
}

/// Encrypt `plaintext` to the given identity's recipient.
pub fn encrypt(identity: &Identity, plaintext: &[u8]) -> Result<Vec<u8>, VaultError> {
    let recipient = identity.to_public();
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|e| VaultError::EncryptionFailed(e.to_string()))?;

    let mut encrypted = Vec::new();
    let mut writer = encryptor
        .wrap_output(&mut encrypted)
        .map_err(|e| VaultError::EncryptionFailed(e.to_string()))?;
    writer
        .write_all(plaintext)
        .map_err(|e| VaultError::EncryptionFailed(e.to_string()))?;
    writer
        .finish()
        .map_err(|e| VaultError::EncryptionFailed(e.to_string()))?;
    Ok(encrypted)
}

/// Decrypt `ciphertext` (produced by [`encrypt`]) with the given identity.
pub fn decrypt(
    identity: &Identity,
    vault_path: &Path,
    ciphertext: &[u8],
) -> Result<Vec<u8>, VaultError> {
    let fail = |reason: String| VaultError::DecryptionFailed {
        path: vault_path.to_path_buf(),
        reason,
    };

    let decryptor = age::Decryptor::new(ciphertext).map_err(|e| fail(e.to_string()))?;
    let mut reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .map_err(|e| fail(e.to_string()))?;
    let mut decrypted = Vec::new();
    reader
        .read_to_end(&mut decrypted)
        .map_err(|e| fail(e.to_string()))?;
    Ok(decrypted)
}

/// First bytes of every binary age file (what [`encrypt`] writes). A vault that
/// does not start with this is not ciphertext and is never loaded.
pub const AGE_MAGIC: &[u8] = b"age-encryption.org/v1\n";

/// Does this vault file start with the age header? A cheap gate run before any
/// key is touched; the real validation is the decryption itself.
pub fn looks_like_age_ciphertext(bytes: &[u8]) -> bool {
    bytes.starts_with(AGE_MAGIC)
}

/// Describe, without echoing any content, why `bytes` is not an age file. For
/// [`VaultError::NotEncrypted`].
pub fn describe_non_age(bytes: &[u8]) -> String {
    let first = bytes.iter().find(|b| !b.is_ascii_whitespace());
    if first == Some(&b'{') {
        "it starts with `{` and looks like plaintext JSON".to_string()
    } else {
        format!(
            "it is {} bytes that do not start with the age header",
            bytes.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn file_fallback_generates_and_persists_identity() {
        let dir = TempDir::new().unwrap();
        let key_path = dir.path().join(FALLBACK_KEY_FILENAME);

        let identity1 = file_load_or_create(&key_path, &KeyCreation::Allowed, false).unwrap();
        assert!(key_path.exists());
        let identity2 = file_load_or_create(&key_path, &KeyCreation::Allowed, false).unwrap();

        // Same identity round-trips from disk (public keys match).
        assert_eq!(
            identity1.to_public().to_string(),
            identity2.to_public().to_string()
        );
    }

    #[test]
    #[cfg(unix)]
    fn file_fallback_key_is_chmod_0600() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let key_path = dir.path().join(FALLBACK_KEY_FILENAME);
        file_load_or_create(&key_path, &KeyCreation::Allowed, false).unwrap();

        let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn corrupt_fallback_key_produces_actionable_error() {
        let dir = TempDir::new().unwrap();
        let key_path = dir.path().join(FALLBACK_KEY_FILENAME);
        fs::write(&key_path, "not-a-valid-age-identity").unwrap();

        let err = file_load_or_create(&key_path, &KeyCreation::Allowed, false)
            .err()
            .expect("expected an error");
        match err {
            VaultError::KeyUnreadable { path, .. } => assert_eq!(path, key_path),
            other => panic!("expected KeyUnreadable, got {other:?}"),
        }
    }

    #[test]
    fn encrypt_decrypt_round_trips() {
        let identity = Identity::generate();
        let plaintext = b"{\"credentials\":[]}";

        let ciphertext = encrypt(&identity, plaintext).unwrap();
        assert_ne!(ciphertext, plaintext);
        assert!(looks_like_age_ciphertext(&ciphertext));

        let decrypted = decrypt(&identity, Path::new("/tmp/vault.json"), &ciphertext).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn decrypt_with_wrong_identity_produces_actionable_error() {
        let identity = Identity::generate();
        let other = Identity::generate();
        let ciphertext = encrypt(&identity, b"secret-data").unwrap();

        let result = decrypt(&other, Path::new("/tmp/vault.json"), &ciphertext);
        match result {
            Err(VaultError::DecryptionFailed { path, .. }) => {
                assert_eq!(path, Path::new("/tmp/vault.json"))
            }
            other => panic!("expected DecryptionFailed, got {other:?}"),
        }
    }

    #[test]
    fn age_ciphertext_is_recognised_only_by_its_header() {
        let identity = Identity::generate();
        let ciphertext = encrypt(&identity, b"x").unwrap();
        assert!(looks_like_age_ciphertext(&ciphertext));
        assert!(!looks_like_age_ciphertext(b"{\"credentials\":[]}"));
        assert!(!looks_like_age_ciphertext(b"  \n{\"a\":1}"));
        assert!(!looks_like_age_ciphertext(&[0xa9, 0x1b, 0x00, 0x02]));
        assert!(!looks_like_age_ciphertext(b""));
    }

    #[test]
    fn deps_directory_is_a_test_binary() {
        assert!(is_cargo_test_binary_path(Path::new(
            "target/debug/deps/ta_cli-0123abcd"
        )));
        assert!(!is_cargo_test_binary_path(Path::new("target/debug/ta")));
        assert!(!is_cargo_test_binary_path(Path::new("/usr/local/bin/ta")));
        assert!(!is_cargo_test_binary_path(Path::new("ta")));
    }

    #[test]
    fn guard_message_names_the_test_the_path_and_the_fix() {
        let msg = keychain_guard_message(
            "load_or_create_identity",
            Path::new("vault-dir"),
            "commands::run::tests::some_test",
            "target/debug/deps/ta_cli-1",
        );
        assert!(msg.contains("commands::run::tests::some_test"));
        assert!(msg.contains("load_or_create_identity"));
        assert!(msg.contains("vault-dir"));
        assert!(msg.contains("use_keychain: false"));
        assert!(msg.contains(NO_KEYCHAIN_ENV));
        assert!(!msg.contains('\u{2014}'));
    }

    #[test]
    #[should_panic(expected = "test tried to use the real OS keychain")]
    fn real_keychain_is_unreachable_under_cfg_test() {
        // Another test may have a fake keychain backend installed; the guard
        // only fires for the real backend, so serialize and reset first.
        let _g = crate::keychain::testing::LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::keychain::reset();
        let dir = tempfile::tempdir().unwrap();
        // `guard_real_keychain` is exercised directly so this test does not
        // depend on TA_NO_KEYCHAIN, which another test in this crate toggles.
        guard_real_keychain("test", dir.path());
    }

    #[test]
    fn file_custody_never_trips_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        let (_, custody) = load_or_create_identity(dir.path(), false).unwrap();
        assert_eq!(
            custody,
            KeyCustody::FallbackFile(dir.path().join(FALLBACK_KEY_FILENAME))
        );
    }

    // ── Key custody for a project vault (`<project>/.ta/credentials.json`) ──

    fn project_with_ta() -> (TempDir, TempDir, StateLocator) {
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(project.path().join(".ta")).unwrap();
        let state = TempDir::new().unwrap();
        let locator = StateLocator::at(state.path());
        (project, state, locator)
    }

    #[test]
    fn project_vault_key_lives_in_the_state_dir_not_next_to_the_vault() {
        let (project, state, locator) = project_with_ta();
        let (identity, custody) = state_dir_identity_with(
            project.path(),
            &locator,
            Posture::Default,
            false,
            &KeyCreation::Allowed,
        )
        .unwrap();
        let KeyCustody::FallbackFile(path) = custody else {
            panic!("expected a fallback file, got {custody:?}");
        };
        assert!(path.starts_with(state.path()), "{}", path.display());
        assert!(!path.starts_with(project.path()));
        assert!(
            !project.path().join(".ta/credentials.key").exists(),
            "nothing may be written next to the vault"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "the key file must be owner-only");
        }
        // Same identity on the next open.
        let (again, _) = state_dir_identity_with(
            project.path(),
            &locator,
            Posture::Default,
            false,
            &KeyCreation::Allowed,
        )
        .unwrap();
        assert_eq!(
            identity.to_public().to_string(),
            again.to_public().to_string()
        );
    }

    fn plant_legacy_key(project: &Path) -> Identity {
        let identity = Identity::generate();
        fs::write(
            project.join(".ta").join(FALLBACK_KEY_FILENAME),
            identity.to_string().expose_secret(),
        )
        .unwrap();
        identity
    }

    #[test]
    fn default_posture_reads_a_leftover_in_tree_key_and_reports_it_unsafe() {
        let (project, _state, locator) = project_with_ta();
        let legacy = plant_legacy_key(project.path());
        let (identity, custody) = state_dir_identity_with(
            project.path(),
            &locator,
            Posture::Default,
            false,
            &KeyCreation::Allowed,
        )
        .unwrap();
        assert_eq!(
            identity.to_public().to_string(),
            legacy.to_public().to_string(),
            "an existing vault must keep opening until it is migrated"
        );
        assert_eq!(
            custody,
            KeyCustody::InProjectFile(project.path().join(".ta").join(FALLBACK_KEY_FILENAME))
        );
        assert_eq!(
            probe_project_file_custody(project.path(), &locator),
            Some(custody)
        );
    }

    #[test]
    fn strict_posture_refuses_the_key_in_the_project_tree_with_the_fix() {
        let (project, _state, locator) = project_with_ta();
        plant_legacy_key(project.path());
        let err = state_dir_identity_with(
            project.path(),
            &locator,
            Posture::Strict,
            false,
            &KeyCreation::Allowed,
        )
        .err()
        .expect("strict must refuse");
        let msg = err.to_string();
        assert!(msg.contains("credentials.key"), "{msg}");
        assert!(msg.contains("strict"), "{msg}");
        assert!(msg.contains("ta doctor --fix"), "{msg}");
        assert!(
            project.path().join(".ta/credentials.key").exists(),
            "refusing must not delete anything"
        );
    }

    #[test]
    fn migration_verifies_the_copy_then_removes_the_in_tree_key_and_is_idempotent() {
        use crate::state::{migrate_project, MigrationStatus};
        let (project, _state, locator) = project_with_ta();
        let legacy = plant_legacy_key(project.path());
        let ciphertext = encrypt(&legacy, b"{\"credentials\":[]}").unwrap();

        let ps = ProjectState::open(project.path(), &locator).unwrap();
        let report = migrate_project(&ps, CustodyOpts::file_only());
        let item = report
            .items
            .iter()
            .find(|i| i.name == "vault-key")
            .expect("the vault key is part of the migration");
        assert_eq!(item.status, MigrationStatus::Migrated, "{item:?}");
        assert!(
            !project.path().join(".ta/credentials.key").exists(),
            "the old key is removed once the copy is verified"
        );

        // The vault still opens, now with the key from the state directory.
        let (identity, custody) = state_dir_identity_with(
            project.path(),
            &locator,
            Posture::Strict,
            false,
            &KeyCreation::Allowed,
        )
        .unwrap();
        assert!(
            matches!(custody, KeyCustody::FallbackFile(_)),
            "{custody:?}"
        );
        let plain = decrypt(&identity, Path::new("vault"), &ciphertext).unwrap();
        assert_eq!(plain, b"{\"credentials\":[]}");

        // Second run: nothing left to do.
        let again = migrate_project(&ps, CustodyOpts::file_only());
        let item = again.items.iter().find(|i| i.name == "vault-key").unwrap();
        assert_eq!(item.status, MigrationStatus::NothingToMigrate);
    }

    #[test]
    fn migration_keeps_the_in_tree_key_when_the_state_dir_holds_a_different_one() {
        use crate::state::{migrate_project, MigrationStatus};
        let (project, _state, locator) = project_with_ta();
        plant_legacy_key(project.path());
        let ps = ProjectState::open(project.path(), &locator).unwrap();
        state::store_secret(
            &ps,
            ControlSecret::VaultKey,
            Identity::generate().to_string().expose_secret(),
            CustodyOpts::file_only(),
        )
        .unwrap();
        let report = migrate_project(&ps, CustodyOpts::file_only());
        let item = report.items.iter().find(|i| i.name == "vault-key").unwrap();
        assert!(
            matches!(item.status, MigrationStatus::Conflict(_)),
            "{item:?}"
        );
        assert!(project.path().join(".ta/credentials.key").exists());
    }

    #[test]
    fn a_vault_outside_a_dot_ta_directory_keeps_its_key_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(project_root_of(dir.path()).is_none());
        let (_, custody) = load_or_create_identity(dir.path(), false).unwrap();
        assert_eq!(
            custody,
            KeyCustody::FallbackFile(dir.path().join(FALLBACK_KEY_FILENAME))
        );
    }

    #[test]
    #[cfg(unix)]
    fn fallback_key_parent_dirs_created_with_it_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let key_dir = dir.path().join("fresh").join("keys");
        let key_path = key_dir.join(FALLBACK_KEY_FILENAME);
        file_load_or_create(&key_path, &KeyCreation::Allowed, false).unwrap();

        for d in [&key_dir, key_dir.parent().unwrap()] {
            let mode = fs::metadata(d).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{} should be owner-only", d.display());
        }
        let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
