// fs_mediator.rs — FsMediator: ResourceMediator implementation for filesystem resources.
//
// Wraps the existing StagingWorkspace to implement the ResourceMediator trait.
// This is the first (and built-in) mediator — it handles `fs://` URIs.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use uuid::Uuid;

use crate::error::MediationError;
use crate::mediator::{
    ActionClassification, ApplyResult, MutationPreview, ProposedAction, ResourceMediator,
    StagedMutation,
};

/// Filesystem mediator — stages file writes in a workspace, applies on approval.
///
/// Delegates to `ta-workspace::StagingWorkspace` for the actual staging mechanics.
/// This adapter makes the existing staging system conform to the `ResourceMediator` trait.
pub struct FsMediator {
    /// Root of the staging workspace (where staged files live).
    staging_dir: PathBuf,
    /// Root of the source directory (the real filesystem).
    source_dir: PathBuf,
}

impl FsMediator {
    /// Create a new filesystem mediator.
    ///
    /// - `staging_dir`: where staged files are written before approval
    /// - `source_dir`: the real filesystem root (for generating diffs)
    pub fn new(staging_dir: PathBuf, source_dir: PathBuf) -> Self {
        Self {
            staging_dir,
            source_dir,
        }
    }

    /// Extract the relative path from a `fs://workspace/...` URI.
    fn relative_path(uri: &str) -> Result<&str, MediationError> {
        uri.strip_prefix("fs://workspace/")
            .ok_or_else(|| MediationError::InvalidUri {
                uri: uri.to_string(),
            })
    }

    /// Resolve the URI's relative path under `root`, refusing absolute paths,
    /// `..` components, TA/VCS infrastructure directories and symlinks that
    /// resolve outside `root`.
    fn resolve_under(root: &Path, uri: &str, rel_path: &str) -> Result<PathBuf, MediationError> {
        ta_workspace::path_safety::resolve_for_write(root, rel_path).map_err(|issue| {
            MediationError::PathRejected {
                uri: uri.to_string(),
                reason: issue.describe(),
            }
        })
    }

    /// The staged file a mutation must point at: `staging_ref` is a plain
    /// string on a deserialisable value, so it is checked against the path
    /// `stage` derives from the URI rather than trusted.
    fn checked_staged_path(
        &self,
        staged: &StagedMutation,
        rel_path: &str,
    ) -> Result<PathBuf, MediationError> {
        let uri = &staged.action.target_uri;
        let expected = Self::resolve_under(&self.staging_dir, uri, rel_path)?;
        if Path::new(&staged.staging_ref) != expected {
            return Err(MediationError::StagingRefMismatch {
                uri: uri.clone(),
                staging_ref: staged.staging_ref.clone(),
                expected: expected.to_string_lossy().to_string(),
            });
        }
        Ok(expected)
    }
}

impl ResourceMediator for FsMediator {
    fn scheme(&self) -> &str {
        "fs"
    }

    fn stage(&self, action: ProposedAction) -> Result<StagedMutation, MediationError> {
        let rel_path = Self::relative_path(&action.target_uri)?;
        let staged_path = Self::resolve_under(&self.staging_dir, &action.target_uri, rel_path)?;

        // FsMediator stages whole-file writes only. A missing `content` (or a
        // delete, which this mediator does not implement) must not become an
        // empty file that `apply` would write over the real target.
        if action.verb == "delete" {
            return Err(MediationError::StagingFailed {
                uri: action.target_uri.clone(),
                reason: "FsMediator does not support delete; staging it would write an empty \
                         file over the target. Remove the file outside the mediator"
                    .to_string(),
            });
        }
        let content = action
            .parameters
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| MediationError::StagingFailed {
                uri: action.target_uri.clone(),
                reason: "parameter 'content' must be present and a string; pass the full new \
                         file content (an empty string stages an empty file)"
                    .to_string(),
            })?;

        // Write to staging directory.
        if let Some(parent) = staged_path.parent() {
            fs::create_dir_all(parent).map_err(|source| MediationError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(&staged_path, content.as_bytes()).map_err(|source| MediationError::Io {
            path: staged_path.clone(),
            source,
        })?;

        Ok(StagedMutation {
            mutation_id: Uuid::new_v4(),
            action,
            staged_at: Utc::now(),
            preview: None,
            staging_ref: staged_path.to_string_lossy().to_string(),
        })
    }

    fn preview(&self, staged: &StagedMutation) -> Result<MutationPreview, MediationError> {
        let rel_path = Self::relative_path(&staged.action.target_uri)?;
        let source_path =
            Self::resolve_under(&self.source_dir, &staged.action.target_uri, rel_path)?;
        let staged_path = self.checked_staged_path(staged, rel_path)?;
        let staged_path = staged_path.as_path();

        let diff = if source_path.exists() && staged_path.exists() {
            let read = |path: &Path| {
                fs::read(path).map_err(|source| MediationError::Io {
                    path: path.to_path_buf(),
                    source,
                })
            };
            let original = read(&source_path)?;
            let modified = read(staged_path)?;
            if original == modified {
                None
            } else {
                Some(format!(
                    "--- a/{}\n+++ b/{}\n(content differs)",
                    rel_path, rel_path
                ))
            }
        } else if staged_path.exists() {
            Some(format!("--- /dev/null\n+++ b/{}\n(new file)", rel_path))
        } else {
            None
        };

        let is_new_file = !source_path.exists();
        let summary = if is_new_file {
            format!("Create new file: {}", rel_path)
        } else {
            format!("Modify file: {}", rel_path)
        };

        Ok(MutationPreview {
            summary,
            diff,
            risk_flags: vec![],
            classification: self.classify(&staged.action),
        })
    }

    fn apply(&self, staged: &StagedMutation) -> Result<ApplyResult, MediationError> {
        let rel_path = Self::relative_path(&staged.action.target_uri)?;
        let staged_path = self.checked_staged_path(staged, rel_path)?;
        let staged_path = staged_path.as_path();
        let target_path =
            Self::resolve_under(&self.source_dir, &staged.action.target_uri, rel_path)?;

        if !staged_path.exists() {
            return Err(MediationError::ApplyFailed {
                uri: staged.action.target_uri.clone(),
                reason: "staged file does not exist".to_string(),
            });
        }

        // Ensure parent directories exist in target.
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent).map_err(|source| MediationError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let content = fs::read(staged_path).map_err(|source| MediationError::Io {
            path: staged_path.to_path_buf(),
            source,
        })?;
        fs::write(&target_path, &content).map_err(|source| MediationError::Io {
            path: target_path,
            source,
        })?;

        Ok(ApplyResult {
            mutation_id: staged.mutation_id,
            success: true,
            message: format!("Applied {} to source", rel_path),
            applied_at: Utc::now(),
        })
    }

    fn rollback(&self, staged: &StagedMutation) -> Result<(), MediationError> {
        let rel_path = Self::relative_path(&staged.action.target_uri)?;
        let staged_path = self.checked_staged_path(staged, rel_path)?;
        let staged_path = staged_path.as_path();
        if staged_path.exists() {
            fs::remove_file(staged_path).map_err(|source| MediationError::Io {
                path: staged_path.to_path_buf(),
                source,
            })?;
        }
        Ok(())
    }

    fn classify(&self, action: &ProposedAction) -> ActionClassification {
        match action.verb.as_str() {
            "read" | "list" | "diff" => ActionClassification::ReadOnly,
            "write" | "write_patch" | "create" | "modify" => ActionClassification::StateChanging,
            "delete" => ActionClassification::StateChanging,
            "apply" | "commit" => ActionClassification::StateChanging,
            _ => ActionClassification::StateChanging,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn setup() -> (FsMediator, PathBuf, PathBuf) {
        let staging = tempdir().unwrap();
        let source = tempdir().unwrap();
        let staging_path = staging.keep();
        let source_path = source.keep();
        let mediator = FsMediator::new(staging_path.clone(), source_path.clone());
        (mediator, staging_path, source_path)
    }

    #[test]
    fn stage_creates_file_in_staging() {
        let (mediator, staging_path, _) = setup();

        let action = ProposedAction::new("fs", "write", "fs://workspace/hello.txt")
            .with_parameters(serde_json::json!({"content": "Hello, world!"}));

        let staged = mediator.stage(action).unwrap();
        assert!(Path::new(&staged.staging_ref).exists());

        let content = fs::read_to_string(staging_path.join("hello.txt")).unwrap();
        assert_eq!(content, "Hello, world!");
    }

    #[test]
    fn stage_creates_nested_directories() {
        let (mediator, staging_path, _) = setup();

        let action = ProposedAction::new("fs", "write", "fs://workspace/src/deep/file.rs")
            .with_parameters(serde_json::json!({"content": "fn main() {}"}));

        mediator.stage(action).unwrap();
        assert!(staging_path.join("src/deep/file.rs").exists());
    }

    #[test]
    fn preview_new_file() {
        let (mediator, _, _) = setup();

        let action = ProposedAction::new("fs", "write", "fs://workspace/new.txt")
            .with_parameters(serde_json::json!({"content": "new content"}));

        let staged = mediator.stage(action).unwrap();
        let preview = mediator.preview(&staged).unwrap();

        assert!(preview.summary.contains("Create new file"));
        assert!(preview.diff.is_some());
        assert!(preview.diff.unwrap().contains("/dev/null"));
    }

    #[test]
    fn preview_modified_file() {
        let (mediator, _, source_path) = setup();

        // Create an existing file in source.
        fs::write(source_path.join("existing.txt"), "original").unwrap();

        let action = ProposedAction::new("fs", "write", "fs://workspace/existing.txt")
            .with_parameters(serde_json::json!({"content": "modified"}));

        let staged = mediator.stage(action).unwrap();
        let preview = mediator.preview(&staged).unwrap();

        assert!(preview.summary.contains("Modify file"));
        assert!(preview.diff.is_some());
    }

    #[test]
    fn apply_copies_to_source() {
        let (mediator, _, source_path) = setup();

        let action = ProposedAction::new("fs", "write", "fs://workspace/applied.txt")
            .with_parameters(serde_json::json!({"content": "applied content"}));

        let staged = mediator.stage(action).unwrap();
        let result = mediator.apply(&staged).unwrap();

        assert!(result.success);
        let content = fs::read_to_string(source_path.join("applied.txt")).unwrap();
        assert_eq!(content, "applied content");
    }

    #[test]
    fn rollback_removes_staged_file() {
        let (mediator, _, _) = setup();

        let action = ProposedAction::new("fs", "write", "fs://workspace/rollback.txt")
            .with_parameters(serde_json::json!({"content": "temporary"}));

        let staged = mediator.stage(action).unwrap();
        assert!(Path::new(&staged.staging_ref).exists());

        mediator.rollback(&staged).unwrap();
        assert!(!Path::new(&staged.staging_ref).exists());
    }

    #[test]
    fn classify_read_actions() {
        let (mediator, _, _) = setup();

        let read = ProposedAction::new("fs", "read", "fs://workspace/file.txt");
        assert_eq!(mediator.classify(&read), ActionClassification::ReadOnly);

        let list = ProposedAction::new("fs", "list", "fs://workspace/");
        assert_eq!(mediator.classify(&list), ActionClassification::ReadOnly);
    }

    #[test]
    fn classify_write_actions() {
        let (mediator, _, _) = setup();

        let write = ProposedAction::new("fs", "write", "fs://workspace/file.txt");
        assert_eq!(
            mediator.classify(&write),
            ActionClassification::StateChanging
        );

        let delete = ProposedAction::new("fs", "delete", "fs://workspace/file.txt");
        assert_eq!(
            mediator.classify(&delete),
            ActionClassification::StateChanging
        );
    }

    #[test]
    fn uri_escaping_the_staging_root_is_rejected_and_writes_nothing() {
        let (mediator, staging_path, source_path) = setup();
        let outer = staging_path.parent().unwrap().to_path_buf();
        let escape_name = format!("escaped-{}.txt", Uuid::new_v4());

        for uri in [
            format!("fs://workspace/../{escape_name}"),
            format!("fs://workspace/a/../../{escape_name}"),
            format!("fs://workspace//{}", outer.join(&escape_name).display()),
            "fs://workspace/.git/hooks/pre-commit".to_string(),
            "fs://workspace/.ta/state.json".to_string(),
        ] {
            let action = ProposedAction::new("fs", "write", &uri)
                .with_parameters(serde_json::json!({"content": "x"}));
            assert!(mediator.stage(action).is_err(), "{uri} must be rejected");
        }
        assert!(!outer.join(&escape_name).exists());
        assert!(!source_path.join(".git").exists());
        assert!(!staging_path.join(".git").exists());
    }

    #[test]
    fn apply_refuses_a_uri_that_escapes_the_source_root() {
        let (mediator, staging_path, source_path) = setup();
        fs::write(staging_path.join("payload.txt"), "payload").unwrap();
        let outer = source_path.parent().unwrap().to_path_buf();
        let escape_name = format!("escaped-{}.txt", Uuid::new_v4());

        let staged = StagedMutation {
            mutation_id: Uuid::new_v4(),
            action: ProposedAction::new("fs", "write", &format!("fs://workspace/../{escape_name}")),
            staged_at: Utc::now(),
            preview: None,
            staging_ref: staging_path
                .join("payload.txt")
                .to_string_lossy()
                .to_string(),
        };
        assert!(mediator.apply(&staged).is_err());
        assert!(!outer.join(&escape_name).exists());
    }

    #[test]
    fn apply_and_rollback_refuse_a_staging_ref_outside_the_staging_dir() {
        let (mediator, _, source_path) = setup();
        let elsewhere = tempdir().unwrap();
        let secret = elsewhere.path().join("secret.txt");
        fs::write(&secret, "private").unwrap();

        let forged = StagedMutation {
            mutation_id: Uuid::new_v4(),
            action: ProposedAction::new("fs", "write", "fs://workspace/copied.txt"),
            staged_at: Utc::now(),
            preview: None,
            staging_ref: secret.to_string_lossy().to_string(),
        };
        assert!(mediator.apply(&forged).is_err());
        assert!(!source_path.join("copied.txt").exists());
        assert!(mediator.rollback(&forged).is_err());
        assert!(secret.exists(), "rollback must not delete outside staging");
    }

    #[test]
    fn stage_requires_content_and_does_not_stage_empty_file_for_delete() {
        let (mediator, staging_path, source_path) = setup();
        fs::write(source_path.join("keep.txt"), "important").unwrap();

        let no_content = ProposedAction::new("fs", "write", "fs://workspace/keep.txt");
        assert!(mediator.stage(no_content).is_err());
        let non_string = ProposedAction::new("fs", "write", "fs://workspace/keep.txt")
            .with_parameters(serde_json::json!({"content": 42}));
        assert!(mediator.stage(non_string).is_err());
        let delete = ProposedAction::new("fs", "delete", "fs://workspace/keep.txt");
        assert!(mediator.stage(delete).is_err());
        assert!(!staging_path.join("keep.txt").exists());

        // An explicitly empty string is still a valid whole-file write.
        let empty = ProposedAction::new("fs", "write", "fs://workspace/empty.txt")
            .with_parameters(serde_json::json!({"content": ""}));
        assert!(mediator.stage(empty).is_ok());
    }

    #[test]
    fn preview_reports_a_change_between_non_utf8_files() {
        let (mediator, staging_path, source_path) = setup();
        fs::write(source_path.join("blob.bin"), [0xff, 0xfe, 0x01]).unwrap();
        fs::write(staging_path.join("blob.bin"), [0xff, 0xfe, 0x02]).unwrap();

        let staged = StagedMutation {
            mutation_id: Uuid::new_v4(),
            action: ProposedAction::new("fs", "write", "fs://workspace/blob.bin"),
            staged_at: Utc::now(),
            preview: None,
            staging_ref: staging_path.join("blob.bin").to_string_lossy().to_string(),
        };
        let preview = mediator.preview(&staged).unwrap();
        assert!(preview.diff.is_some(), "different bytes must show a diff");
    }
    #[test]
    fn invalid_uri_rejected() {
        let (mediator, _, _) = setup();

        let action = ProposedAction::new("fs", "write", "invalid://no/prefix")
            .with_parameters(serde_json::json!({"content": "data"}));

        let result = mediator.stage(action);
        assert!(result.is_err());
    }
}
