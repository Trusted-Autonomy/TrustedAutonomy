//! Core SourceAdapter trait and result types
//!
//! The `SourceAdapter` trait (formerly `SubmitAdapter`) is the unified abstraction
//! for VCS operations. It combines submit operations (commit, push, open review)
//! with sync operations (fetch upstream, detect conflicts).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use ta_changeset::DraftPackage;
use ta_goal::CommitContext;
use thiserror::Error;

use crate::config::SubmitConfig;
use crate::remote_fetch::{RemoteFetchLimits, RemoteFileFetch};

/// Errors that can occur during source operations
#[derive(Debug, Error)]
pub enum SubmitError {
    #[error("Adapter not configured: {0}")]
    NotConfigured(String),

    #[error("VCS operation failed: {0}")]
    VcsError(String),

    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("Configuration error: {0}")]
    ConfigError(String),

    #[error("Review creation failed: {0}")]
    ReviewError(String),

    #[error("Invalid state: {0}")]
    InvalidState(String),

    #[error("Sync failed: {0}")]
    SyncError(String),

    #[error("Sync conflict: {conflicts} file(s) in conflict")]
    SyncConflict { conflicts: usize },
}

pub type Result<T> = std::result::Result<T, SubmitError>;

/// Result of a commit operation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitResult {
    /// Commit identifier (hash, changelist number, etc.)
    pub commit_id: String,

    /// Human-readable message
    pub message: String,

    /// Adapter-specific metadata
    #[serde(default)]
    pub metadata: HashMap<String, String>,

    /// Gitignored artifacts that were dropped from this commit (v0.13.17.5).
    /// Known-safe paths (.mcp.json, *.local.toml, .ta/ runtime files) are
    /// dropped silently; unexpected-ignored paths trigger a warning.
    #[serde(default)]
    pub ignored_artifacts: Vec<ta_changeset::IgnoredArtifact>,
}

/// Result of a push operation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushResult {
    /// Remote reference (branch name, changelist URL, etc.)
    pub remote_ref: String,

    /// Human-readable message
    pub message: String,

    /// Adapter-specific metadata
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

/// Result of opening a review request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewResult {
    /// Review URL (GitHub PR, Perforce review, etc.)
    pub review_url: String,

    /// Review identifier
    pub review_id: String,

    /// Human-readable message
    pub message: String,

    /// Adapter-specific metadata
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

/// Result of a sync operation — pulling upstream changes into the local workspace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResult {
    /// Whether upstream had new changes that were incorporated.
    pub updated: bool,

    /// Files with merge conflicts (empty if none).
    pub conflicts: Vec<String>,

    /// Number of new upstream commits incorporated.
    pub new_commits: u32,

    /// Human-readable summary of what happened.
    pub message: String,

    /// Adapter-specific metadata.
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

impl SyncResult {
    /// Whether the sync completed without conflicts.
    pub fn is_clean(&self) -> bool {
        self.conflicts.is_empty()
    }
}

/// Opaque saved VCS state for save/restore around apply operations.
///
/// Each adapter stores its own state (e.g., Git saves the current branch name,
/// Perforce saves the current changelist). The state is passed back to
/// `restore_state()` after the apply operation completes.
pub struct SavedVcsState {
    /// Adapter name that created this state (for safety checks).
    pub adapter: String,
    /// Opaque state data — only the creating adapter knows how to interpret this.
    pub data: Box<dyn std::any::Any + Send>,
}

/// Pluggable adapter for source control operations (submit + sync).
///
/// The staging->review->apply loop is VCS-agnostic. This trait allows
/// different implementations for Git, Perforce, SVN, or custom workflows.
///
/// Renamed from `SubmitAdapter` in v0.11.1 to reflect the unified scope
/// (submit + sync). The old name is available as a type alias.
pub trait SourceAdapter: Send + Sync {
    /// Create a working branch/changelist/workspace for this goal
    ///
    /// For Git: creates a feature branch
    /// For Perforce: creates a changelist
    /// For "none": no-op
    fn prepare(&self, ctx: &CommitContext, config: &SubmitConfig) -> Result<()>;

    /// Commit the approved changes from staging
    ///
    /// For Git: `git add` + `git commit`
    /// For Perforce: shelve files
    /// For "none": no-op
    fn commit(&self, ctx: &CommitContext, pr: &DraftPackage, message: &str)
        -> Result<CommitResult>;

    /// Push the committed changes
    ///
    /// For Git: `git push`
    /// For Perforce: submit changelist
    /// For "none": no-op
    fn push(&self, ctx: &CommitContext) -> Result<PushResult>;

    /// Open a review request
    ///
    /// For Git: create GitHub/GitLab PR via API or `gh pr create`
    /// For Perforce: create Swarm review
    /// For "none": no-op
    fn open_review(&self, ctx: &CommitContext, pr: &DraftPackage) -> Result<ReviewResult>;

    /// Sync the local workspace with upstream changes.
    ///
    /// For Git: `git fetch` + merge/rebase/ff per `source.git.sync_strategy`
    /// For SVN: `svn update`
    /// For Perforce: `p4 sync`
    /// For "none": no-op (always returns updated=false)
    ///
    /// Returns a `SyncResult` describing what happened. If conflicts are
    /// detected, `SyncResult.conflicts` is non-empty but the method still
    /// returns `Ok` — the caller decides how to handle conflicts. Only
    /// returns `Err` for infrastructure failures (network, permissions).
    fn sync_upstream(&self) -> Result<SyncResult> {
        Ok(SyncResult {
            updated: false,
            conflicts: vec![],
            new_commits: 0,
            message: "No sync operation (default implementation)".to_string(),
            metadata: HashMap::new(),
        })
    }

    /// Adapter display name (for CLI output)
    fn name(&self) -> &str;

    /// Patterns to exclude from staging copy (VCS metadata dirs, etc.)
    ///
    /// Returns patterns in .taignore format: "dirname/", "*.ext", "name".
    /// These are merged with user .taignore patterns and built-in defaults
    /// during overlay workspace creation and diffing.
    fn exclude_patterns(&self) -> Vec<String> {
        vec![]
    }

    /// Return the diff of the most recent commit as a UTF-8 string.
    ///
    /// Git: `git diff HEAD^..HEAD` — the full unified diff of HEAD vs its parent.
    /// Perforce: `p4 describe -du <changelist>` — returns `None` when no CL ID is available.
    /// SVN: `svn diff -c HEAD` — returns `None` on error.
    /// External: calls the plugin's `commit_diff` hook when declared; `None` otherwise.
    /// None adapter: always `None` (no VCS).
    ///
    /// Used by the post-commit secret scanner in `draft.rs`. A `None` return means
    /// no diff is available and the scan is silently skipped.
    fn commit_diff(&self) -> Option<String> {
        None
    }

    /// Save working state before apply operations.
    ///
    /// Git: saves the current branch name so it can be restored after commit.
    /// Perforce: saves the current changelist context.
    /// Default: no-op (returns None).
    fn save_state(&self) -> Result<Option<SavedVcsState>> {
        Ok(None)
    }

    /// Restore working state after apply operations.
    ///
    /// Git: switches back to the original branch.
    /// Perforce: reverts to saved client state.
    /// Default: no-op.
    fn restore_state(&self, _state: Option<SavedVcsState>) -> Result<()> {
        Ok(())
    }

    /// Get the current branch or workspace name.
    ///
    /// Git: current branch name (e.g., "main", "feature/abc-def")
    /// SVN: working copy URL path
    /// Perforce: current client/workspace name
    /// Default: "unknown"
    fn current_branch(&self) -> Result<String> {
        Ok("unknown".to_string())
    }

    /// Get the current revision identifier for the working directory.
    ///
    /// Git: short commit hash (e.g., "abc1234")
    /// SVN: revision number (e.g., "r1234")
    /// Perforce: changelist number (e.g., "@1234")
    /// Default: "unknown"
    fn revision_id(&self) -> Result<String> {
        Ok("unknown".to_string())
    }

    /// Check the status of a review/PR by its review ID (e.g., PR number).
    ///
    /// Git: uses `gh pr view --json state` to check PR status.
    /// Returns the current state as a string: "open", "merged", "closed".
    /// Default: returns None (not supported).
    fn check_review(&self, _review_id: &str) -> Result<Option<ReviewStatus>> {
        Ok(None)
    }

    /// Bring an open review's branch up to date with its target when the host
    /// says it is `BEHIND`.
    ///
    /// Auto-merge only merges a review that is up to date, so when the target
    /// branch moves after the review is opened the review stalls until someone
    /// updates the branch. Git: `gh pr view --json mergeStateStatus`, then
    /// `gh pr update-branch` when it is `BEHIND`.
    /// Default: `Unsupported`.
    fn update_review_branch_if_behind(&self, _review_id: &str) -> Result<ReviewBranchUpdate> {
        Ok(ReviewBranchUpdate::Unsupported)
    }

    /// Every review/PR whose head is the branch `branch`, in any state.
    ///
    /// Branch cleanup asks this instead of `git branch -d` / `git cherry`, because a squash
    /// merge rewrites patch ids and makes a finished branch look unmerged.
    /// `Ok(None)` means the adapter cannot say (so the answer is "unknown", never "no PR");
    /// `Ok(Some(vec![]))` means it looked and found no review for the branch.
    /// Default: returns None (not supported).
    fn reviews_for_branch(&self, _branch: &str) -> Result<Option<Vec<BranchReviewInfo>>> {
        Ok(None)
    }

    /// Head branch names of reviews that were closed without merging.
    /// Default: returns None (not supported).
    fn closed_unmerged_branches(&self) -> Result<Option<Vec<String>>> {
        Ok(None)
    }

    /// Merge a review/PR into the target branch and sync the local workspace.
    ///
    /// Git: calls `gh pr merge` to merge the PR immediately.
    /// Perforce: calls `p4 submit -c <CL>` to submit the shelved changelist.
    /// SVN: no-op (SVN commits directly; no separate merge step).
    /// Default: no-op, returns a guidance message telling the user what to do.
    ///
    /// Returns a `MergeResult` describing what happened. `merged = true` means
    /// the merge was completed immediately; `merged = false` means auto-merge is
    /// pending (CI must pass first).
    fn merge_review(&self, _review_id: &str) -> Result<MergeResult> {
        Ok(MergeResult {
            merged: false,
            merge_commit: None,
            message: "This adapter does not support automatic merging. \
                      Merge the PR manually in your VCS platform, then run `ta sync`."
                .to_string(),
            metadata: HashMap::new(),
        })
    }

    /// Fetch per-check failure detail for a review, if the adapter's platform
    /// exposes it (v0.17.7.2). `check_review()` only reports an opaque
    /// `checks_passing: Option<bool>` — this method fills in *what* failed so
    /// a `CiFailureTrigger`/`CorrectiveGoalAction` can diagnose without any
    /// Git-specific code outside this adapter (constitution §16.4).
    ///
    /// Git: shells `gh run view --log-failed` for the PR's failing checks.
    /// Perforce/SVN/"none": no CI concept — default applies unchanged.
    ///
    /// Default: empty vec. Not an error — a platform lacking this concept
    /// (e.g. Perforce has no "CI check") is compliant, not a gap. Callers
    /// must degrade gracefully (e.g. "investigate manually") on an empty
    /// result rather than treating it as a failure to fetch.
    fn check_failures(&self, _review_id: &str) -> Result<Vec<CheckFailure>> {
        Ok(vec![])
    }

    /// Auto-detect whether this adapter applies to the given project root.
    ///
    /// Git: checks for .git/ directory
    /// SVN: checks for .svn/ directory
    /// Perforce: checks for P4CONFIG env var or .p4config
    fn detect(project_root: &Path) -> bool
    where
        Self: Sized,
    {
        let _ = project_root;
        false
    }

    /// Protected submit targets for this adapter (§15 VCS Submit Invariant).
    ///
    /// Returns the list of refs/branches/paths that agents must never commit
    /// directly to. `prepare()` must create an isolation mechanism (feature
    /// branch, shelved CL, etc.) before `verify_not_on_protected_target()` is
    /// called.
    ///
    /// Default: empty list (no protected targets — applies to adapters that
    /// handle isolation entirely through their `prepare()` implementation).
    fn protected_submit_targets(&self) -> Vec<String> {
        vec![]
    }

    /// Assert the post-`prepare()` invariant: the adapter must not be
    /// positioned to commit directly to a protected target (§15).
    ///
    /// Called immediately after `prepare()` succeeds, before any commit or
    /// push. Hard failure aborts the apply workflow.
    ///
    /// Default implementation: if `protected_submit_targets()` returns a
    /// non-empty list, subclasses should override this to check the current
    /// position. The base implementation is a no-op (safe for adapters whose
    /// `prepare()` guarantees isolation without needing an extra check).
    fn verify_not_on_protected_target(&self) -> Result<()> {
        Ok(())
    }

    /// Produce environment variables to inject into the agent process so it
    /// operates on the staging directory instead of the developer's real VCS
    /// workspace (v0.13.17.3).
    ///
    /// Called by `ta run` before spawning the agent. The returned vars are
    /// merged into the agent's process environment.
    ///
    /// Default: no-op (returns empty map). VCS adapters that support isolation
    /// should override this method.
    fn stage_env(
        &self,
        _staging_dir: &Path,
        _config: &crate::config::VcsAgentConfig,
    ) -> Result<HashMap<String, String>> {
        Ok(HashMap::new())
    }

    /// Check if the working directory has uncommitted changes.
    /// Default: false (no-op for non-VCS adapters).
    fn is_dirty(&self) -> Result<bool> {
        Ok(false)
    }

    /// List all tracked files in the working directory.
    /// Default: empty (no-op for non-VCS adapters).
    fn list_tracked_files(&self) -> Result<Vec<std::path::PathBuf>> {
        Ok(vec![])
    }

    /// Get the current HEAD commit SHA.
    /// Default: None (no-op for non-VCS adapters).
    fn head_sha(&self) -> Option<String> {
        None
    }

    /// Get commits since a ref (e.g., a tag). Empty string means all commits.
    /// Default: empty (no-op for non-VCS adapters).
    fn log_since(&self, ref_: &str) -> Result<Vec<CommitSummary>> {
        let _ = ref_;
        Ok(vec![])
    }

    /// Checkout a branch. Non-fatal: returns Ok(()) even if branch doesn't exist.
    /// Default: no-op.
    fn checkout_branch(&self, branch: &str) -> Result<()> {
        let _ = branch;
        Ok(())
    }

    /// Create a VCS tag. Git: `git tag -a <tag> -m <message>`.
    /// Default: no-op.
    fn create_tag(&self, tag: &str, message: &str) -> Result<()> {
        let _ = (tag, message);
        Ok(())
    }

    /// Check whether a tag already exists.
    /// Default: false.
    fn tag_exists(&self, tag: &str) -> Result<bool> {
        let _ = tag;
        Ok(false)
    }

    /// Push a tag to the remote.
    /// Default: no-op.
    fn push_tag(&self, tag: &str) -> Result<()> {
        let _ = tag;
        Ok(())
    }

    /// Read a file's content at HEAD revision.
    ///
    /// Git: equivalent to `git show HEAD:<rel_path>` — returns None if not found.
    /// SVN: `svn cat -r HEAD <rel_path>` — returns None on error.
    /// Perforce: `p4 print -q <path>` at head rev — returns None on error.
    /// Default: None (not supported).
    fn file_at_head(&self, _repo_root: &Path, _rel_path: &str) -> Option<Vec<u8>> {
        None
    }

    /// Get the current HEAD revision identifier — the baseline a caller stores
    /// and later passes as `since_rev` to [`SourceAdapter::changed_paths_since`]
    /// / [`SourceAdapter::diff_since`].
    ///
    /// Git: abbreviated commit SHA of `HEAD` (7+ chars, extended by git when
    /// needed to stay unambiguous).
    /// SVN: the working copy's revision number as a bare string (e.g., "1234").
    /// External plugin: the plugin's `revision_id` result, only when the plugin
    ///   declares `"changed_paths_since"` or `"diff_since"`.
    /// Perforce: None (history queries are unsupported there).
    /// Default: None.
    fn head_rev_id(&self, _repo_root: &Path) -> Option<String> {
        None
    }

    /// Project-relative paths changed after `since_rev` (exclusive) up to the
    /// current head revision (inclusive).
    ///
    /// `since_rev` is a baseline the caller stored earlier from
    /// [`SourceAdapter::head_rev_id`]; the returned paths are relative to
    /// `project_root`, use `/` separators, and include deletions (a path that
    /// no longer exists on disk is still reported). To avoid missing changes,
    /// record the new baseline with `head_rev_id` *before* calling this and
    /// store it only after the paths were processed (a change landing in
    /// between is then reported again, never lost).
    ///
    /// Returns `Ok(None)` when this VCS cannot answer the question (the
    /// default — external plugins and unknown adapters keep working), so the
    /// caller can choose a different detection strategy. `Err` means the VCS
    /// supports the query but it failed (unknown revision, tool missing,
    /// timeout, ...).
    ///
    /// Revision meaning per adapter:
    /// - Git: `since_rev` is any revision `git` resolves (the value from
    ///   `head_rev_id` is an abbreviated commit SHA); the range is
    ///   `since_rev..HEAD` as a tree diff (renames reported as delete + add).
    /// - SVN: `since_rev` is the working-copy revision number from
    ///   `head_rev_id` (a leading `r` is accepted); the range is
    ///   `since_rev` to the working copy's current revision (run `svn update`
    ///   to advance it). Deleted directories may appear as entries.
    /// - Perforce: unsupported (`Ok(None)`): a changelist's files are depot
    ///   paths that can only be mapped to project-relative paths through the
    ///   client workspace view, which this adapter cannot assume.
    /// - None: `Ok(None)`.
    /// - External plugin: calls the plugin's `changed_paths_since` method when
    ///   the `"changed_paths_since"` capability is declared, else `Ok(None)`.
    fn changed_paths_since(
        &self,
        _project_root: &Path,
        _since_rev: &str,
    ) -> Result<Option<Vec<String>>> {
        Ok(None)
    }

    /// Zero-context unified diff of one project-relative path between
    /// `since_rev` (exclusive) and the current head revision (inclusive).
    ///
    /// `since_rev` has the same meaning as in
    /// [`SourceAdapter::changed_paths_since`]. The diff is plain text (no
    /// color, no external diff tool, no rename detection) and is empty when
    /// the path did not change in the range. The VCS tool runs without a
    /// shell and is killed when `timeout` elapses (that is an `Err`, so a
    /// caller can treat "could not tell" differently from "no change").
    /// Output that is not valid UTF-8 is an `Err` for the same reason.
    ///
    /// Returns `Ok(None)` when this VCS cannot answer (the default). Git
    /// clears the repo-selecting environment (`GIT_DIR`, `GIT_WORK_TREE`,
    /// `GIT_INDEX_FILE`, `GIT_COMMON_DIR`) so the diff is taken from
    /// `project_root`'s own repository. SVN requires `rel_path` to exist in
    /// the working copy. Perforce and None are `Ok(None)`; external plugins
    /// use the `"diff_since"` capability.
    fn diff_since(
        &self,
        _project_root: &Path,
        _since_rev: &str,
        _rel_path: &str,
        _timeout: std::time::Duration,
    ) -> Result<Option<String>> {
        Ok(None)
    }

    /// Check whether a `.ta/`-relative path is excluded by this project's VCS ignore rules.
    ///
    /// Returns `Ok(true)` if the VCS is configured to ignore the path (safe — will not
    /// be committed accidentally), `Ok(false)` if it is not (warrants a `ta setup vcs` nudge),
    /// or `Err` if the VCS check itself could not be performed.
    ///
    /// The default returns `Ok(false)` — conservative, so the doctor check surfaces the gap.
    ///
    /// Called by `ta doctor` and `ta plan shared` for all VCS types without
    /// needing VCS-specific branches in the caller.
    ///
    /// Git: `git check-ignore -q .ta/<path>`
    /// Perforce: `p4 ignores -i .ta/<path>` (requires `P4IGNORE` to be set)
    /// SVN: `svn status --no-ignore .ta/<path>` (checks for `I` status)
    /// None: always `Ok(true)` — no VCS, nothing will be committed
    /// External plugin: calls the plugin's `is_path_ignored` method when the
    ///   `"is_path_ignored"` capability is declared; falls back to `Ok(false)`.
    fn is_path_ignored(&self, _project_root: &Path, _ta_rel_path: &str) -> Result<bool> {
        Ok(false)
    }

    /// Read one file from a *remote* repository named by `remote`, using the
    /// developer's own VCS credentials (git credential helper / ssh agent, a
    /// Perforce ticket, Subversion's credential cache): used by `ta link` to
    /// read a linked project's `.ta/project-manifest.md`.
    ///
    /// `remote` comes from `.ta/links.toml`, i.e. project content, so every
    /// implementation must validate it (see [`crate::remote_fetch`]) and run
    /// its tool without a shell, prompts or hooks, bounded by `limits`.
    /// `rel_path` is relative to the remote's root, without `..`.
    ///
    /// Git: `https://…`, `ssh://…`, `git@host:owner/repo`, or `owner/repo` on
    ///   the project's own git host; shallow blob-less clone, one blob read.
    /// Perforce: a depot path `//depot/project`, read with `p4 print -q`.
    /// SVN: `https://…` or `svn+ssh://…`, read with `svn cat`.
    /// External plugin: the `fetch_remote_file` method, when declared.
    ///
    /// Default: [`RemoteFileFetch::Unsupported`], so adapters and plugins that
    /// do not implement it keep working.
    fn fetch_remote_file(
        &self,
        _remote: &str,
        _rel_path: &str,
        _limits: &RemoteFetchLimits,
    ) -> Result<RemoteFileFetch> {
        Ok(RemoteFileFetch::Unsupported)
    }
}

/// Result of merging a review (PR, shelved CL, etc.) into the target branch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeResult {
    /// Whether the merge was completed (false = pending CI, auto-merge enabled).
    pub merged: bool,
    /// Merge commit SHA or changelist number (if available).
    pub merge_commit: Option<String>,
    /// Human-readable message about what happened.
    pub message: String,
    /// Adapter-specific metadata.
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

/// Status of a VCS review/PR (v0.11.2.3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewStatus {
    /// Current state: "open", "merged", "closed", "draft".
    pub state: String,
    /// Whether CI checks are passing.
    pub checks_passing: Option<bool>,
}

/// What `SourceAdapter::update_review_branch_if_behind` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewBranchUpdate {
    /// The adapter cannot say or cannot update (no `gh`, not a git review).
    Unsupported,
    /// The review is open and not behind its target; nothing to do. Carries the
    /// merge state the host reported (e.g. "CLEAN", "BLOCKED").
    NotBehind(String),
    /// The review was behind its target and its branch was brought up to date.
    Updated,
    /// The review was behind but the update failed; carries the reason.
    Failed(String),
}

/// One review/PR opened from a branch, as reported by `SourceAdapter::reviews_for_branch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchReviewInfo {
    /// Review identifier (e.g. the PR number).
    pub review_id: String,
    /// "open", "merged" or "closed".
    pub state: String,
    /// Commit the review's branch pointed at when the review ended or was last seen.
    pub head_sha: Option<String>,
}

/// Commit summary for log_since results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitSummary {
    pub sha: String,
    pub subject: String,
}

/// One failing check on a review, returned by `SourceAdapter::check_failures()`
/// (v0.17.7.2). `log_excerpt` is adapter-specific: a truncated tail of the
/// real failure log where available, or a hint for how to fetch it manually.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFailure {
    /// Name of the failing check (e.g. a GitHub Actions job name).
    pub check_name: String,
    /// Excerpt of the failure log, or guidance for fetching it manually.
    pub log_excerpt: String,
}

/// Backward-compatible alias: `SubmitAdapter` is the old name for `SourceAdapter`.
///
/// Deprecated in v0.11.1. Use `SourceAdapter` instead.
pub use SourceAdapter as SubmitAdapter;

#[cfg(test)]
mod tests {
    use super::*;

    struct MockAdapter;
    impl SourceAdapter for MockAdapter {
        fn prepare(&self, _: &CommitContext, _: &SubmitConfig) -> Result<()> {
            Ok(())
        }
        fn commit(&self, _: &CommitContext, _: &DraftPackage, _: &str) -> Result<CommitResult> {
            unimplemented!()
        }
        fn push(&self, _: &CommitContext) -> Result<PushResult> {
            unimplemented!()
        }
        fn open_review(&self, _: &CommitContext, _: &DraftPackage) -> Result<ReviewResult> {
            unimplemented!()
        }
        fn name(&self) -> &str {
            "mock"
        }
    }

    #[test]
    fn default_protected_targets_empty() {
        let adapter = MockAdapter;
        assert!(adapter.protected_submit_targets().is_empty());
    }

    #[test]
    fn default_verify_not_on_protected_target_ok() {
        let adapter = MockAdapter;
        assert!(adapter.verify_not_on_protected_target().is_ok());
    }

    #[test]
    fn sync_result_is_clean_when_no_conflicts() {
        let result = SyncResult {
            updated: true,
            conflicts: vec![],
            new_commits: 3,
            message: "ok".to_string(),
            metadata: HashMap::new(),
        };
        assert!(result.is_clean());
    }

    #[test]
    fn sync_result_is_not_clean_with_conflicts() {
        let result = SyncResult {
            updated: true,
            conflicts: vec!["src/main.rs".to_string()],
            new_commits: 3,
            message: "conflict".to_string(),
            metadata: HashMap::new(),
        };
        assert!(!result.is_clean());
    }

    #[test]
    fn sync_result_serialization_roundtrip() {
        let result = SyncResult {
            updated: true,
            conflicts: vec!["a.rs".to_string()],
            new_commits: 5,
            message: "synced".to_string(),
            metadata: [("branch".to_string(), "main".to_string())]
                .into_iter()
                .collect(),
        };
        let json = serde_json::to_string(&result).unwrap();
        let restored: SyncResult = serde_json::from_str(&json).unwrap();
        assert!(restored.updated);
        assert_eq!(restored.conflicts, vec!["a.rs"]);
        assert_eq!(restored.new_commits, 5);
    }

    #[test]
    fn commit_diff_default_returns_none() {
        let adapter = MockAdapter;
        assert_eq!(adapter.commit_diff(), None);
    }

    #[test]
    fn check_failures_default_returns_empty_vec() {
        let adapter = MockAdapter;
        assert_eq!(adapter.check_failures("123").unwrap(), Vec::new());
    }

    #[test]
    fn fetch_remote_file_defaults_to_unsupported() {
        let adapter = MockAdapter;
        let got = adapter
            .fetch_remote_file(
                "https://git.example.com/o/r.git",
                ".ta/project-manifest.md",
                &RemoteFetchLimits::default(),
            )
            .unwrap();
        assert_eq!(got, RemoteFileFetch::Unsupported);
    }

    #[test]
    fn history_queries_default_to_unsupported() {
        let adapter = MockAdapter;
        let root = Path::new(".");
        assert_eq!(adapter.head_rev_id(root), None);
        assert_eq!(adapter.changed_paths_since(root, "abc").unwrap(), None);
        assert_eq!(
            adapter
                .diff_since(root, "abc", "a.txt", std::time::Duration::from_secs(1))
                .unwrap(),
            None
        );
    }
}
