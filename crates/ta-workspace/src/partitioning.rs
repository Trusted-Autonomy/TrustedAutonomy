// partitioning.rs — Canonical split between shared (VCS-committed) and local
// (VCS-ignored) .ta/ files.
//
// This is the authoritative source of truth used by:
//   - `ta setup vcs` — ignore generation for Git and Perforce
//   - `ta plan shared` — display shared/local split
//   - `ta doctor` — verify local paths are properly ignored

/// Paths inside `.ta/` that should be committed to VCS and shared with the team.
/// These are configuration and agent definition files — they encode team policy.
pub const SHARED_TA_PATHS: &[&str] = &[
    "workflow.toml",
    "policy.yaml",
    "constitution.toml",
    "connectors.toml", // broker-mediated connector declarations (v0.17.6.3) — registered
    // late (v0.17.6.6) after this hygiene test caught the gap; team policy, VCS-committed
    // like workflow.toml.
    "memory.toml",
    "bmad.toml",
    "config.toml",
    "agents/",
    "constitutions/",
    "project-memory/", // VCS-committed shared knowledge (was incorrectly "memory/")
    "wiki-resources.toml", // declares the Wayfinder org/project scopes ta_wiki_* tools sync (v0.17.11.15): team policy, VCS-committed like connectors.toml
    "wiki-ingestion.toml", // declares the VCS-connector's brain-worthy path patterns (ta-virtual-team sub-project 2): team policy, VCS-committed like wiki-resources.toml
    "experiments/", // cost-experiment definitions (ta_goal::ExperimentConfig): team policy defining an active experiment, VCS-committed so every machine assigns arms against the same config
    "personas/",
    "templates/",
    "plan_history.jsonl",   // append-only audit trail of plan phase completions
    "release-history.json", // append-only project release changelog
    "velocity-history.jsonl", // append-only committed velocity log (multi-machine)
    "goal-audit.jsonl",     // append-only goal lifecycle audit — auto-staged on apply
    "pr-template.md",
    "rules.toml", // owner rules file (v0.17.12.4): policy, VCS-committed; only valid with its signature
    "rules.toml.sig", // detached Ed25519 signature of rules.toml; verified against a key held outside the tree
    "rules-presets/", // tighten-only role presets (v0.17.12.4): team policy, VCS-committed
];

/// Paths inside `.ta/` that are local runtime state and must NOT be committed.
/// Committing these by accident causes clutter, credential leaks, and merge conflicts.
pub const LOCAL_TA_PATHS: &[&str] = &[
    // Config overrides (machine-local)
    "daemon.toml",
    "daemon.local.toml",
    "workflow.local.toml",
    "local.workflow.toml", // deprecated name — kept so existing files stay gitignored
    "memory.rvf",
    // Runtime directories
    "staging/",
    "build-cache/", // shared Cargo build output for goal agents (v0.17.12.31): machine-local, GBs, never committed
    "golden/", // golden-set entries and replays (v0.17.12.20): hold project prompts, diffs and per-machine spend, tied to local commits
    "archive/", // `ta cleanup` record archive (compressed goal and draft history + index): per-machine history, never committed
    "cleanup/", // `ta cleanup` runtime state (questions, remembered answers, final PR-state cache): machine-local
    "goal-audit-archive/", // entries `ta audit ledger gc` removed from the ledger: per-machine audit history, never committed
    "store/",
    "goals/",
    "events/",
    "sessions/",
    "interactions/",
    "attention/",
    "pr_packages/",
    "review/",
    "backups/",
    "heartbeats/",
    "workflow-runs/",
    "advisor-notes/",
    "team-sessions/", // persistent team session state (v0.17.5.1)
    "draft-build-ctx/",
    "apply-runs/", // detached `ta draft apply --detach` run records and logs: machine-local
    "wake-attempts/", // per-message wake-on-demand launch attempts (retry cap state): machine-local
    "wake-completed/", // finished wake-on-demand sequences (redelivery guard): machine-local
    "release-set.json", // `ta release-set` open/cut release record (branch, goal, landed goals): machine-local; the release branch and its PR are the shared record
    "release-set.lock", // `ta release-set` state-file lock
    "release-sets/",    // cut releases archived by the next `ta release-set start`: machine-local
    "launch-failed-outbox/", // launch_failed outcomes waiting for the stream: machine-local
    "launch-failed-published/", // goals whose launch failure was already reported: machine-local
    "bin/", // staged shell/CLI credential shim binaries (v0.17.6.7) — a machine-local copy of the `gh` wrapper, never committed
    "memory/", // local memory cache (project-memory/ is the VCS-committed counterpart)
    "link-cache/", // cached remote project manifests (v0.16.1.5)
    "wiki-cache/", // materialized Wayfinder wiki pages + local sha manifest (v0.17.11.15): machine-local, not shared state
    "wiki-ingestion-state.json", // VCS-connector's last-reviewed-sha checkpoint (ta-virtual-team sub-project 2): machine-local, not shared state
    // Runtime files
    "velocity-stats.jsonl",
    "audit-ledger.jsonl",
    "audit.jsonl",
    "goal-history.jsonl",
    "operations.jsonl",
    "events.jsonl",
    "change_summary.json",
    "consent.json",
    "mcp_json_original",
    "setup-progress.json",
    "taignore",
    "ide-excludes.json", // generated by ta init / ta doctor --fix; read by community editor plugins
    "human-verify-audit.jsonl", // ta_human_verify audit trail (v0.17.0.12.26)
    "wake-dead-letter.jsonl", // wake-on-demand messages abandoned after the retry cap
    "daemon-update.json", // daemon self-update restart-loop guard (attempt count per target build)
    "daemon.json", // where this machine's daemon for the project listens (host/port/pid); machine-local
    "human-verify-invocations.jsonl", // ta_human_verify invocation log (v0.17.0.12.26)
    "verify-audit-reviewed.jsonl", // ta_human_verify review cursor (v0.17.0.12.26)
    "verify-threshold-proposals.jsonl", // ta_human_verify threshold proposals (v0.17.0.12.26)
    "credentials.json", // ta-credentials vault — age-encrypted at rest, but the ciphertext itself must never be committed (pre-existing gap, caught by this test v0.17.11.3)
    "wayfinder_cache.json", // ta-plan-wayfinder local sync cache/outbox (v0.17.11.3) — machine-local, not shared plan state
    "whiteboard-session.json", // per-goal team-session whiteboard token, written into staging by `ta run --team-session-id` (v0.17.11.8) — a live secret, must never be committed
    // Run logs, including the agent's recorded first message and transcripts
    // (.ta/logs/goals/<id>/) and wake launch logs (.ta/logs/wake-launches/).
    "logs/",
    // Generated agent MCP configs (machine-local absolute `ta` binary path).
    "mcp-agent.json",
    "mcp-agent-chat.json",
    // Secrets and machine-local daemon state (never commit). Keys and bearer
    // tokens were found untracked and unignored in a project tree (red-team
    // CR-03); `*.key` / `*.pem` below cover broker_root.key, audit.key,
    // credentials.key and any future key file.
    "project-id", // stable project id for the per-user state directory (not secret, but machine-local)
    "broker_root.key",
    "daemon-tokens.json",
    "tokens/",
    "nats-jetstream/",
    "task-intake/", // task intake queue, batches and ledger (requests carry agent text, per-machine state; never commit)
    // Glob patterns — gitignore prefixes these with .ta/ so they match .ta/*.log etc.
    "*.log",
    "*.pid",
    "*.lock", // replaces the specific release.lock entry
    "*.key",
    "*.pem",
    "*.cred", // plaintext service-account credential files (for example wayfinder-service-account.cred): a secret, never commit
];

/// True when `path` (repo-relative, forward slashes, e.g.
/// `.ta/wake-attempts/` as the status porcelain prints an untracked
/// directory) is machine-local TA runtime state per [`LOCAL_TA_PATHS`].
///
/// Used by `ta run`'s pre-run dirty-tree check to ignore TA's own untracked
/// runtime files even when the project's ignore block predates the entry (a
/// project generated by an older `ta init` keeps its old block:
/// [`update_gitignore`] is a no-op once the marker exists).
pub fn is_local_ta_runtime_path(path: &str) -> bool {
    let Some(rel) = path.strip_prefix(".ta/") else {
        return false;
    };
    if rel.is_empty() {
        return false;
    }
    LOCAL_TA_PATHS.iter().any(|p| {
        if let Some(ext) = p.strip_prefix("*.") {
            !rel.contains('/') && rel.ends_with(&format!(".{}", ext))
        } else if let Some(dir) = p.strip_suffix('/') {
            rel == dir || rel.starts_with(p)
        } else {
            rel == *p
        }
    })
}

/// Returns only the directory entries from `LOCAL_TA_PATHS` (those ending with `/`).
///
/// Used by IDE integrations (VS Code `files.exclude`, JetBrains `DirectoryIndexExcludePolicy`)
/// to exclude TA runtime directories from file search and symbol indexing. File entries and
/// glob patterns are omitted — IDEs handle those differently.
pub fn ta_runtime_dirs() -> impl Iterator<Item = &'static str> {
    LOCAL_TA_PATHS.iter().copied().filter(|p| p.ends_with('/'))
}

/// VCS backend detected or configured for the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VcsBackend {
    Git,
    Svn,
    Perforce,
    /// A VCS adapter plugin (by name) claimed the project. TA does not know
    /// its ignore-file format, so `ta setup vcs` reports instead of writing.
    Plugin(String),
    None,
}

impl VcsBackend {
    /// Detect the VCS backend for the given project root.
    ///
    /// Thin wrapper over the shared detector
    /// ([`crate::vcs_detect::detect_vcs`]) with no plugin markers. Callers
    /// that must recognise VCS adapter plugins (`ta setup vcs`, `ta init`,
    /// `ta doctor`) use `ta_submit::detect_vcs`, which supplies the markers
    /// declared in installed plugin manifests, and want the evidence list too.
    pub fn detect(project_root: &std::path::Path) -> Self {
        crate::vcs_detect::detect_vcs(project_root, &[]).backend()
    }

    /// Machine-readable name for workflow.toml serialization. For a plugin
    /// this is the plugin's name (its adapter name).
    pub fn as_str(&self) -> &str {
        match self {
            Self::Git => "git",
            Self::Svn => "svn",
            Self::Perforce => "perforce",
            Self::Plugin(name) => name,
            Self::None => "none",
        }
    }

    /// Check whether a `.ta/`-relative path is ignored by this project's VCS.
    ///
    /// Returns `Ok(true)` if the VCS is configured to ignore the path,
    /// `Ok(false)` if it is not (warrants a `ta setup vcs` nudge),
    /// or `Err(String)` if the VCS check itself failed.
    ///
    /// Dispatches to the per-VCS free function so callers (`ta doctor`,
    /// `ta plan shared`, `ta goal`) do not need VCS-specific branches.
    ///
    /// `VcsBackend::None` always returns `Ok(true)` — no VCS means nothing
    /// will ever be committed, so all paths are effectively "safe". A plugin
    /// backend returns `Err`: its ignore semantics are not known to TA.
    pub fn is_path_ignored(
        &self,
        project_root: &std::path::Path,
        ta_rel_path: &str,
    ) -> Result<bool, String> {
        match self {
            Self::Git => git_is_ignored(project_root, ta_rel_path),
            Self::Svn => svn_is_ignored(project_root, ta_rel_path),
            Self::Perforce => p4_is_ignored(project_root, ta_rel_path),
            Self::Plugin(name) => Err(format!(
                "ignore status is not known for VCS plugin '{name}'; check its ignore file by hand"
            )),
            Self::None => Ok(true),
        }
    }
}

/// Check whether a `.ta/`-relative path is ignored by Subversion (`svn:ignore`).
///
/// Uses `svn status --no-ignore <path>`: a line starting with `I` means the
/// path is ignored. Returns `Err` if `svn` is missing or the directory is not
/// a working copy.
pub fn svn_is_ignored(project_root: &std::path::Path, ta_rel_path: &str) -> Result<bool, String> {
    let path = format!(".ta/{}", ta_rel_path.trim_end_matches('/'));
    let output = std::process::Command::new("svn")
        .args(["status", "--no-ignore", &path])
        .current_dir(project_root)
        .output()
        .map_err(|e| format!("svn status failed: {}", e))?;
    if !output.status.success() {
        return Err(format!(
            "svn status returned status {:?}: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.lines().any(|l| l.starts_with('I')))
}

/// Patterns for the `svn:ignore` property on the `.ta` directory.
///
/// `svn:ignore` matches names within one directory (no slashes), which suits
/// `.ta/` because every `LOCAL_TA_PATHS` entry is a direct child.
pub fn svn_ignore_patterns() -> Vec<String> {
    LOCAL_TA_PATHS
        .iter()
        .map(|p| p.trim_end_matches('/').to_string())
        .collect()
}

/// Merge the TA patterns into an existing `svn:ignore` value for `.ta`.
///
/// `svn:ignore` has no comment syntax, so there is no marker block: TA only
/// ever appends patterns that are missing, and never removes, reorders or
/// rewrites an existing line. Returns `(new_value, added_patterns)`; when
/// nothing is missing `new_value == existing`.
pub fn merge_svn_ignore(existing: &str) -> (String, Vec<String>) {
    let present: Vec<&str> = existing.lines().map(|l| l.trim()).collect();
    let added: Vec<String> = svn_ignore_patterns()
        .into_iter()
        .filter(|p| !present.contains(&p.as_str()))
        .collect();
    if added.is_empty() {
        return (existing.to_string(), added);
    }
    let mut value = existing.to_string();
    if !value.is_empty() && !value.ends_with('\n') {
        value.push('\n');
    }
    for p in &added {
        value.push_str(p);
        value.push('\n');
    }
    (value, added)
}

/// Check whether a given `.ta/` relative path is currently ignored by Git.
///
/// Returns `Ok(true)` if ignored, `Ok(false)` if tracked/untracked-but-not-ignored.
/// Returns `Err` if the check itself failed (not a git repo, git not on PATH, etc.).
pub fn git_is_ignored(project_root: &std::path::Path, ta_rel_path: &str) -> Result<bool, String> {
    let path = format!(".ta/{}", ta_rel_path);
    let output = std::process::Command::new("git")
        .args(["check-ignore", "-q", &path])
        .current_dir(project_root)
        .output()
        .map_err(|e| format!("git check-ignore failed: {}", e))?;
    // exit 0 = ignored, exit 1 = not ignored, other = error
    if output.status.success() {
        Ok(true)
    } else if output.status.code() == Some(1) {
        Ok(false)
    } else {
        Err(format!(
            "git check-ignore returned unexpected status: {:?}",
            output.status.code()
        ))
    }
}

/// Check whether a `.ta/`-relative path is excluded by Perforce's P4IGNORE rules.
///
/// Returns `Ok(true)` if the path is excluded, `Ok(false)` if it is not.
/// Returns `Err` if the command itself failed.
///
/// Requires `P4IGNORE` to be set in the environment and `p4` on `$PATH`.
/// When `P4IGNORE` is not set, Perforce has no ignore rules in effect, so
/// the path is not protected — returns `Ok(false)`.
///
/// Uses `p4 ignores -i <path>` (Helix Core 2018.2+). Output contains
/// "is excluded by" when the path is excluded.
pub fn p4_is_ignored(project_root: &std::path::Path, ta_rel_path: &str) -> Result<bool, String> {
    // Without P4IGNORE, no ignore rules are active.
    if std::env::var("P4IGNORE").is_err() {
        return Ok(false);
    }
    let path = format!(".ta/{}", ta_rel_path);
    let output = std::process::Command::new("p4")
        .args(["ignores", "-i", &path])
        .current_dir(project_root)
        .output()
        .map_err(|e| format!("p4 ignores failed: {}", e))?;
    // "p4 ignores -i <path>" prints "<path> is excluded by: ..." when ignored,
    // or "<path> is not excluded" when not.
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.contains("is excluded by"))
}

/// The marker line used in .gitignore to identify the TA-managed block.
pub const GITIGNORE_MARKER: &str = "# Trusted Autonomy — local runtime state (do not commit)";

/// Build the `.gitignore` block for all local TA paths.
pub fn gitignore_block() -> String {
    let mut block = String::new();
    block.push_str(GITIGNORE_MARKER);
    block.push('\n');
    for path in LOCAL_TA_PATHS {
        block.push_str(&format!(".ta/{}\n", path));
    }
    block
}

/// Whether `.ta/<rest>` (the full line, e.g. `.ta/staging/`) is a recognized
/// entry — i.e. it matches something in `LOCAL_TA_PATHS` or `SHARED_TA_PATHS`,
/// including the `*.log` / `*.pid` / `*.lock` glob entries.
///
/// Used by [`update_gitignore`] / [`update_p4ignore`] to distinguish TA's own
/// generated lines (safe to regenerate) from entries a human added by hand
/// that TA doesn't know about (must be preserved, not silently dropped —
/// see v0.17.0.12.32).
fn is_recognized_ta_line(line: &str) -> bool {
    let Some(rel) = line.strip_prefix(".ta/") else {
        return false;
    };
    LOCAL_TA_PATHS
        .iter()
        .chain(SHARED_TA_PATHS.iter())
        .any(|p| {
            if let Some(suffix) = p.strip_prefix("*.") {
                rel.ends_with(suffix) && !rel.contains('/')
            } else {
                *p == rel
            }
        })
}

/// Result of refreshing the TA block of an ignore file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoreUpdate {
    /// The full new file content (identical to the input when `changed` is false).
    pub content: String,
    /// Whether the content differs from the input.
    pub changed: bool,
    /// `.ta/` entries the TA block gained (e.g. a stale block missing a newer path).
    pub added: Vec<String>,
    /// `.ta/`-prefixed lines in the old block that TA does not recognize.
    pub unregistered: Vec<String>,
}

/// Refresh the TA block of an ignore file whose block starts with `marker`.
///
/// Only the TA block (the marker line and the contiguous `.ta/` lines after
/// it) is ever touched. Every other byte of `existing` is preserved,
/// including its line endings: a CRLF file stays CRLF. A block that is
/// present but stale (missing an entry from `LOCAL_TA_PATHS`, for example
/// `.ta/setup-progress.json` in a project created before that entry existed)
/// is refreshed in place without `force`; `force` rewrites it regardless.
fn update_ignore_block(existing: &str, force: bool, marker: &str) -> IgnoreUpdate {
    let eol = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let required: Vec<String> = LOCAL_TA_PATHS
        .iter()
        .map(|p| format!(".ta/{}", p))
        .collect();
    let mut new_block = String::new();
    new_block.push_str(marker);
    new_block.push_str(eol);
    for line in &required {
        new_block.push_str(line);
        new_block.push_str(eol);
    }

    let segments: Vec<&str> = existing.split_inclusive('\n').collect();
    let marker_idx = segments.iter().position(|l| l.trim() == marker.trim());

    let Some(start) = marker_idx else {
        // No block yet: append one, separated by exactly one blank line.
        let mut content = existing.to_string();
        if !content.is_empty() {
            if !content.ends_with('\n') {
                content.push_str(eol);
            }
            let blank_end = content.ends_with("\n\n") || content.ends_with("\r\n\r\n");
            if !blank_end {
                content.push_str(eol);
            }
        }
        content.push_str(&new_block);
        return IgnoreUpdate {
            content,
            changed: true,
            added: required,
            unregistered: Vec::new(),
        };
    };

    // The block is the marker plus the contiguous `.ta/` lines after it.
    let mut end = start + 1;
    while end < segments.len() && segments[end].trim().starts_with(".ta/") {
        end += 1;
    }
    let old_lines: Vec<&str> = segments[start + 1..end].iter().map(|l| l.trim()).collect();
    let added: Vec<String> = required
        .iter()
        .filter(|r| !old_lines.contains(&r.as_str()))
        .cloned()
        .collect();
    let unregistered: Vec<String> = old_lines
        .iter()
        .filter(|l| !is_recognized_ta_line(l))
        .map(|l| l.to_string())
        .collect();

    if !force && added.is_empty() {
        return IgnoreUpdate {
            content: existing.to_string(),
            changed: false,
            added,
            unregistered,
        };
    }

    // Rebuild in place: text before the block, the fresh block, any
    // unrecognized lines (kept, never dropped), then the rest verbatim.
    let mut content: String = segments[..start].concat();
    content.push_str(&new_block);
    for seg in &segments[start + 1..end] {
        if !is_recognized_ta_line(seg.trim()) {
            content.push_str(seg);
            if !seg.ends_with('\n') {
                content.push_str(eol);
            }
        }
    }
    content.push_str(&segments[end..].concat());
    let changed = content != existing;
    IgnoreUpdate {
        content,
        changed,
        added,
        unregistered,
    }
}

/// Refresh the TA block of a `.gitignore`. See [`update_ignore_block`] rules.
pub fn update_gitignore_detailed(existing: &str, force: bool) -> IgnoreUpdate {
    update_ignore_block(existing, force, GITIGNORE_MARKER)
}

/// Append (or update) the TA block in the given `.gitignore` content.
///
/// Idempotent: a complete block is left alone. A block missing entries from
/// `LOCAL_TA_PATHS` is refreshed in place. `force` rewrites the block even
/// when complete. Content outside the block and the file's line endings are
/// always preserved.
///
/// Returns `(new_content, changed, unregistered_lines)`. `unregistered_lines`
/// lists any `.ta/`-prefixed line found in the old TA block that isn't a
/// recognized `LOCAL_TA_PATHS`/`SHARED_TA_PATHS` entry; these are preserved
/// in the output (never silently dropped), but callers should surface them
/// as a warning so the entry can be registered properly (v0.17.0.12.32).
pub fn update_gitignore(existing: &str, force: bool) -> (String, bool, Vec<String>) {
    let u = update_gitignore_detailed(existing, force);
    (u.content, u.changed, u.unregistered)
}

/// The marker line used in .p4ignore to identify the TA-managed block.
pub const P4IGNORE_MARKER: &str = "# Trusted Autonomy — local runtime state (do not submit)";

/// Build the `.p4ignore` block for all local TA paths.
pub fn p4ignore_block() -> String {
    let mut block = String::new();
    block.push_str(P4IGNORE_MARKER);
    block.push('\n');
    for path in LOCAL_TA_PATHS {
        block.push_str(&format!(".ta/{}\n", path));
    }
    block
}

/// Refresh the TA block of a `.p4ignore`. See [`update_ignore_block`] rules.
pub fn update_p4ignore_detailed(existing: &str, force: bool) -> IgnoreUpdate {
    update_ignore_block(existing, force, P4IGNORE_MARKER)
}

/// Append (or update) the TA block in the given `.p4ignore` content.
///
/// Same rules as [`update_gitignore`].
pub fn update_p4ignore(existing: &str, force: bool) -> (String, bool, Vec<String>) {
    let u = update_p4ignore_detailed(existing, force);
    (u.content, u.changed, u.unregistered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitignore_block_contains_all_local_paths() {
        let block = gitignore_block();
        assert!(block.contains(GITIGNORE_MARKER));
        for path in LOCAL_TA_PATHS {
            assert!(
                block.contains(&format!(".ta/{}", path)),
                "missing .ta/{} in gitignore block",
                path
            );
        }
    }

    #[test]
    fn update_gitignore_appends_to_empty() {
        let (result, changed, _unregistered) = update_gitignore("", false);
        assert!(changed);
        assert!(result.contains(GITIGNORE_MARKER));
        assert!(result.contains(".ta/staging/"));
    }

    #[test]
    fn update_gitignore_idempotent() {
        let (first, _, _) = update_gitignore("# existing\n", false);
        let (second, changed, _unregistered) = update_gitignore(&first, false);
        assert!(!changed, "second run should not change content");
        assert_eq!(first, second);
    }

    #[test]
    fn update_gitignore_force_rewrites() {
        let existing =
            "# existing\n# Trusted Autonomy — local runtime state (do not commit)\n.ta/staging/\n";
        let (result, changed, _unregistered) = update_gitignore(existing, true);
        assert!(changed);
        // Should contain all LOCAL_TA_PATHS, not duplicates.
        let count = result.matches(GITIGNORE_MARKER).count();
        assert_eq!(
            count, 1,
            "should only have one TA block after force rewrite"
        );
    }

    #[test]
    fn update_gitignore_preserves_existing_entries() {
        let existing = "*.log\n/dist/\n";
        let (result, changed, unregistered) = update_gitignore(existing, false);
        assert!(changed);
        assert!(result.contains("*.log"));
        assert!(result.contains("/dist/"));
        assert!(result.contains(GITIGNORE_MARKER));
        assert!(unregistered.is_empty());
    }

    /// Regression test for v0.17.0.12.32: a `.ta/`-prefixed line that was
    /// manually added to the TA block but never registered in
    /// `LOCAL_TA_PATHS` must survive a `--force` regeneration — it must NOT
    /// be silently dropped just because it happens to start with `.ta/`.
    #[test]
    fn update_gitignore_force_preserves_unregistered_entry() {
        let existing = format!(
            "{}\n.ta/staging/\n.ta/some-real-file.jsonl\n.ta/goals/\n",
            GITIGNORE_MARKER
        );
        let (result, changed, unregistered) = update_gitignore(&existing, true);
        assert!(changed);
        assert!(
            result.contains(".ta/some-real-file.jsonl"),
            "unregistered entry must survive --force, not be silently dropped:\n{}",
            result
        );
        assert_eq!(
            unregistered,
            vec![".ta/some-real-file.jsonl".to_string()],
            "the unregistered entry must be reported so the caller can warn"
        );
    }

    #[test]
    fn update_gitignore_force_still_dedupes_registered_entries() {
        let existing = format!("{}\n.ta/staging/\n.ta/staging/\n", GITIGNORE_MARKER);
        let (result, _changed, unregistered) = update_gitignore(&existing, true);
        assert!(unregistered.is_empty());
        // Registered entries are regenerated from LOCAL_TA_PATHS, so no duplicates.
        assert_eq!(result.matches(".ta/staging/").count(), 1);
    }

    #[test]
    fn p4ignore_block_contains_all_local_paths() {
        let block = p4ignore_block();
        assert!(block.contains(P4IGNORE_MARKER));
        for path in LOCAL_TA_PATHS {
            assert!(block.contains(&format!(".ta/{}", path)));
        }
    }

    #[test]
    fn update_p4ignore_idempotent() {
        let (first, _, _) = update_p4ignore("", false);
        let (second, changed, _unregistered) = update_p4ignore(&first, false);
        assert!(!changed);
        assert_eq!(first, second);
    }

    #[test]
    fn update_p4ignore_force_preserves_unregistered_entry() {
        let existing = format!(
            "{}\n.ta/staging/\n.ta/some-real-file.jsonl\n.ta/goals/\n",
            P4IGNORE_MARKER
        );
        let (result, changed, unregistered) = update_p4ignore(&existing, true);
        assert!(changed);
        assert!(
            result.contains(".ta/some-real-file.jsonl"),
            "unregistered entry must survive --force, not be silently dropped:\n{}",
            result
        );
        assert_eq!(unregistered, vec![".ta/some-real-file.jsonl".to_string()]);
    }

    /// Regression test for v0.17.0.12.32: these 4 paths were added directly to
    /// `.gitignore` (created by `ta_human_verify`'s v0.17.0.12.26 audit trail)
    /// but never registered in `LOCAL_TA_PATHS`, so a `--force` regeneration
    /// silently dropped them. Pin them explicitly so removing any one fails
    /// this test rather than surviving unnoticed until the next incident.
    #[test]
    fn local_ta_paths_includes_human_verify_audit_trail_paths() {
        for expected in [
            "human-verify-audit.jsonl",
            "human-verify-invocations.jsonl",
            "verify-audit-reviewed.jsonl",
            "verify-threshold-proposals.jsonl",
        ] {
            assert!(
                LOCAL_TA_PATHS.contains(&expected),
                "LOCAL_TA_PATHS is missing '{}' — this was the exact incident from v0.17.0.12.32",
                expected
            );
        }
    }

    #[test]
    fn vcs_detect_no_git() {
        use tempfile::TempDir;
        let dir = TempDir::new().unwrap();
        // Plain directory — no .git, no P4 env vars (env may vary in CI, so
        // only check the non-Perforce path when env is clean).
        let vcs = VcsBackend::detect(dir.path());
        // May be Perforce if P4PORT is set in the test environment; that's OK.
        assert!(
            vcs == VcsBackend::None || vcs == VcsBackend::Perforce,
            "unexpected VCS: {:?}",
            vcs
        );
    }

    #[test]
    fn vcs_detect_git_dot_git_dir() {
        use tempfile::TempDir;
        let dir = TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        assert_eq!(VcsBackend::detect(dir.path()), VcsBackend::Git);
    }

    #[test]
    fn shared_paths_not_in_local() {
        for shared in SHARED_TA_PATHS {
            assert!(
                !LOCAL_TA_PATHS.contains(shared),
                "{} appears in both SHARED and LOCAL lists",
                shared
            );
        }
    }

    #[test]
    fn project_memory_in_shared_not_memory() {
        assert!(
            SHARED_TA_PATHS.contains(&"project-memory/"),
            "SHARED_TA_PATHS must contain 'project-memory/' (the VCS-committed knowledge dir)"
        );
        assert!(
            !SHARED_TA_PATHS.contains(&"memory/"),
            "SHARED_TA_PATHS must not contain 'memory/' — that is the local cache dir"
        );
    }

    #[test]
    fn goal_audit_in_shared_paths() {
        assert!(
            SHARED_TA_PATHS.contains(&"goal-audit.jsonl"),
            "goal-audit.jsonl must be in SHARED_TA_PATHS (auto-staged on apply)"
        );
    }

    #[test]
    fn local_paths_include_all_required_dirs_and_globs() {
        for required in &[
            "pr_packages/",
            "review/",
            "backups/",
            "heartbeats/",
            "workflow-runs/",
            "advisor-notes/",
            "draft-build-ctx/",
            "memory/",
            "*.log",
            "*.pid",
            "*.lock",
        ] {
            assert!(
                LOCAL_TA_PATHS.contains(required),
                "LOCAL_TA_PATHS missing required entry: {}",
                required
            );
        }
        // release.lock must not exist as a specific entry — replaced by *.lock glob.
        assert!(
            !LOCAL_TA_PATHS.contains(&"release.lock"),
            "release.lock must not be a specific entry — use *.lock glob instead"
        );
    }

    #[test]
    fn runtime_and_secret_paths_are_ignored_by_template_and_dirty_check() {
        let block = gitignore_block();
        for line in [
            ".ta/wake-attempts/",
            ".ta/wake-dead-letter.jsonl",
            ".ta/logs/",
            ".ta/team-sessions/",
            ".ta/broker_root.key",
            ".ta/*.key",
            ".ta/*.pem",
            ".ta/*.cred",
            ".ta/project-id",
            ".ta/setup-progress.json",
            ".ta/tokens/",
            ".ta/daemon-tokens.json",
            ".ta/credentials.json",
            ".ta/mcp-agent-chat.json",
        ] {
            assert!(block.contains(line), "ignore block missing {}", line);
        }
        for path in [
            ".ta/wake-attempts/",
            ".ta/wake-attempts/msg-1.json",
            ".ta/wake-dead-letter.jsonl",
            ".ta/logs/wake-launches/",
            ".ta/logs/goals/abc/first-message.txt",
            ".ta/team-sessions/s1/state.json",
            ".ta/broker_root.key",
            ".ta/credentials.key",
            ".ta/wayfinder-service-account.cred",
            ".ta/project-id",
            ".ta/setup-progress.json",
            ".ta/tokens/t.json",
            ".ta/credentials.json",
        ] {
            assert!(is_local_ta_runtime_path(path), "{} must be ignorable", path);
        }
        for path in [
            ".ta/workflow.toml",
            ".ta/personas/chief-of-staff.toml",
            ".ta/plan_history.jsonl",
            "src/main.rs",
            ".ta/",
            ".ta/sub/dir/x.key",
        ] {
            assert!(
                !is_local_ta_runtime_path(path),
                "{} must NOT be ignorable",
                path
            );
        }
    }

    #[test]
    fn link_cache_in_local_ta_paths() {
        assert!(
            LOCAL_TA_PATHS.contains(&"link-cache/"),
            "link-cache/ must be in LOCAL_TA_PATHS so remote manifests are not committed"
        );
    }

    #[test]
    fn ta_runtime_dirs_are_complete() {
        let dirs: Vec<&str> = super::ta_runtime_dirs().collect();
        // Must include all known runtime directories.
        for required in &[
            "staging/",
            "store/",
            "goals/",
            "sessions/",
            "interactions/",
            "pr_packages/",
            "review/",
            "backups/",
            "heartbeats/",
            "workflow-runs/",
            "advisor-notes/",
            "draft-build-ctx/",
            "memory/",
            "link-cache/",
        ] {
            assert!(
                dirs.contains(required),
                "ta_runtime_dirs() missing required directory entry: {}",
                required
            );
        }
        // Must not include non-directory entries.
        for dir in &dirs {
            assert!(
                dir.ends_with('/'),
                "ta_runtime_dirs() returned non-directory entry: {}",
                dir
            );
        }
        // The gitignore block must contain every directory returned by ta_runtime_dirs().
        let block = gitignore_block();
        for dir in &dirs {
            assert!(
                block.contains(&format!(".ta/{}", dir)),
                "gitignore block is missing ta_runtime_dirs() entry: .ta/{}",
                dir
            );
        }
    }

    // ── v0.17.0.12.32 item 2: static check for unregistered `.ta/` paths ──

    /// Recursively collect every `.rs` file under `apps/` and `crates/`,
    /// skipping `target/` build output.
    fn collect_rs_files(root: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == "target" || name.starts_with('.') {
                    continue;
                }
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    /// Extract the literal argument of every `.join("<literal>")` call that
    /// directly follows a `.join(".ta")` call in `content` — i.e. `X.join(".ta").join("foo")`
    /// yields `"foo"`. This is a deliberately narrow heuristic (source text
    /// scanning, not real parsing): it only catches the direct-chain form,
    /// not `let ta_dir = x.join(".ta"); ta_dir.join("foo")`. It's a safety
    /// net on top of code review, not a substitute for it.
    fn extract_dot_ta_join_literals(content: &str) -> Vec<String> {
        const MARKER: &str = ".join(\".ta\")";
        let mut results = Vec::new();
        let mut search_from = 0;
        while let Some(pos) = content[search_from..].find(MARKER) {
            let abs = search_from + pos + MARKER.len();
            let rest = content[abs..].trim_start();
            if let Some(after_join) = rest.strip_prefix(".join(\"") {
                if let Some(end) = after_join.find('"') {
                    results.push(after_join[..end].to_string());
                }
            }
            search_from = abs;
        }
        results
    }

    /// Pre-existing `.ta/`-relative paths, discovered by this test's own
    /// heuristic scan, that are written directly under `.ta/` somewhere in
    /// the codebase but have not yet been triaged into `LOCAL_TA_PATHS` or
    /// `SHARED_TA_PATHS`. This backlog predates this test (v0.17.0.12.32
    /// added the mechanism; it did not audit 249 prior phases of `.ta/`
    /// writes). Do NOT add new entries here to silence a failure — that
    /// defeats the point. Register genuinely new `.ta/` writes in
    /// `LOCAL_TA_PATHS`/`SHARED_TA_PATHS` instead. This list should only
    /// ever shrink, as each path gets triaged in a follow-up phase.
    const KNOWN_UNTRIAGED_GAPS: &[&str] = &[
        "action-log.jsonl",
        "advisor",
        "advisor-history.json",
        "advisor-history.jsonl",
        "advisor-intent",
        "advisor-patches",
        "advisor-pending-actions.jsonl",
        "agent-recommendations.jsonl",
        "apply-base.json",
        "apply.journal",
        "audit.key",
        "autonomous-loop-state.json",
        "baselines",
        "cache",
        "community-cache",
        "community-resources.toml",
        "community_feedback.json",
        "compression",
        "config.yaml",
        "connectors",
        "constitution.md",
        "conversations",
        "daemon-tokens.json",
        "docs",
        "drafts",
        "email-manager-status.json",
        "email-review-queue.jsonl",
        "event-routing.yaml",
        "foo", // test fixture literal (not a real runtime path)
        "frameworks.toml",
        "governed",
        "hooks.toml",
        "human-verify",
        "intake-queue.jsonl",
        "keys",
        "knowledge",
        "links.toml",
        "logs",
        "mcp-agent.json",
        "mcp-servers",
        "memory_out.json",
        "memory_snapshot.md",
        "messaging-audit.jsonl",
        "milestones",
        "office-override.yaml",
        "plan_base.md",
        "plugins",
        "pr-packages",
        "project-manifest.md",
        "project.toml",
        "release-config.yaml",
        "release.yaml",
        "review_queue",
        "routing-decisions.jsonl",
        "sha-fs",
        "shell.toml",
        "social-audit.jsonl",
        "solutions",
        "summary-exempt",
        "ta-progress.json",
        "team.toml",
        "tmp",
        "tokens",
        "triggers",
        "verify-failures.jsonl",
        "work-plan.json",
        "work-plans",
        "workflow-state",
        "workflow-templates",
        "workflows",
    ];

    fn is_known_or_allowlisted(bare: &str) -> bool {
        let known = LOCAL_TA_PATHS
            .iter()
            .chain(SHARED_TA_PATHS.iter())
            .any(|p| {
                let p_bare = p.trim_end_matches('/');
                if let Some(suffix) = p.strip_prefix("*.") {
                    bare.ends_with(suffix) && !bare.contains('/')
                } else {
                    p_bare == bare
                }
            });
        known || KNOWN_UNTRIAGED_GAPS.contains(&bare)
    }

    /// Safety net for v0.17.0.12.32: fail CI if a *new* `.ta/`-relative
    /// literal path shows up in the source that isn't registered in
    /// `LOCAL_TA_PATHS`/`SHARED_TA_PATHS` (or the known pre-existing
    /// backlog above). This is what should have caught the missing
    /// `human-verify-audit.jsonl` et al. before they ever reached
    /// `.gitignore` by hand.
    #[test]
    fn all_direct_dot_ta_join_literals_are_registered_or_allowlisted() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/ta-workspace should be two levels below the workspace root");

        let mut files = Vec::new();
        for top in ["apps", "crates"] {
            let dir = workspace_root.join(top);
            if dir.exists() {
                collect_rs_files(&dir, &mut files);
            }
        }
        assert!(
            !files.is_empty(),
            "expected to find .rs source files under {}/{{apps,crates}} — \
             workspace root detection is broken",
            workspace_root.display()
        );

        let mut found = std::collections::BTreeSet::new();
        for file in &files {
            let content = std::fs::read_to_string(file).unwrap_or_default();
            for lit in extract_dot_ta_join_literals(&content) {
                found.insert(lit);
            }
        }

        let unaccounted: Vec<&String> = found
            .iter()
            .filter(|p| !is_known_or_allowlisted(p.trim_end_matches('/')))
            .collect();

        assert!(
            unaccounted.is_empty(),
            "Found .ta/ literal path(s) written by TA code that are not registered in \
             LOCAL_TA_PATHS or SHARED_TA_PATHS (crates/ta-workspace/src/partitioning.rs), \
             and not in this test's KNOWN_UNTRIAGED_GAPS allowlist: {:?}\n\
             Register each new path in LOCAL_TA_PATHS (if it's local runtime state) or \
             SHARED_TA_PATHS (if it should be committed).",
            unaccounted
        );
    }

    #[test]
    fn stale_block_missing_an_entry_is_refreshed_without_force() {
        // A project whose block predates `.ta/setup-progress.json`.
        let stale = format!(
            "# mine\n*.o\n\n{}\n.ta/staging/\n.ta/goals/\n\n# after\nbuild/\n",
            GITIGNORE_MARKER
        );
        let u = update_gitignore_detailed(&stale, false);
        assert!(u.changed, "a stale block must be refreshed without --force");
        assert!(u.added.contains(&".ta/setup-progress.json".to_string()));
        assert!(u.content.contains(".ta/setup-progress.json"));
        assert!(u.content.starts_with("# mine\n*.o\n\n"));
        assert!(
            u.content.ends_with("\n\n# after\nbuild/\n"),
            "content after the block is untouched:\n{}",
            u.content
        );
        assert_eq!(u.content.matches(GITIGNORE_MARKER).count(), 1);
        // A second run is a no-op.
        let again = update_gitignore_detailed(&u.content, false);
        assert!(!again.changed);
        assert!(again.added.is_empty());
    }

    #[test]
    fn generated_block_contains_setup_progress() {
        let (content, _, _) = update_gitignore("", false);
        assert!(content.lines().any(|l| l == ".ta/setup-progress.json"));
        let (p4, _, _) = update_p4ignore("", false);
        assert!(p4.lines().any(|l| l == ".ta/setup-progress.json"));
    }

    #[test]
    fn crlf_file_keeps_crlf_and_outside_bytes() {
        let existing = format!(
            "# mine\r\n*.o\r\n\r\n{}\r\n.ta/staging/\r\n\r\n# after\r\nbuild/",
            GITIGNORE_MARKER
        );
        let u = update_gitignore_detailed(&existing, false);
        assert!(u.changed);
        assert!(
            !u.content.replace("\r\n", "").contains('\n'),
            "every newline must stay CRLF:\n{:?}",
            u.content
        );
        assert!(u.content.starts_with("# mine\r\n*.o\r\n\r\n"));
        assert!(u.content.ends_with("\r\n\r\n# after\r\nbuild/"));
    }

    #[test]
    fn crlf_append_uses_crlf() {
        let u = update_gitignore_detailed("node_modules/\r\n", false);
        assert!(u.changed);
        assert!(u.content.starts_with("node_modules/\r\n\r\n"));
        assert!(!u.content.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn force_on_complete_block_keeps_unrecognized_line_and_reports_it() {
        let (first, _, _) = update_gitignore("", false);
        let with_extra = first.replace(".ta/staging/\n", ".ta/staging/\n.ta/handmade.json\n");
        let u = update_gitignore_detailed(&with_extra, true);
        assert!(u.content.contains(".ta/handmade.json"));
        assert_eq!(u.unregistered, vec![".ta/handmade.json".to_string()]);
        // Not forced: a complete block is untouched, but the line is still reported.
        let u = update_gitignore_detailed(&with_extra, false);
        assert!(!u.changed);
        assert_eq!(u.unregistered, vec![".ta/handmade.json".to_string()]);
    }

    #[test]
    fn svn_ignore_patterns_are_names_without_slashes() {
        let pats = svn_ignore_patterns();
        assert!(pats.contains(&"staging".to_string()));
        assert!(pats.contains(&"setup-progress.json".to_string()));
        assert!(pats.contains(&"*.log".to_string()));
        assert!(pats.iter().all(|p| !p.contains('/')));
    }

    #[test]
    fn merge_svn_ignore_only_appends_and_is_idempotent() {
        let existing = "keep-me\r\nstaging\n*.tmp";
        let (merged, added) = merge_svn_ignore(existing);
        assert!(merged.starts_with("keep-me\r\nstaging\n*.tmp\n"));
        assert!(!added.contains(&"staging".to_string()), "already present");
        assert!(added.contains(&"goals".to_string()));
        assert_eq!(merged.matches("staging").count(), 1);
        let (again, added2) = merge_svn_ignore(&merged);
        assert_eq!(again, merged);
        assert!(added2.is_empty());
    }

    #[test]
    fn merge_svn_ignore_on_empty_value() {
        let (merged, added) = merge_svn_ignore("");
        assert_eq!(added.len(), svn_ignore_patterns().len());
        assert!(merged.ends_with('\n'));
    }

    #[test]
    fn plugin_backend_has_no_ignore_status() {
        let b = VcsBackend::Plugin("hg".into());
        assert_eq!(b.as_str(), "hg");
        assert!(b
            .is_path_ignored(std::path::Path::new("."), "staging/")
            .is_err());
    }
}
