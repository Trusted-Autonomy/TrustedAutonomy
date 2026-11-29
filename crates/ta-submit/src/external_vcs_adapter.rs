//! External VCS adapter — SourceAdapter implementation over JSON-over-stdio.
//!
//! Wraps an external VCS plugin process and implements the `SourceAdapter`
//! trait by translating every method call into a single JSON-over-stdio
//! request/response exchange.
//!
//! ## Lifecycle
//!
//! For each method call, `ExternalVcsAdapter`:
//!
//! 1. Spawns the plugin process (fresh per call — plugins are stateless).
//! 2. Sends a `VcsPluginRequest` JSON line to the process's stdin.
//! 3. Reads the `VcsPluginResponse` JSON line from stdout.
//! 4. Waits for the process to exit.
//! 5. Returns the parsed result or a `SubmitError` on failure.
//!
//! ## Handshake
//!
//! The first call in `ExternalVcsAdapter::new()` performs a `handshake` to
//! validate protocol compatibility. An incompatible protocol version causes
//! construction to fail with `SubmitError::ConfigError`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ta_changeset::DraftPackage;
use ta_goal::CommitContext;

use crate::adapter::{
    CommitResult, MergeResult, PushResult, Result, ReviewResult, ReviewStatus, SavedVcsState,
    SourceAdapter, SubmitError, SyncResult,
};
use crate::config::SubmitConfig;
use crate::remote_fetch::{RemoteFetchLimits, RemoteFileFetch};
use crate::vcs_plugin_manifest::VcsPluginManifest;
use crate::vcs_plugin_protocol::{
    ChangedPathsSinceParams, ChangedPathsSinceResult, CheckReviewParams, CheckReviewResult,
    CommitParams, CommitResult as PluginCommitResult, DetectParams, DetectResult, DiffSinceParams,
    DiffSinceResult, ExcludePatternsResult, FetchRemoteFileParams, FetchRemoteFileResult,
    HandshakeParams, HandshakeResult, IsPathIgnoredParams, IsPathIgnoredResult, MergeReviewParams,
    MergeReviewResult, OpenReviewParams, OpenReviewResult, PrepareParams, ProtectedTargetsResult,
    PushParams, PushResult as PluginPushResult, RestoreStateParams, SaveStateResult,
    SyncUpstreamResult, VcsPluginRequest, VcsPluginResponse, PROTOCOL_VERSION,
};

/// In-process representation of saved state from an external plugin.
struct ExternalSavedState {
    /// Raw JSON blob returned by the plugin's `save_state` response.
    state_json: serde_json::Value,
}

/// SourceAdapter that delegates all operations to an external plugin process.
#[derive(Debug)]
pub struct ExternalVcsAdapter {
    /// Plugin command to spawn (first word) and any pre-configured args.
    command: String,
    args: Vec<String>,
    /// Working directory for plugin invocations.
    work_dir: PathBuf,
    /// Plugin's self-reported adapter name (from handshake).
    adapter_name: String,
    /// Plugin version (from handshake; retained for diagnostics/logging).
    plugin_version: String,
    /// Per-call process timeout.
    timeout: Duration,
    /// Capabilities reported by the plugin at handshake time.
    capabilities: Vec<String>,
    /// Static environment variables from the manifest's [staging_env] section (v0.13.17.3).
    staging_env: std::collections::HashMap<String, String>,
}

impl ExternalVcsAdapter {
    /// Create a new adapter and perform the initial handshake.
    ///
    /// Returns `SubmitError::ConfigError` if the plugin is not found,
    /// the handshake fails, or protocol versions are incompatible.
    pub fn new(
        manifest: &VcsPluginManifest,
        work_dir: impl Into<PathBuf>,
        ta_version: &str,
    ) -> Result<Self> {
        let work_dir = work_dir.into();
        let timeout = Duration::from_secs(manifest.timeout_secs);

        let handshake_params = HandshakeParams {
            ta_version: ta_version.to_string(),
            protocol_version: PROTOCOL_VERSION,
        };
        let request = VcsPluginRequest {
            method: "handshake".to_string(),
            params: serde_json::to_value(&handshake_params).map_err(|e| {
                SubmitError::ConfigError(format!("Failed to serialize handshake params: {}", e))
            })?,
        };

        let response = call_plugin(
            &manifest.command,
            &manifest.args,
            &work_dir,
            &request,
            timeout,
        )?;

        if !response.ok {
            return Err(SubmitError::ConfigError(format!(
                "VCS plugin '{}' handshake failed: {}",
                manifest.name,
                response.error.as_deref().unwrap_or("unknown error")
            )));
        }

        let result: HandshakeResult = serde_json::from_value(response.result).map_err(|e| {
            SubmitError::ConfigError(format!(
                "VCS plugin '{}' returned invalid handshake response: {}",
                manifest.name, e
            ))
        })?;

        if result.protocol_version != PROTOCOL_VERSION {
            return Err(SubmitError::ConfigError(format!(
                "VCS plugin '{}' uses protocol version {} but TA requires version {}. \
                 Upgrade the plugin or downgrade TA.",
                manifest.name, result.protocol_version, PROTOCOL_VERSION
            )));
        }

        tracing::info!(
            plugin = %manifest.name,
            plugin_version = %result.plugin_version,
            adapter = %result.adapter_name,
            "VCS plugin handshake successful"
        );

        Ok(Self {
            command: manifest.command.clone(),
            args: manifest.args.clone(),
            work_dir,
            adapter_name: result.adapter_name,
            plugin_version: result.plugin_version,
            timeout,
            capabilities: result.capabilities,
            staging_env: manifest.staging_env.clone(),
        })
    }

    /// Plugin version string (from handshake).
    pub fn plugin_version(&self) -> &str {
        &self.plugin_version
    }

    /// Auto-detect using the plugin's `detect` method.
    pub fn detect_with_plugin(
        manifest: &VcsPluginManifest,
        project_root: &Path,
        ta_version: &str,
    ) -> bool {
        let timeout = Duration::from_secs(manifest.timeout_secs);
        let params = DetectParams {
            project_root: project_root.display().to_string(),
        };
        let request = VcsPluginRequest {
            method: "detect".to_string(),
            params: match serde_json::to_value(&params) {
                Ok(v) => v,
                Err(_) => return false,
            },
        };

        // Perform handshake first (required by protocol).
        let handshake_req = VcsPluginRequest {
            method: "handshake".to_string(),
            params: serde_json::json!({
                "ta_version": ta_version,
                "protocol_version": PROTOCOL_VERSION
            }),
        };
        if call_plugin(
            &manifest.command,
            &manifest.args,
            project_root,
            &handshake_req,
            timeout,
        )
        .map(|r| r.ok)
        .unwrap_or(false)
        {
            // Now call detect
            match call_plugin(
                &manifest.command,
                &manifest.args,
                project_root,
                &request,
                timeout,
            ) {
                Ok(resp) if resp.ok => serde_json::from_value::<DetectResult>(resp.result)
                    .map(|r| r.detected)
                    .unwrap_or(false),
                _ => false,
            }
        } else {
            false
        }
    }

    /// Call a plugin method and return the parsed result JSON value.
    fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T> {
        self.call_with_timeout(method, params, self.timeout)
    }

    /// [`Self::call`] with an explicit per-call deadline instead of the
    /// manifest's `timeout_secs`.
    fn call_with_timeout<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
    ) -> Result<T> {
        let request = VcsPluginRequest {
            method: method.to_string(),
            params,
        };
        let response = call_plugin(&self.command, &self.args, &self.work_dir, &request, timeout)?;

        if !response.ok {
            return Err(SubmitError::VcsError(format!(
                "VCS plugin '{}' method '{}' failed: {}",
                self.adapter_name,
                method,
                response.error.as_deref().unwrap_or("unknown error")
            )));
        }

        serde_json::from_value(response.result).map_err(|e| {
            SubmitError::VcsError(format!(
                "VCS plugin '{}' method '{}' returned invalid response: {}",
                self.adapter_name, method, e
            ))
        })
    }

    /// Whether this plugin declares a given capability.
    fn has_capability(&self, cap: &str) -> bool {
        self.capabilities.iter().any(|c| c == cap)
    }
}

impl SourceAdapter for ExternalVcsAdapter {
    fn prepare(&self, ctx: &CommitContext, config: &SubmitConfig) -> Result<()> {
        let params = PrepareParams {
            goal_id: ctx.goal_run_id.to_string(),
            goal_title: ctx.title.clone(),
            workspace_path: ctx.workspace_path.display().to_string(),
            branch_prefix: config.git.branch_prefix.clone(),
            co_author: if config.co_author.is_empty() {
                None
            } else {
                Some(config.co_author.clone())
            },
        };
        self.call::<serde_json::Value>("prepare", serde_json::to_value(&params).unwrap())?;
        Ok(())
    }

    fn commit(
        &self,
        ctx: &CommitContext,
        pr: &DraftPackage,
        message: &str,
    ) -> Result<CommitResult> {
        let changed_files: Vec<String> = pr
            .changes
            .artifacts
            .iter()
            .map(|a| {
                a.resource_uri
                    .trim_start_matches("fs://workspace/")
                    .to_string()
            })
            .collect();

        let params = CommitParams {
            goal_id: ctx.goal_run_id.to_string(),
            goal_title: ctx.title.clone(),
            message: message.to_string(),
            changed_files,
        };

        let result: PluginCommitResult =
            self.call("commit", serde_json::to_value(&params).unwrap())?;

        Ok(CommitResult {
            commit_id: result.commit_id,
            message: result.message,
            metadata: result.metadata,
            ignored_artifacts: vec![],
        })
    }

    fn push(&self, ctx: &CommitContext) -> Result<PushResult> {
        let params = PushParams {
            goal_id: ctx.goal_run_id.to_string(),
        };
        let result: PluginPushResult = self.call("push", serde_json::to_value(&params).unwrap())?;

        Ok(PushResult {
            remote_ref: result.remote_ref,
            message: result.message,
            metadata: result.metadata,
        })
    }

    fn open_review(&self, ctx: &CommitContext, pr: &DraftPackage) -> Result<ReviewResult> {
        let changed_files: Vec<String> = pr
            .changes
            .artifacts
            .iter()
            .map(|a| {
                a.resource_uri
                    .trim_start_matches("fs://workspace/")
                    .to_string()
            })
            .collect();

        let draft_summary = format!("{}\n{}", pr.summary.what_changed, pr.summary.why);

        let params = OpenReviewParams {
            goal_id: ctx.goal_run_id.to_string(),
            goal_title: ctx.title.clone(),
            draft_summary,
            changed_files,
        };
        let result: OpenReviewResult =
            self.call("open_review", serde_json::to_value(&params).unwrap())?;

        Ok(ReviewResult {
            review_url: result.review_url,
            review_id: result.review_id,
            message: result.message,
            metadata: result.metadata,
        })
    }

    fn sync_upstream(&self) -> Result<SyncResult> {
        let result: SyncUpstreamResult = self.call(
            "sync_upstream",
            serde_json::Value::Object(Default::default()),
        )?;

        Ok(SyncResult {
            updated: result.updated,
            conflicts: result.conflicts,
            new_commits: result.new_commits,
            message: result.message,
            metadata: result.metadata,
        })
    }

    fn name(&self) -> &str {
        &self.adapter_name
    }

    fn exclude_patterns(&self) -> Vec<String> {
        self.call::<ExcludePatternsResult>(
            "exclude_patterns",
            serde_json::Value::Object(Default::default()),
        )
        .map(|r| r.patterns)
        .unwrap_or_else(|e| {
            tracing::warn!(
                adapter = %self.adapter_name,
                error = %e,
                "VCS plugin exclude_patterns failed — using empty list"
            );
            vec![]
        })
    }

    fn commit_diff(&self) -> Option<String> {
        if !self.has_capability("commit_diff") {
            return None;
        }
        self.call::<serde_json::Value>("commit_diff", serde_json::Value::Object(Default::default()))
            .ok()
            .and_then(|v| {
                v.get("diff")
                    .and_then(|d| d.as_str())
                    .map(|s| s.to_string())
            })
    }

    fn save_state(&self) -> Result<Option<SavedVcsState>> {
        let result: SaveStateResult =
            self.call("save_state", serde_json::Value::Object(Default::default()))?;

        if result.state.is_null() {
            return Ok(None);
        }

        Ok(Some(SavedVcsState {
            adapter: self.adapter_name.clone(),
            data: Box::new(ExternalSavedState {
                state_json: result.state,
            }),
        }))
    }

    fn restore_state(&self, state: Option<SavedVcsState>) -> Result<()> {
        let state_json = match state {
            None => serde_json::Value::Null,
            Some(s) => {
                if s.adapter != self.adapter_name {
                    return Err(SubmitError::InvalidState(format!(
                        "Cannot restore state from adapter '{}' in ExternalVcsAdapter for '{}'",
                        s.adapter, self.adapter_name
                    )));
                }
                match s.data.downcast::<ExternalSavedState>() {
                    Ok(ext) => ext.state_json,
                    Err(_) => {
                        return Err(SubmitError::InvalidState(
                            "State data is not ExternalSavedState".to_string(),
                        ));
                    }
                }
            }
        };

        let params = RestoreStateParams { state: state_json };
        self.call::<serde_json::Value>("restore_state", serde_json::to_value(&params).unwrap())?;
        Ok(())
    }

    fn revision_id(&self) -> Result<String> {
        let result: crate::vcs_plugin_protocol::RevisionIdResult =
            self.call("revision_id", serde_json::Value::Object(Default::default()))?;
        Ok(result.revision_id)
    }

    fn check_review(&self, review_id: &str) -> Result<Option<ReviewStatus>> {
        let params = CheckReviewParams {
            review_id: review_id.to_string(),
        };
        let result: CheckReviewResult =
            self.call("check_review", serde_json::to_value(&params).unwrap())?;

        if !result.found {
            return Ok(None);
        }

        Ok(Some(ReviewStatus {
            state: result.state,
            checks_passing: result.checks_passing,
        }))
    }

    fn merge_review(&self, review_id: &str) -> Result<MergeResult> {
        let params = MergeReviewParams {
            review_id: review_id.to_string(),
        };
        let result: MergeReviewResult =
            self.call("merge_review", serde_json::to_value(&params).unwrap())?;

        Ok(MergeResult {
            merged: result.merged,
            merge_commit: result.merge_commit,
            message: result.message,
            metadata: result.metadata,
        })
    }

    fn protected_submit_targets(&self) -> Vec<String> {
        if !self.has_capability("protected_targets") {
            return vec![];
        }
        self.call::<ProtectedTargetsResult>(
            "protected_targets",
            serde_json::Value::Object(Default::default()),
        )
        .map(|r| r.targets)
        .unwrap_or_else(|e| {
            tracing::warn!(
                adapter = %self.adapter_name,
                error = %e,
                "VCS plugin protected_targets failed — returning empty list"
            );
            vec![]
        })
    }

    fn verify_not_on_protected_target(&self) -> Result<()> {
        if !self.has_capability("protected_targets") {
            // Plugin doesn't claim §15 compliance — skip check, log notice.
            tracing::debug!(
                adapter = %self.adapter_name,
                "VCS plugin does not declare 'protected_targets' capability; \
                 skipping §15 verify_target check"
            );
            return Ok(());
        }

        let response = {
            let request = VcsPluginRequest {
                method: "verify_target".to_string(),
                params: serde_json::Value::Object(Default::default()),
            };
            call_plugin(
                &self.command,
                &self.args,
                &self.work_dir,
                &request,
                self.timeout,
            )?
        };

        if response.ok {
            Ok(())
        } else {
            Err(SubmitError::InvalidState(response.error.unwrap_or_else(
                || "VCS plugin verify_target returned ok=false".to_string(),
            )))
        }
    }

    fn is_path_ignored(&self, project_root: &Path, ta_rel_path: &str) -> Result<bool> {
        if !self.has_capability("is_path_ignored") {
            // Plugin doesn't implement this capability — assume not ignored (safe/conservative).
            return Ok(false);
        }
        let params = IsPathIgnoredParams {
            project_root: project_root.to_string_lossy().into_owned(),
            ta_rel_path: ta_rel_path.to_string(),
        };
        let result: IsPathIgnoredResult = self.call(
            "is_path_ignored",
            serde_json::to_value(params).unwrap_or_default(),
        )?;
        Ok(result.ignored)
    }

    fn head_rev_id(&self, _repo_root: &Path) -> Option<String> {
        // Only plugins that opted in to the history queries are asked: the
        // baseline is whatever their `revision_id` returns, which is exactly
        // what their `changed_paths_since` / `diff_since` accept.
        if !self.has_capability("changed_paths_since") && !self.has_capability("diff_since") {
            return None;
        }
        self.revision_id().ok()
    }

    fn changed_paths_since(
        &self,
        project_root: &Path,
        since_rev: &str,
    ) -> Result<Option<Vec<String>>> {
        if !self.has_capability("changed_paths_since") {
            return Ok(None);
        }
        let params = ChangedPathsSinceParams {
            project_root: project_root.to_string_lossy().into_owned(),
            since_rev: since_rev.to_string(),
        };
        let result: ChangedPathsSinceResult = self.call(
            "changed_paths_since",
            serde_json::to_value(params).unwrap_or_default(),
        )?;
        Ok(Some(result.paths))
    }

    fn diff_since(
        &self,
        project_root: &Path,
        since_rev: &str,
        rel_path: &str,
        timeout: Duration,
    ) -> Result<Option<String>> {
        if !self.has_capability("diff_since") {
            return Ok(None);
        }
        crate::bounded_cmd::check_rel_path(rel_path)?;
        let params = DiffSinceParams {
            project_root: project_root.to_string_lossy().into_owned(),
            since_rev: since_rev.to_string(),
            rel_path: rel_path.to_string(),
            timeout_secs: timeout.as_secs().max(1),
        };
        let result: DiffSinceResult = self.call_with_timeout(
            "diff_since",
            serde_json::to_value(params).unwrap_or_default(),
            timeout,
        )?;
        Ok(Some(result.diff))
    }

    fn fetch_remote_file(
        &self,
        remote: &str,
        rel_path: &str,
        limits: &RemoteFetchLimits,
    ) -> Result<RemoteFileFetch> {
        if !self.has_capability("fetch_remote_file") {
            return Ok(RemoteFileFetch::Unsupported);
        }
        crate::remote_fetch::validate_plugin_remote(remote)?;
        crate::bounded_cmd::check_rel_path(rel_path)?;
        let params = FetchRemoteFileParams {
            project_root: self.work_dir.to_string_lossy().into_owned(),
            remote: remote.to_string(),
            rel_path: rel_path.to_string(),
            timeout_secs: limits.total_timeout.as_secs().max(1),
            max_bytes: limits.max_bytes as u64,
        };
        let result: FetchRemoteFileResult = self.call_with_timeout(
            "fetch_remote_file",
            serde_json::to_value(params).unwrap_or_default(),
            limits.total_timeout,
        )?;
        if !result.found {
            return Ok(RemoteFileFetch::NotFound);
        }
        if result.content.len() > limits.max_bytes {
            return Err(SubmitError::VcsError(format!(
                "VCS plugin '{}' returned {} bytes for {rel_path} in {remote}, more than the {} \
                 bytes TA reads",
                self.adapter_name,
                result.content.len(),
                limits.max_bytes
            )));
        }
        Ok(RemoteFileFetch::Found(result.content.into_bytes()))
    }

    fn stage_env(
        &self,
        _staging_dir: &Path,
        _config: &crate::config::VcsAgentConfig,
    ) -> Result<std::collections::HashMap<String, String>> {
        // Return static vars from the manifest's [staging_env] section.
        Ok(self.staging_env.clone())
    }
}

// ---------------------------------------------------------------------------
// Low-level plugin call
// ---------------------------------------------------------------------------

/// Spawn the plugin, send one JSON request, read one JSON response.
///
/// Delegates spawn/framing/timeout to the shared `ta_plugin::transport`
/// crate (also used by messaging/social/agent-runtime plugins) — this
/// function only maps the shared `PluginError` back onto `SubmitError`.
///
/// Returns `SubmitError::VcsError` on infrastructure failures. Never panics.
fn call_plugin(
    command: &str,
    extra_args: &[String],
    work_dir: &Path,
    request: &VcsPluginRequest,
    timeout: Duration,
) -> Result<VcsPluginResponse> {
    ta_plugin::transport::call_json(
        "vcs-plugin",
        &request.method,
        command,
        extra_args,
        work_dir,
        request,
        timeout,
    )
    .map_err(|e| SubmitError::VcsError(e.to_string()))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Write a shell-script mock plugin to a temp file and make it executable.
    ///
    /// On Linux we write to `/tmp` directly (always tmpfs) rather than using the
    /// test's `tempdir()` path.  `tempdir()` respects `$TMPDIR` which Nix's devShell
    /// sets to an overlayfs-backed directory; exec-ing a newly created file there
    /// races against the kernel's copy-up and returns ETXTBSY (os error 26).
    /// On macOS and other platforms the provided `dir` is used as normal.
    fn write_mock_plugin(_dir: &Path, script: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let name = format!("ta-submit-mock-{}-{}", pid, n);
        // On Linux use /tmp (tmpfs) to avoid ETXTBSY on overlayfs-backed TMPDIR.
        #[cfg(target_os = "linux")]
        let path = std::path::PathBuf::from("/tmp").join(&name);
        #[cfg(not(target_os = "linux"))]
        let path = _dir.join(&name);
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&path).unwrap();
            f.write_all(script.as_bytes()).unwrap();
            f.sync_all().unwrap();
        }
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        // Read back metadata to ensure the chmod is visible before exec.
        let _ = std::fs::metadata(&path).unwrap();
        path
    }

    fn mock_manifest(command: &str, _dir: &Path) -> VcsPluginManifest {
        VcsPluginManifest {
            name: "mock".to_string(),
            version: "0.1.0".to_string(),
            plugin_type: "vcs".to_string(),
            command: command.to_string(),
            args: vec![],
            capabilities: vec!["commit".to_string(), "protected_targets".to_string()],
            description: None,
            timeout_secs: 30,
            min_daemon_version: None,
            source_url: None,
            staging_env: std::collections::HashMap::new(),
            detect: Default::default(),
        }
    }

    #[test]
    fn call_plugin_with_echo_script() {
        let dir = tempfile::tempdir().unwrap();

        // A minimal shell script that echoes a valid handshake response.
        let plugin_path = write_mock_plugin(
            dir.path(),
            r#"#!/bin/sh
read -r line
echo '{"ok":true,"result":{"plugin_version":"0.1.0","protocol_version":1,"adapter_name":"mock","capabilities":["commit","protected_targets"]}}'
"#,
        );

        let manifest = mock_manifest(&plugin_path.display().to_string(), dir.path());

        let adapter = ExternalVcsAdapter::new(&manifest, dir.path(), "0.13.5-alpha").unwrap();
        assert_eq!(adapter.name(), "mock");
        assert_eq!(adapter.plugin_version, "0.1.0");
    }

    #[test]
    fn handshake_protocol_mismatch_returns_error() {
        let dir = tempfile::tempdir().unwrap();

        // Plugin claims protocol version 99 — incompatible.
        let plugin_path = write_mock_plugin(
            dir.path(),
            r#"#!/bin/sh
read -r line
echo '{"ok":true,"result":{"plugin_version":"0.1.0","protocol_version":99,"adapter_name":"bad","capabilities":[]}}'
"#,
        );

        let manifest = mock_manifest(&plugin_path.display().to_string(), dir.path());

        let err = ExternalVcsAdapter::new(&manifest, dir.path(), "0.13.5-alpha").unwrap_err();
        assert!(
            err.to_string().contains("protocol version"),
            "Expected protocol version error, got: {}",
            err
        );
    }

    #[test]
    fn handshake_error_response_returns_error() {
        let dir = tempfile::tempdir().unwrap();

        let plugin_path = write_mock_plugin(
            dir.path(),
            r#"#!/bin/sh
read -r line
echo '{"ok":false,"error":"plugin initialization failed"}'
"#,
        );

        let manifest = mock_manifest(&plugin_path.display().to_string(), dir.path());

        let err = ExternalVcsAdapter::new(&manifest, dir.path(), "0.13.5-alpha").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("handshake failed") || msg.contains("timed out") || msg.contains("error"),
            "Expected handshake failure, got: {}",
            msg
        );
    }

    #[test]
    fn missing_command_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = mock_manifest("ta-submit-nonexistent-binary-xyz", dir.path());

        let err = ExternalVcsAdapter::new(&manifest, dir.path(), "0.13.5-alpha").unwrap_err();
        assert!(
            err.to_string().contains("spawn") || err.to_string().contains("No such file"),
            "Expected spawn error, got: {}",
            err
        );
    }

    #[test]
    fn plugin_non_zero_exit_returns_error() {
        let dir = tempfile::tempdir().unwrap();

        let plugin_path = write_mock_plugin(
            dir.path(),
            r#"#!/bin/sh
read -r line
echo "some error to stderr" >&2
exit 1
"#,
        );

        let manifest = mock_manifest(&plugin_path.display().to_string(), dir.path());

        let err = ExternalVcsAdapter::new(&manifest, dir.path(), "0.13.5-alpha").unwrap_err();
        assert!(
            err.to_string().contains("some error to stderr"),
            "Got: {}",
            err
        );
    }

    #[test]
    fn plugin_invalid_json_output_returns_error() {
        let dir = tempfile::tempdir().unwrap();

        let plugin_path = write_mock_plugin(
            dir.path(),
            r#"#!/bin/sh
read -r line
echo "this is not json"
"#,
        );

        let manifest = mock_manifest(&plugin_path.display().to_string(), dir.path());

        let err = ExternalVcsAdapter::new(&manifest, dir.path(), "0.13.5-alpha").unwrap_err();
        assert!(
            err.to_string().contains("invalid response")
                || err.to_string().contains("invalid JSON"),
            "Got: {}",
            err
        );
    }

    /// A plugin that answers handshake with `caps` and answers the history
    /// methods with canned results; anything else fails the exchange.
    fn history_plugin(dir: &Path, caps: &str) -> ExternalVcsAdapter {
        let script = format!(
            r#"#!/bin/sh
read -r line
case "$line" in
  *'"method":"handshake"'*)
    echo '{{"ok":true,"result":{{"plugin_version":"0.1.0","protocol_version":1,"adapter_name":"mock","capabilities":[{caps}]}}}}' ;;
  *'"method":"revision_id"'*)
    echo '{{"ok":true,"result":{{"revision_id":"r77"}}}}' ;;
  *'"method":"changed_paths_since"'*'"since_rev":"r5"'*)
    echo '{{"ok":true,"result":{{"paths":["docs/a.md","b.txt"]}}}}' ;;
  *'"method":"changed_paths_since"'*)
    echo '{{"ok":false,"error":"unknown baseline"}}' ;;
  *'"method":"diff_since"'*'"rel_path":"docs/a.md"'*)
    printf '%s\n' '{{"ok":true,"result":{{"diff":"@@ -1 +1 @@\n-a\n+b\n"}}}}' ;;
  *'"method":"fetch_remote_file"'*'"remote":"hg://hg.example.com/proj"'*)
    printf '%s\n' '{{"ok":true,"result":{{"found":true,"content":"name: proj\n"}}}}' ;;
  *'"method":"fetch_remote_file"'*'"remote":"hg://hg.example.com/big"'*)
    printf '%s\n' '{{"ok":true,"result":{{"found":true,"content":"0123456789"}}}}' ;;
  *'"method":"fetch_remote_file"'*)
    printf '%s\n' '{{"ok":true,"result":{{"found":false}}}}' ;;
  *)
    echo '{{"ok":false,"error":"unexpected request"}}' ;;
esac
"#
        );
        let plugin_path = write_mock_plugin(dir, &script);
        let manifest = mock_manifest(&plugin_path.display().to_string(), dir);
        ExternalVcsAdapter::new(&manifest, dir, "0.17.0-alpha").unwrap()
    }

    #[test]
    fn fetch_remote_file_uses_the_declared_capability() {
        let dir = tempfile::tempdir().unwrap();
        let a = history_plugin(dir.path(), r#""fetch_remote_file""#);
        let limits = RemoteFetchLimits::default();
        let m = ".ta/project-manifest.md";
        assert_eq!(
            a.fetch_remote_file("hg://hg.example.com/proj", m, &limits)
                .unwrap(),
            RemoteFileFetch::Found(b"name: proj\n".to_vec())
        );
        assert_eq!(
            a.fetch_remote_file("hg://hg.example.com/other", m, &limits)
                .unwrap(),
            RemoteFileFetch::NotFound
        );
        // Generic validation happens before the plugin is asked.
        for bad in ["file:///etc", "hg://u:p@h/x", "-oFoo", "a b"] {
            assert!(a.fetch_remote_file(bad, m, &limits).is_err(), "{bad}");
        }
        assert!(a
            .fetch_remote_file("hg://hg.example.com/proj", "../x", &limits)
            .is_err());
        // The size limit applies to what the plugin returns.
        let small = RemoteFetchLimits {
            max_bytes: 4,
            ..limits
        };
        let err = a
            .fetch_remote_file("hg://hg.example.com/big", m, &small)
            .unwrap_err()
            .to_string();
        assert!(err.contains("10 bytes") && err.contains("mock"), "{err}");
    }

    #[test]
    fn fetch_remote_file_is_unsupported_without_the_capability() {
        let dir = tempfile::tempdir().unwrap();
        let a = history_plugin(dir.path(), r#""commit""#);
        assert_eq!(
            a.fetch_remote_file(
                "hg://hg.example.com/proj",
                ".ta/project-manifest.md",
                &RemoteFetchLimits::default()
            )
            .unwrap(),
            RemoteFileFetch::Unsupported
        );
    }

    #[test]
    fn history_queries_use_declared_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let a = history_plugin(dir.path(), r#""changed_paths_since","diff_since""#);
        assert_eq!(a.head_rev_id(dir.path()).as_deref(), Some("r77"));
        assert_eq!(
            a.changed_paths_since(dir.path(), "r5").unwrap(),
            Some(vec!["docs/a.md".to_string(), "b.txt".to_string()])
        );
        let diff = a
            .diff_since(dir.path(), "r5", "docs/a.md", Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert_eq!(diff, "@@ -1 +1 @@\n-a\n+b\n");
        // A plugin error is an Err naming the plugin and method, not None.
        let err = a
            .changed_paths_since(dir.path(), "r999")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("changed_paths_since") && err.contains("unknown baseline"),
            "{err}"
        );
        assert!(a
            .diff_since(dir.path(), "r5", "../x", Duration::from_secs(10))
            .is_err());
    }

    #[test]
    fn history_queries_are_unsupported_without_the_capability() {
        let dir = tempfile::tempdir().unwrap();
        let a = history_plugin(dir.path(), r#""commit""#);
        assert_eq!(a.head_rev_id(dir.path()), None);
        assert_eq!(a.changed_paths_since(dir.path(), "r5").unwrap(), None);
        assert_eq!(
            a.diff_since(dir.path(), "r5", "docs/a.md", Duration::from_secs(10))
                .unwrap(),
            None
        );
    }
}
