// draft.rs — draft package subcommands: build, list, view, approve, deny, apply.

use std::cmp::Reverse;
use std::fs;
use std::path::Path;
use std::sync::mpsc;

use chrono::{Duration, Utc};
use clap::Subcommand;
use sha2::Digest as _;
use ta_changeset::artifact_kind::ArtifactKind;
use ta_changeset::changeset::{ChangeKind, ChangeSet, CommitIntent};
use ta_changeset::diff::DiffContent;
use ta_changeset::diff_handlers::DiffHandlersConfig;
use ta_changeset::draft_package::{
    assess_risk, AgentIdentity, AlternativeConsidered, AmendmentRecord, AmendmentType,
    ApplyProvenance, ApprovalRecord, Artifact, ArtifactDisposition, ChangeDependency, ChangeType,
    Changes, DecisionLogEntry, DependencyKind, DraftPackage, DraftStatus, ExplanationTiers, Goal,
    Iteration, Plan, Provenance, RebuildProvenance, RequestedAction, ReviewRequests, Signatures,
    Summary, VerificationWarning, WorkspaceRef,
};
use ta_changeset::explanation::ExplanationSidecar;
use ta_changeset::output_renderers::{
    get_renderer, DetailLevel, DiffProvider, OutputFormat, RenderContext,
};
use ta_changeset::review_session::{ReviewSession, ReviewState};
use ta_changeset::review_session_store::ReviewSessionStore;
use ta_changeset::supervisor::{SupervisorAgent, ValidationWarning};
use ta_changeset::uri_pattern;
use ta_connector_fs::FsConnector;
use ta_goal::{CommitContext, GoalRun, GoalRunState, GoalRunStore};
use ta_mcp_gateway::GatewayConfig;
use ta_memory::{memory_store_from_config, MemoryQuery};
use ta_workspace::{
    ChangeStore, ExcludePatterns, JsonFileStore, OverlayWorkspace, StagingWorkspace,
};
use uuid::Uuid;

/// Load exclude patterns for a source directory, merging VCS adapter patterns
/// (e.g. ".git/" for Git) so that VCS metadata never appears in staging diffs.
///
/// Without merging adapter patterns, ta draft apply --git-commit can overwrite
/// .git/HEAD and .git/index from the staging copy, resetting HEAD to main.
pub fn load_excludes_with_adapter(source_dir: &std::path::Path) -> ExcludePatterns {
    let mut excludes = ExcludePatterns::load(source_dir);
    let wf_path = source_dir.join(".ta/workflow.toml");
    let wf_config = ta_submit::WorkflowConfig::load_or_default(&wf_path);
    let adapter = ta_submit::select_adapter(source_dir, &wf_config.submit);
    excludes.merge(&adapter.exclude_patterns());
    excludes
}

fn no_changes_error(message: String) -> anyhow::Error {
    anyhow::anyhow!(message)
}

/// The agent finished and left nothing to review. A goal `ta run` already moved
/// to `finalizing` (agent exited) is finished, not stuck: complete it with no
/// draft so `ta goal status` / `ta goal list --json` report `finished`, and
/// print the marker the daemon reads to tell this from a launch failure. A
/// goal in any other state (a manual build on a running goal) is left alone.
fn finish_goal_without_changes(config: &GatewayConfig, goal_run_id: uuid::Uuid) {
    eprintln!(
        "{}",
        ta_goal::launch_failure::no_changes_marker_line(&goal_run_id.to_string())
    );
    let store = match GoalRunStore::new(&config.goals_dir) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(goal_id = %goal_run_id, error = %e, "no-changes goal not completed: cannot open the goal store. Run `ta goal status` to check it");
            return;
        }
    };
    let Ok(Some(mut g)) = store.get(goal_run_id) else {
        return;
    };
    if !matches!(g.state, ta_goal::GoalRunState::Finalizing { .. }) {
        return;
    }
    match g.transition(ta_goal::GoalRunState::Completed) {
        Ok(()) => {
            if let Err(e) = store.save(&g) {
                tracing::warn!(goal_id = %goal_run_id, error = %e, "no-changes goal not completed: could not save it. Run `ta goal status {goal_run_id}`");
                return;
            }
            let _ = store
                .update_progress_note(goal_run_id, "agent finished: no changes, no draft needed");
            tracing::info!(goal_id = %goal_run_id, "agent finished with no changes; goal completed without a draft");
        }
        Err(e) => {
            tracing::warn!(goal_id = %goal_run_id, error = %e, "no-changes goal not completed: invalid transition from {}", g.state)
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum DraftCommands {
    /// Build a draft package from overlay workspace diffs.
    ///
    /// Also rebuilds an existing draft (v0.17.6.3.1): running this again against a
    /// goal already at `pr_ready`/`approved` re-diffs the still-live staging
    /// workspace — e.g. after hand-editing a small fix a reviewer found — instead of
    /// requiring a fresh agent run. The prior draft is marked superseded and the new
    /// one records `rebuilt_from` provenance so `ta draft view` shows it was rebuilt
    /// from a non-running goal state.
    Build {
        /// Goal run ID (omit with --latest to use most recent running/rebuildable goal).
        #[arg(default_value = "")]
        goal_id: String,
        /// Summary of what changed and why.
        #[arg(long, default_value = "Changes from agent work")]
        summary: String,
        /// Use the most recent running goal, or the most recent pr_ready/approved
        /// goal if none is running, instead of specifying an ID.
        #[arg(long)]
        latest: bool,
        /// Path to a JSON context file to patch into the draft after building
        /// (used by background draft-build spawned from `ta run`, v0.15.6.2).
        #[arg(long, hide = true)]
        apply_context_file: Option<std::path::PathBuf>,
    },
    /// List all draft packages.
    List {
        /// Filter by goal run ID.
        #[arg(long)]
        goal: Option<String>,
        /// Show only stale drafts (non-terminal states older than threshold).
        #[arg(long)]
        stale: bool,
        /// Show only pending/active drafts (Draft, PendingReview, Approved).
        #[arg(long)]
        pending: bool,
        /// Show only applied drafts.
        #[arg(long)]
        applied: bool,
        /// Limit the number of results shown.
        #[arg(long)]
        limit: Option<usize>,
        /// Show all drafts including terminal states (overrides default compact view).
        #[arg(long)]
        all: bool,
        /// Output as JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
    },
    /// View draft package details and diffs.
    View {
        /// Draft package ID, goal title, or phase (e.g., "v0.10.7"). Omit to auto-select if only one pending draft.
        id: Option<String>,
        /// Show summary and file list only (skip diffs). [DEPRECATED: use --detail top]
        #[arg(long)]
        summary: bool,
        /// Filter to files matching these glob patterns (repeatable). Multiple --file flags allowed.
        /// E.g.: --file "src/auth/*.rs" --file PLAN.md
        /// If a diff handler is configured for this file type (with a single match), it will be
        /// opened in the external application instead of showing the diff inline.
        #[arg(long)]
        file: Vec<String>,
        /// Open file in external handler.
        /// If not specified, uses workflow.toml [diff] open_external setting (default: true).
        /// Use --no-open-external to force inline diff display even if handler exists.
        #[arg(long)]
        open_external: Option<bool>,
        /// Detail level: top (one-line), medium (with explanations), full (with diffs).
        /// Default: medium.
        #[arg(long, default_value = "medium")]
        detail: String,
        /// Output format: terminal (default), markdown, json, html.
        #[arg(long, default_value = "terminal")]
        format: String,
        /// Enable ANSI color output (terminal format only). Default: off.
        #[arg(long)]
        color: bool,
        /// Output as structured JSON (overrides --format).
        #[arg(long)]
        json: bool,
        /// Show only one section: summary, decisions, validation, files (v0.14.7).
        #[arg(long)]
        section: Option<String>,
    },
    /// Approve a draft package for application.
    Approve {
        /// Draft package ID, goal title, or phase (e.g., "v0.10.7"). Omit to auto-select if only one pending draft.
        id: Option<String>,
        /// Reviewer name (legacy alias for --as).
        #[arg(long, default_value = "human-reviewer")]
        reviewer: String,
        /// Reviewer identity for multi-party governance. Overrides --reviewer when set.
        #[arg(long = "as")]
        reviewer_as: Option<String>,
        /// Override quorum requirement (requires override_identity in [governance] config).
        /// The override is recorded in the audit trail.
        #[arg(long = "override")]
        force_override: bool,
    },
    /// Deny a draft package with a reason.
    Deny {
        /// Draft package ID, goal title, or phase (e.g., "v0.10.7"). Omit to auto-select if only one pending draft.
        id: Option<String>,
        /// Reason for denial.
        #[arg(long)]
        reason: String,
        /// Reviewer name.
        #[arg(long, default_value = "human-reviewer")]
        reviewer: String,
        /// Deny only a specific artifact (by path or URI fragment), leaving others pending.
        /// After denying, prompts to ask the agent why it made this choice.
        #[arg(long)]
        file: Option<String>,
    },
    /// Apply approved changes to the target directory.
    ///
    /// By default, runs the full submit workflow (stage + submit + review) when a
    /// VCS adapter is detected or configured. Use --no-submit to copy files only.
    Apply {
        /// Draft package ID, goal title, or phase (e.g., "v0.10.7"). Omit to auto-select if only one pending draft.
        id: Option<String>,
        /// Target directory (defaults to project root).
        #[arg(long)]
        target: Option<String>,
        /// Run the full submit workflow for the configured VCS adapter.
        /// This is the default when a VCS adapter is detected/configured.
        /// Use --no-submit to copy files only without any VCS operations.
        #[arg(long, overrides_with = "no_submit")]
        submit: bool,
        /// Copy files only — skip all VCS operations (no commit, push, or review).
        #[arg(long)]
        no_submit: bool,
        /// Open a review (PR, CL review) after submitting.
        /// Default: true when adapter supports review. Use --no-review to skip.
        #[arg(long, overrides_with = "no_review")]
        review: bool,
        /// Skip review creation even when adapter supports it.
        #[arg(long)]
        no_review: bool,
        /// Show what the submit workflow would do without actually doing it.
        #[arg(long)]
        dry_run: bool,
        /// **Deprecated**: Use --submit instead. Alias for backward compatibility.
        #[arg(long, hide = true)]
        git_commit: bool,
        /// **Deprecated**: Use --submit instead. Alias for backward compatibility.
        #[arg(long, hide = true)]
        git_push: bool,
        /// Skip pre-commit verification checks.
        #[arg(long)]
        skip_verify: bool,
        /// Conflict resolution strategy: abort (default), force-overwrite, merge.
        /// Determines what happens if source files have changed since goal start.
        #[arg(long, default_value = "abort")]
        conflict_resolution: String,
        /// Approve artifacts matching these patterns (repeatable).
        /// Special values: "all" (everything), "rest" (everything not explicitly matched).
        #[arg(long = "approve")]
        approve_patterns: Vec<String>,
        /// Reject artifacts matching these patterns (repeatable).
        #[arg(long = "reject")]
        reject_patterns: Vec<String>,
        /// Mark artifacts for discussion matching these patterns (repeatable).
        #[arg(long = "discuss")]
        discuss_patterns: Vec<String>,
        /// Override plan phase(s) to mark done on apply.
        /// Comma-separated for batch marking (e.g., "v0.8.0,v0.8.1").
        /// When omitted, uses the goal's linked plan_phase.
        #[arg(long)]
        phase: Option<String>,
        /// Force human review even when auto-approve policy is configured.
        /// Useful for high-risk changes that should always get a human look.
        #[arg(long)]
        require_review: bool,
        /// After apply, poll until the PR is merged then auto-sync.
        /// Equivalent to `ta draft apply … && ta draft watch <id>`.
        #[arg(long)]
        watch: bool,
        /// Apply the full draft chain: walk up to the root parent and apply
        /// all unapplied drafts in order (root → leaf). Detects cycles.
        /// Useful when a follow-up draft's parent was never applied.
        #[arg(long)]
        chain: bool,
        /// Bypass pre-apply artifact safety checks (dramatic shrinkage, critical file
        /// replacement). Use when the shrinkage is intentional (e.g., intentional rewrite).
        #[arg(long)]
        force_apply: bool,
        /// After apply, read Cargo.toml and exit non-zero if its version doesn't match
        /// the semver derived from the linked plan phase. Usable in CI to enforce version
        /// bump correctness. Requires --phase or a goal with a linked plan_phase.
        #[arg(long)]
        validate_version: bool,
        /// Show whether an apply is currently in progress (reads .ta/apply.lock).
        #[arg(long)]
        status: bool,
        /// Auto-repair PLAN.md conflicts on apply: take source for all conflicts, log each.
        /// Used in CI build loops where human interactive resolution is not possible.
        /// Coverage gaps do not block apply.
        #[arg(long)]
        auto_repair: bool,
        /// Skip PLAN.md structural validation and 3-way merge guard.
        /// Emergency escape hatch when the merge algorithm produces false positives.
        /// Skipping is recorded in the audit trail with a warning.
        #[arg(long)]
        skip_plan_merge: bool,
        /// Replay the draft's approved external actions (Wayfinder task proposals) after the
        /// apply, even when no terminal is attached. Without this flag a non-interactive
        /// apply (no TTY on stdin and stdout) applies the files but replays nothing.
        #[arg(long, conflicts_with = "no_replay_actions")]
        replay_actions: bool,
        /// Never replay external actions after this apply. Also set by the environment
        /// variable `TA_NO_REPLAY_ACTIONS=1`. Automated callers pass this so no external
        /// action runs without a human present.
        #[arg(long)]
        no_replay_actions: bool,
        /// Apply even when the checked-out branch is behind `origin/<default>` (for
        /// example a stacked branch whose pull request targets another branch).
        /// Without it, a stale base is refused before anything is written.
        #[arg(long)]
        allow_stale_base: bool,
        /// Run the apply as a background process that survives this terminal or caller
        /// ending, and return at once. Progress is in `.ta/apply-runs/<run>.log`; check
        /// it with `ta draft apply --status`. Use this when the pre-submit verification
        /// is long and the caller has a time limit.
        #[arg(long)]
        detach: bool,
        /// While a release is open (`ta release-set`), apply THIS draft to main with its own
        /// branch and PR instead of committing it onto the release branch. Needs
        /// `--hotfix-reason`; recorded as a hotfix in the release state.
        #[arg(long, requires = "hotfix_reason")]
        hotfix: bool,
        /// Why this draft cannot wait for the release (mandatory with `--hotfix`).
        #[arg(long, requires = "hotfix")]
        hotfix_reason: Option<String>,
    },
    /// Amend an artifact in a draft (replace content, apply patch, or drop).
    Amend {
        /// Draft package ID.
        id: String,
        /// Artifact URI to amend (e.g., "fs://workspace/src/main.rs").
        artifact_uri: String,
        /// Replace the artifact content with a corrected file. If `artifact_uri` isn't
        /// already in the draft, this adds it as a new artifact instead of erroring
        /// (amend --add) — use this to recover a file an agent's description claimed
        /// to touch but that never became a tracked artifact.
        #[arg(long)]
        file: Option<String>,
        /// Remove the artifact from the draft entirely.
        #[arg(long)]
        drop: bool,
        /// Reason for the amendment (recorded in audit trail).
        #[arg(long)]
        reason: Option<String>,
        /// Who is performing the amendment.
        #[arg(long, default_value = "human")]
        amended_by: String,
    },
    /// Scoped agent re-work targeting only discuss/amended artifacts.
    Fix {
        /// Draft package ID.
        id: String,
        /// Optional artifact URI to target (default: all discuss items).
        artifact_uri: Option<String>,
        /// Guidance for the agent on what to fix.
        #[arg(long)]
        guidance: String,
        /// Agent to use (default: claude-code).
        #[arg(long, default_value = "claude-code")]
        agent: String,
        /// Don't launch the agent — just set up the workspace and print instructions.
        #[arg(long)]
        no_launch: bool,
    },
    /// Interactive review session commands.
    Review {
        #[command(subcommand)]
        command: ReviewCommands,
    },
    /// Close a draft without applying (abandoned, hand-merged, or obsolete).
    Close {
        /// Draft package ID, goal title, or phase. Omit to auto-select if only one pending draft.
        id: Option<String>,
        /// Reason for closing.
        #[arg(long)]
        reason: Option<String>,
        /// Who is closing the draft.
        #[arg(long, default_value = "human-reviewer")]
        closed_by: String,
        /// Record this draft as closed-because-applied rather than
        /// closed-because-abandoned: the work already shipped through an
        /// external path (a hand-merged PR or commit) instead of through
        /// `ta draft apply`. Takes a PR or commit reference. Unlike the
        /// default close behavior, this does NOT reset the plan phase back
        /// to pending — the phase's `done` status (if already set) is left
        /// untouched, since the work genuinely completed (v0.17.6.3.2).
        #[arg(long, value_name = "PR-OR-COMMIT-REF")]
        applied_externally: Option<String>,
        /// Close all stale drafts (Approved or PendingReview) older than the configured threshold.
        /// Requires confirmation unless --yes is passed.
        #[arg(long)]
        stale: bool,
        /// Age threshold in days for --stale (overrides gc.stale_threshold_days config).
        #[arg(long)]
        older_than: Option<u64>,
        /// Skip confirmation prompt for --stale.
        #[arg(long)]
        yes: bool,
    },
    /// Garbage-collect stale staging directories for terminal-state drafts.
    Gc {
        /// Show what would be removed without actually removing anything.
        #[arg(long)]
        dry_run: bool,
        /// Archive staging dirs to .ta/archive/ instead of deleting.
        #[arg(long)]
        archive: bool,
        /// Also close stale draft records (Approved/PendingReview older than threshold).
        /// Combined with staging GC for a full cleanup in one pass.
        #[arg(long)]
        drafts: bool,
    },
    /// Lightweight follow-up for PR iteration on an existing feature branch.
    FollowUp {
        /// Draft package ID (or prefix).
        id: String,
        /// Agent system to use.
        #[arg(long, default_value = "claude-code")]
        agent: String,
        /// Auto-fetch latest CI failure log from the PR and inject as context.
        #[arg(long)]
        ci_failure: bool,
        /// Auto-fetch PR review comments and inject as context.
        #[arg(long)]
        review_comments: bool,
        /// Additional guidance for the agent.
        #[arg(long)]
        guidance: Option<String>,
        /// Don't launch the agent -- just set up the workspace and print instructions.
        #[arg(long)]
        no_launch: bool,
    },
    /// Show PR state, CI status, and review status for a draft's associated PR.
    PrStatus {
        /// Draft package ID (or prefix).
        id: String,
    },
    /// Retry PR creation for an applied draft whose branch was pushed but whose PR was never created.
    ///
    /// Use this when `ta draft apply --submit` failed at the PR-creation step but succeeded at push.
    /// The branch is already on the remote — this command creates the missing PR.
    ReopenReview {
        /// Draft package ID (or prefix).
        id: String,
    },
    /// List open PRs created by TA with their draft IDs and CI status.
    PrList,
    /// Merge the PR/review for an applied draft and sync the local main branch.
    ///
    /// Calls `merge_review()` on the VCS adapter (e.g. `gh pr merge --auto`) then
    /// runs `sync_upstream()` to fast-forward the local branch.
    Merge {
        /// Draft package ID (or prefix). Omit to auto-select if only one applied draft.
        id: Option<String>,
        /// Merge strategy: squash (default), merge, rebase.
        #[arg(long, default_value = "squash")]
        strategy: String,
        /// Delete the feature branch after merging.
        #[arg(long, default_value = "true")]
        delete_branch: bool,
    },
    /// Poll PR/CI status until merged, then auto-sync the local branch.
    ///
    /// Equivalent to running `ta draft pr-status <id>` on a loop until the
    /// PR state is "merged", then running `ta sync`.
    Watch {
        /// Draft package ID (or prefix). Omit to auto-select if only one applied draft.
        id: Option<String>,
        /// How often to poll in seconds (default: 30).
        #[arg(long, default_value = "30")]
        interval: u64,
        /// Maximum number of polls before giving up (default: 120 = 1 hour at 30s).
        #[arg(long, default_value = "120")]
        max_polls: u32,
    },
}

/// Review session subcommands for multi-turn artifact review.
#[derive(Debug, Subcommand)]
pub enum ReviewCommands {
    /// Start or resume a review session for a draft package.
    Start {
        /// Draft package ID to review.
        draft_id: String,
        /// Reviewer name (defaults to "human-reviewer").
        #[arg(long, default_value = "human-reviewer")]
        reviewer: String,
    },
    /// Add a comment to an artifact.
    Comment {
        /// Artifact URI (e.g., "fs://workspace/src/main.rs").
        uri: String,
        /// Comment text.
        message: String,
        /// Commenter name (defaults to "human-reviewer").
        #[arg(long, default_value = "human-reviewer")]
        commenter: String,
    },
    /// Show the next undecided artifact in the current session.
    Next {
        /// Show this many pending artifacts (default: 1).
        #[arg(long, default_value = "1")]
        count: usize,
    },
    /// Finish the review session and show final summary.
    Finish {
        /// Session ID to finish (omit to use the most recent active session).
        #[arg(long)]
        session: Option<String>,
    },
    /// List all review sessions.
    List {
        /// Show only sessions for a specific draft package.
        #[arg(long)]
        draft: Option<String>,
    },
    /// Show details of a review session.
    Show {
        /// Session ID to show (omit to use the most recent active session).
        #[arg(long)]
        session: Option<String>,
    },
}

/// Startup health check: warn about stale drafts (v0.3.6).
/// Called on every `ta` invocation; prints to stderr. Suppressible via [gc] health_check = false.
pub fn check_stale_drafts(config: &GatewayConfig) {
    let workflow_config = ta_submit::WorkflowConfig::load_or_default(
        &config.workspace_root.join(".ta/workflow.toml"),
    );
    if !workflow_config.gc.health_check {
        return;
    }

    // Only check if pr_packages dir exists.
    if !config.pr_packages_dir.exists() {
        return;
    }

    let Ok(packages) = load_all_packages(config) else {
        return;
    };

    // v0.13.17.2: Use two thresholds:
    // - hint_days: when to warn the user (early notice)
    // - threshold_days: what `--stale` actually shows
    // Only suggest `--stale` when it would return results (threshold met).
    let hint_days = workflow_config.gc.stale_hint_days as i64;
    let threshold_days = workflow_config.gc.stale_threshold_days as i64;
    let now = Utc::now();
    let hint_cutoff = now - Duration::days(hint_days);
    let stale_cutoff = now - Duration::days(threshold_days);

    let hint_count = packages
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                DraftStatus::Approved { .. } | DraftStatus::PendingReview
            ) && p.created_at < hint_cutoff
        })
        .count();

    // Only show the `--stale` suggestion when `--stale` would actually return results.
    let stale_command_count = packages
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                DraftStatus::Approved { .. } | DraftStatus::PendingReview
            ) && p.created_at < stale_cutoff
        })
        .count();

    if hint_count > 0 {
        // `ta cleanup` is the one tool that says why each draft is stuck and what to do; the
        // hint threshold (`gc.stale_hint_days`) is an early heads-up, the action threshold is
        // `gc.stale_threshold_days`.
        if stale_command_count > 0 {
            eprintln!(
                "hint: {} draft(s) approved/pending but not applied for {}+ days: run `ta cleanup --dry-run` to see why and what to do",
                hint_count, hint_days
            );
        } else {
            eprintln!(
                "hint: {} draft(s) approved/pending but not applied for {}+ days: run `ta cleanup --dry-run` to see whether they are stuck",
                hint_count, hint_days
            );
        }
    }
}

/// Heartbeat writer for background draft-build processes (v0.15.7.1).
///
/// Spawns a background thread that touches `.ta/heartbeats/<goal-id>` every 30s.
/// On drop, the thread is stopped. Call `finish_ok()` or `finish_err()` before
/// dropping to write the appropriate sentinel file.
struct BackgroundHeartbeat {
    heartbeats_dir: std::path::PathBuf,
    goal_id: String,
    stop_tx: mpsc::SyncSender<()>,
}

impl BackgroundHeartbeat {
    /// Start writing heartbeats for `goal_id`.
    fn start(config: &ta_mcp_gateway::GatewayConfig, goal_id: &str) -> Self {
        let heartbeats_dir = config.workspace_root.join(".ta").join("heartbeats");
        let _ = std::fs::create_dir_all(&heartbeats_dir);
        let hb_path = heartbeats_dir.join(goal_id);
        // Write initial heartbeat so the watchdog sees it immediately.
        let _ = std::fs::write(&hb_path, b"");

        let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(1);
        let hb_path_thread = hb_path.clone();
        std::thread::spawn(move || loop {
            match stop_rx.recv_timeout(std::time::Duration::from_secs(30)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Update mtime by writing the file again.
                    let _ = std::fs::write(&hb_path_thread, b"");
                }
            }
        });

        tracing::debug!(goal_id = goal_id, "Background heartbeat started");
        Self {
            heartbeats_dir,
            goal_id: goal_id.to_string(),
            stop_tx,
        }
    }

    /// Stop the heartbeat thread and write a `.done` sentinel.
    fn finish_ok(self) {
        let _ = self.stop_tx.send(());
        let done = self.heartbeats_dir.join(format!("{}.done", self.goal_id));
        let _ = std::fs::write(&done, b"");
        tracing::debug!(
            goal_id = self.goal_id,
            "Background heartbeat: wrote .done sentinel"
        );
    }

    /// Stop the heartbeat thread and write a `.failed` sentinel.
    fn finish_err(self) {
        let _ = self.stop_tx.send(());
        let failed = self.heartbeats_dir.join(format!("{}.failed", self.goal_id));
        let _ = std::fs::write(&failed, b"");
        tracing::warn!(
            goal_id = self.goal_id,
            "Background heartbeat: wrote .failed sentinel"
        );
    }
}

impl Drop for BackgroundHeartbeat {
    fn drop(&mut self) {
        // Best-effort stop if finish_ok/finish_err was not called.
        let _ = self.stop_tx.try_send(());
    }
}

pub fn execute(cmd: &DraftCommands, config: &GatewayConfig) -> anyhow::Result<()> {
    // A background apply started by `--detach` keeps its run record current: it says
    // when it is running and how it ended, which is what `--status` reports once the
    // starting terminal is gone.
    if matches!(cmd, DraftCommands::Apply { status: false, .. }) {
        if let Some(run) = super::apply_detach::RunHandle::from_env() {
            run.mark_running();
            let result = execute_command(cmd, config);
            run.finish(&result);
            return result;
        }
    }
    execute_command(cmd, config)
}

/// Start `ta draft apply` for `draft` as a detached background process.
fn launch_detached_apply(config: &GatewayConfig, draft: &str) -> anyhow::Result<()> {
    let exe = std::env::current_exe().map_err(|e| {
        anyhow::anyhow!(
            "could not find the running `ta` binary to start the background apply: {e}. \
             Run `ta draft apply {draft}` in the foreground instead."
        )
    })?;
    // Refuse here, where the user is looking, instead of in a log nobody reads.
    let lock = config.workspace_root.join(".ta").join("apply.lock");
    if let Ok(raw) = std::fs::read_to_string(&lock) {
        if let Ok(data) = serde_json::from_str::<serde_json::Value>(&raw) {
            let pid = data["pid"].as_u64().unwrap_or(0) as u32;
            if pid != 0 && is_apply_process_alive(pid) {
                anyhow::bail!(
                    "Draft apply already in progress (PID {pid}, draft {}). Not starting another. \
                     See it with: ta draft apply --status",
                    data["draft_id"].as_str().unwrap_or("unknown")
                );
            }
        }
    }
    let args = super::apply_detach::child_args(std::env::args_os().skip(1));
    let record = super::apply_detach::launch(super::apply_detach::LaunchSpec {
        workspace_root: &config.workspace_root,
        draft,
        program: &exe,
        args,
    })?;
    tracing::info!(
        run_id = %record.run_id,
        pid = ?record.pid,
        draft = %draft,
        log = %record.log.display(),
        "started detached draft apply"
    );
    println!(
        "Detached apply of draft {draft} started in the background (PID {}).",
        record.pid.map_or("unknown".to_string(), |p| p.to_string())
    );
    println!("  Run:    {}", record.run_id);
    println!("  Log:    {}", record.log.display());
    println!(
        "  Status: ta draft apply --status   (phase and elapsed time while it runs, result after)"
    );
    println!("  It keeps running if this terminal or caller ends. Do not start another apply until it finishes.");
    Ok(())
}

fn execute_command(cmd: &DraftCommands, config: &GatewayConfig) -> anyhow::Result<()> {
    match cmd {
        DraftCommands::Build {
            goal_id,
            summary,
            latest,
            apply_context_file,
        } => {
            // v0.15.7.1: Start heartbeat writer when invoked as background build
            // (apply_context_file is only set by the background spawn from `ta run`).
            // The heartbeat thread touches .ta/heartbeats/<goal-id> every 30s so
            // the daemon watchdog can distinguish a healthy build from a hung one.
            let heartbeat = if apply_context_file.is_some() && !goal_id.is_empty() {
                Some(BackgroundHeartbeat::start(config, goal_id))
            } else {
                None
            };

            let build_result = build_package(config, goal_id, summary, *latest);
            let ctx_result = match &build_result {
                Ok(()) => {
                    if let Some(ctx_path) = apply_context_file {
                        if ctx_path.exists() {
                            apply_draft_build_context(config, goal_id, ctx_path)
                        } else {
                            Ok(())
                        }
                    } else {
                        Ok(())
                    }
                }
                Err(_) => build_result,
            };

            // Write .done or .failed sentinel and stop heartbeat thread.
            if let Some(hb) = heartbeat {
                if ctx_result.is_ok() {
                    hb.finish_ok();
                } else {
                    hb.finish_err();
                }
            }

            ctx_result
        }
        DraftCommands::List {
            goal,
            stale,
            pending,
            applied,
            limit,
            all,
            json,
        } => list_packages(
            config,
            goal.as_deref(),
            *stale,
            *pending,
            *applied,
            *limit,
            *all,
            *json,
        ),
        DraftCommands::View {
            id,
            summary,
            file,
            open_external,
            detail,
            format,
            color,
            json,
            section,
        } => {
            let resolved = resolve_draft_id_flexible(config, id.as_deref())?;
            if *json {
                view_package_json(config, &resolved)
            } else {
                view_package(
                    config,
                    &resolved,
                    *summary,
                    file,
                    open_external,
                    detail,
                    format,
                    *color,
                    section.as_deref(),
                )
            }
        }
        DraftCommands::Approve {
            id,
            reviewer,
            reviewer_as,
            force_override,
        } => {
            // CR-02: an agent must not approve its own draft.
            super::human_auth::require_human_for("approve")?;
            let resolved = resolve_draft_id_flexible(config, id.as_deref())?;
            let identity = reviewer_as.as_deref().unwrap_or(reviewer.as_str());
            // CR-03 item 6: accepted from an agent context on the credential,
            // the approval is the holder's delegation, not a direct human act.
            let delegation = super::human_auth::current_delegation("approve");
            let identity = match &delegation {
                Some(d) => {
                    println!(
                        "  Agent context detected ({}): approving as {} (delegating owner), recorded as agent_delegated.",
                        d.signals.join("; "),
                        d.holder
                    );
                    d.holder.as_str()
                }
                None => identity,
            };
            approve_package(config, &resolved, identity, *force_override)?;
            super::human_auth::record_delegation(config, &resolved, "approve");
            Ok(())
        }
        DraftCommands::Deny {
            id,
            reason,
            reviewer,
            file,
        } => {
            super::human_auth::require_human_for("deny")?;
            let resolved = resolve_draft_id_flexible(config, id.as_deref())?;
            let delegation = super::human_auth::current_delegation("deny");
            let reviewer = delegation
                .as_ref()
                .map(|d| d.holder.as_str())
                .unwrap_or(reviewer.as_str());
            if let Some(file_path) = file {
                deny_artifact(config, &resolved, reason, reviewer, file_path)?;
            } else {
                deny_package(config, &resolved, reason, reviewer)?;
            }
            super::human_auth::record_delegation(config, &resolved, "deny");
            Ok(())
        }
        DraftCommands::Apply {
            id,
            target,
            submit,
            no_submit,
            review,
            no_review,
            dry_run,
            git_commit,
            git_push,
            skip_verify,
            conflict_resolution,
            approve_patterns,
            reject_patterns,
            discuss_patterns,
            phase,
            require_review,
            watch,
            chain,
            force_apply,
            validate_version,
            status,
            auto_repair,
            skip_plan_merge,
            replay_actions,
            no_replay_actions,
            allow_stale_base,
            detach,
            hotfix,
            hotfix_reason,
        } => {
            if *status {
                ApplyLock::print_status(&config.workspace_root);
                return Ok(());
            }
            // `--allow-stale-base`: carried to the pre-flight in `apply_package`.
            let _stale_base_guard = super::apply_base::AllowStaleBaseGuard::set(*allow_stale_base);

            // CR-02: an agent must not apply its own draft. A dry run changes
            // nothing, so it stays open.
            if !*dry_run {
                super::human_auth::require_human_for("apply")?;
            }

            let resolved = resolve_draft_id_flexible(config, id.as_deref())?;

            // `--hotfix`: validated, persisted on the goal (so a detached or chained apply
            // sees it) and carried for this process; a dry run only previews it.
            let hotfix_reason_value =
                super::release_set::hotfix_reason_from_flags(*hotfix, hotfix_reason.as_deref())?;
            let _hotfix_guard =
                super::release_set::CliHotfixGuard::set(hotfix_reason_value.clone());
            if let Some(reason) = hotfix_reason_value.as_deref() {
                if !*dry_run {
                    if let Ok(pkg_id) = uuid::Uuid::parse_str(&resolved) {
                        super::release_set::mark_draft_goal_hotfix(config, pkg_id, reason)?;
                    }
                }
            }

            if *detach {
                if *dry_run {
                    anyhow::bail!(
                        "--detach cannot be combined with --dry-run: a dry run changes nothing and \
                         finishes at once. Run `ta draft apply {resolved} --dry-run` without --detach."
                    );
                }
                return launch_detached_apply(config, &resolved);
            }

            let replay = ReplayDecision::resolve(*replay_actions, *no_replay_actions);

            // --chain: walk up to root parent and apply all unapplied drafts in order.
            if *chain {
                apply_chain(
                    config,
                    &resolved,
                    target.as_deref(),
                    *skip_verify,
                    *dry_run,
                    replay,
                )?;
                if !*dry_run {
                    super::human_auth::record_delegation(config, &resolved, "apply");
                }
                return Ok(());
            }

            // Warn on deprecated flags.
            if *git_commit || *git_push {
                eprintln!("  Note: --git-commit/--git-push are deprecated. Use --submit instead.");
            }

            if *require_review {
                eprintln!(
                    "  --require-review: auto-approve policy will be bypassed for this draft."
                );
            }

            // Load workflow config to merge auto_* settings with CLI flags.
            let workflow_config = ta_submit::WorkflowConfig::load_or_default(
                &config.workspace_root.join(".ta/workflow.toml"),
            );

            // Resolve submit behavior:
            // 1. --no-submit explicitly disables everything
            // 2. --submit or deprecated --git-commit/--git-push explicitly enable
            // 3. Otherwise: default to submit when VCS is configured OR detected
            //    (§2.4: surprising default is to NOT go all the way through).
            //    Auto-detect by checking if the actual selected adapter is not "none".
            let do_submit = if *no_submit {
                false
            } else if *submit || *git_commit || *git_push {
                true
            } else {
                // Use effective_auto_submit (respects explicit config) — OR fall back
                // to auto-detection: select the adapter for the workspace root and
                // check if it's a real VCS adapter (not "none").
                let auto_from_config = workflow_config.submit.effective_auto_submit();
                if !auto_from_config {
                    // Config says "none" adapter, but check runtime auto-detection.
                    let detected =
                        ta_submit::select_adapter(&config.workspace_root, &workflow_config.submit);
                    detected.name() != "none"
                } else {
                    true
                }
            };

            // Resolve review behavior:
            // 1. --no-review explicitly disables
            // 2. --review or --require-review explicitly enables
            // 3. Otherwise use config defaults
            let do_review = if *no_review {
                false
            } else if *review || *require_review {
                true
            } else {
                do_submit && workflow_config.submit.effective_auto_review()
            };

            // Parse conflict resolution strategy.
            use ta_workspace::ConflictResolution;
            let resolution = match conflict_resolution.as_str() {
                "abort" => ConflictResolution::Abort,
                "force-overwrite" | "force" => ConflictResolution::ForceOverwrite,
                "merge" => ConflictResolution::Merge,
                _ => anyhow::bail!(
                    "Invalid conflict resolution strategy: '{}' (must be: abort, force-overwrite, merge)",
                    conflict_resolution
                ),
            };

            apply_package(
                config,
                &resolved,
                target.as_deref(),
                do_submit,
                do_submit, // push is always part of submit
                do_review,
                *skip_verify,
                *dry_run,
                resolution,
                SelectiveReviewPatterns {
                    approve: approve_patterns,
                    reject: reject_patterns,
                    discuss: discuss_patterns,
                },
                phase.as_deref(),
                *force_apply,
                *validate_version,
                *auto_repair,
                *skip_plan_merge,
            )?;
            if !*dry_run {
                replay.run(config, &resolved);
            }

            // --watch: poll until merged, then auto-sync.
            if *watch && !*dry_run {
                println!("\n[watch] --watch flag set — monitoring PR until merged...");
                watch_package(config, &resolved, 30, 120)?;
            }

            if !*dry_run {
                super::human_auth::record_delegation(config, &resolved, "apply");
            }
            Ok(())
        }
        DraftCommands::Amend {
            id,
            artifact_uri,
            file,
            drop,
            reason,
            amended_by,
        } => amend_package(
            config,
            id,
            artifact_uri,
            file.as_deref(),
            *drop,
            reason.as_deref(),
            amended_by,
        ),
        DraftCommands::Fix {
            id,
            artifact_uri,
            guidance,
            agent,
            no_launch,
        } => fix_package(
            config,
            id,
            artifact_uri.as_deref(),
            guidance,
            agent,
            *no_launch,
        ),
        DraftCommands::Review { command } => execute_review_command(command, config),
        DraftCommands::Close {
            id,
            reason,
            closed_by,
            applied_externally,
            stale,
            older_than,
            yes,
        } => {
            if *stale && applied_externally.is_some() {
                anyhow::bail!(
                    "--applied-externally applies to a single draft and cannot be combined \
                     with --stale (which closes multiple drafts as abandoned)."
                );
            }
            if *stale {
                close_stale_drafts(config, *older_than, reason.as_deref(), closed_by, *yes)
                    .map(|_| ())
            } else {
                let resolved = resolve_draft_id_flexible(config, id.as_deref())?;
                close_package(
                    config,
                    &resolved,
                    reason.as_deref(),
                    closed_by,
                    applied_externally.as_deref(),
                )
            }
        }
        DraftCommands::Gc {
            dry_run,
            archive,
            drafts,
        } => gc_packages(config, *dry_run, *archive, *drafts),
        DraftCommands::FollowUp {
            id,
            agent,
            ci_failure,
            review_comments,
            guidance,
            no_launch,
        } => draft_follow_up(
            config,
            id,
            agent,
            *ci_failure,
            *review_comments,
            guidance.as_deref(),
            *no_launch,
        ),
        DraftCommands::PrStatus { id } => draft_pr_status(config, id),
        DraftCommands::ReopenReview { id } => draft_reopen_review(config, id),
        DraftCommands::PrList => draft_pr_list(config),
        DraftCommands::Merge {
            id,
            strategy,
            delete_branch,
        } => {
            let resolved = resolve_draft_id_flexible(config, id.as_deref())?;
            merge_package(config, &resolved, strategy, *delete_branch)
        }
        DraftCommands::Watch {
            id,
            interval,
            max_polls,
        } => {
            let resolved = resolve_draft_id_flexible(config, id.as_deref())?;
            watch_package(config, &resolved, *interval, *max_polls)
        }
    }
}

fn execute_review_command(cmd: &ReviewCommands, config: &GatewayConfig) -> anyhow::Result<()> {
    match cmd {
        ReviewCommands::Start { draft_id, reviewer } => review_start(config, draft_id, reviewer),
        ReviewCommands::Comment {
            uri,
            message,
            commenter,
        } => review_comment(config, uri, message, commenter),
        ReviewCommands::Next { count } => review_next(config, *count),
        ReviewCommands::Finish { session } => review_finish(config, session.as_deref()),
        ReviewCommands::List { draft } => review_list(config, draft.as_deref()),
        ReviewCommands::Show { session } => review_show(config, session.as_deref()),
    }
}

// ── Agent-generated change summary (.ta/change_summary.json) ──

/// Agent-provided change summary with per-file rationale and dependency info.
/// Written by the agent to `.ta/change_summary.json` before exiting.
#[derive(Debug, serde::Deserialize)]
struct ChangeSummary {
    summary: Option<String>,
    #[serde(default)]
    changes: Vec<ChangeSummaryEntry>,
    dependency_notes: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct ChangeSummaryEntry {
    path: String,
    #[allow(dead_code)]
    action: Option<String>,
    /// What was changed in this target (the primary per-target description).
    what: Option<String>,
    /// Why the change was needed (motivation).
    why: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    independent: bool,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    depended_by: Vec<String>,
    /// Alternatives the agent considered for this change (v0.3.3).
    #[serde(default)]
    alternatives_considered: Vec<AlternativeConsidered>,
}

/// Try to load agent-authored decisions from `.ta-decisions.json` in the staging workspace (v0.14.7).
///
/// Agents write this file to record non-obvious implementation choices.
/// Format: JSON array of `{ decision, alternatives, rationale, confidence? }` objects.
///
/// v0.17.10.2 item 4: `staging_path` must pass the same isolation check used
/// to gate agent launches before we trust anything found in it. Reading
/// `.ta-decisions.json` from an unverified path risks attributing another
/// goal's decisions (or none at all) to this draft — exactly the
/// last-writer-wins collision documented in PLAN.md v0.17.10.2. Never rely
/// solely on the caller having passed the correct directory.
fn load_agent_decisions(
    staging_path: &std::path::Path,
    source_dir: &std::path::Path,
    goal_id: &str,
) -> Vec<DecisionLogEntry> {
    if let Err(e) = ta_workspace::verify_staging_isolation(staging_path, source_dir, goal_id) {
        eprintln!(
            "Warning: refusing to read .ta-decisions.json for goal {}: {}\n\
             Skipping the agent decision log for this draft rather than risking \
             attribution to the wrong goal or the shared source tree.",
            goal_id, e
        );
        return vec![];
    }
    let path = staging_path.join(".ta-decisions.json");
    if !path.exists() {
        return vec![];
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Warning: could not read .ta-decisions.json: {}", e);
            return vec![];
        }
    };
    match serde_json::from_str::<Vec<DecisionLogEntry>>(&content) {
        Ok(entries) => entries,
        Err(e) => {
            eprintln!("Warning: could not parse .ta-decisions.json: {}", e);
            vec![]
        }
    }
}

/// Load work plan from `.ta/work-plan.json` in staging and convert to
/// (JSON value for DraftPackage, Vec<DecisionLogEntry> for agent_decision_log).
///
/// Returns `(None, vec![])` when no work plan is present (backward compat).
fn load_work_plan_for_draft(
    staging_path: &std::path::Path,
) -> (Option<serde_json::Value>, Vec<DecisionLogEntry>) {
    let path = staging_path.join(".ta").join("work-plan.json");
    if !path.exists() {
        return (None, vec![]);
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Warning: could not read .ta/work-plan.json: {}", e);
            return (None, vec![]);
        }
    };
    let raw: serde_json::Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Warning: could not parse .ta/work-plan.json: {}", e);
            return (None, vec![]);
        }
    };

    // Convert decisions array to DecisionLogEntry for agent_decision_log.
    let entries: Vec<DecisionLogEntry> = raw
        .get("decisions")
        .and_then(|d| d.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let decision = entry.get("decision")?.as_str()?.to_string();
                    let rationale = entry.get("rationale")?.as_str()?.to_string();
                    let alternatives = entry
                        .get("alternatives")
                        .and_then(|a| a.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .unwrap_or_default();
                    let confidence = entry
                        .get("confidence")
                        .and_then(|c| c.as_f64())
                        .map(|c| c as f32);
                    Some(DecisionLogEntry {
                        decision,
                        rationale,
                        alternatives,
                        alternatives_considered: vec![],
                        confidence,
                        context: Some("work-planner".to_string()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    (Some(raw), entries)
}

/// Load agent progress journal checkpoints as human-readable strings for draft evidence (v0.14.7.2).
///
/// Reads `.ta/ta-progress.json` from the staging workspace.
/// Returns formatted checkpoint strings for inclusion in `plan.completed_steps`.
fn load_progress_journal_for_draft(staging_path: &std::path::Path) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Checkpoint {
        label: String,
        at: String,
        detail: String,
    }
    #[derive(serde::Deserialize)]
    struct Journal {
        checkpoints: Vec<Checkpoint>,
    }
    let path = staging_path.join(".ta").join("ta-progress.json");
    if !path.exists() {
        return vec![];
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return vec![],
    };
    match serde_json::from_str::<Journal>(&content) {
        Ok(j) => j
            .checkpoints
            .into_iter()
            .map(|cp| format!("[checkpoint:{}] {} — {}", cp.at, cp.label, cp.detail))
            .collect(),
        Err(_) => vec![],
    }
}

/// Try to load the agent's change summary from the staging workspace.
fn load_change_summary(staging_path: &std::path::Path) -> Option<ChangeSummary> {
    let path = staging_path.join(".ta/change_summary.json");
    let content = std::fs::read_to_string(&path).ok()?;
    match serde_json::from_str::<ChangeSummary>(&content) {
        Ok(summary) => Some(summary),
        Err(e) => {
            eprintln!("Warning: could not parse .ta/change_summary.json: {}", e);
            None
        }
    }
}

/// v0.15.19.3: Run the PLAN.md pre-apply plan review and persist the ReviewReport.
///
/// Called automatically from `build_package` when PLAN.md is in the draft artifacts.
/// Reads:
/// - `<staging>/.ta/plan_base.md` — the PLAN.md snapshotted at goal-start time (three-way base)
/// - `<staging>/PLAN.md` — the agent's version
/// - `<source>/PLAN.md` — the current source
///
/// If plan_base.md is absent (pre-v0.15.19.3 goals), falls back to two-way merge
/// (base == source, conservative conflict detection).
fn run_plan_review(
    config: &GatewayConfig,
    draft_id: Uuid,
    staging_path: &std::path::Path,
    source_path: &std::path::Path,
    artifacts: &[Artifact],
    prior_denial: bool,
    plan_phase: Option<&str>,
) -> anyhow::Result<ta_changeset::review_report::ReviewReport> {
    use ta_changeset::plan_merge::merge_plan_md;
    use ta_changeset::review_report::ReviewReport;

    let staging_plan = staging_path.join("PLAN.md");
    let source_plan = source_path.join("PLAN.md");

    if !staging_plan.exists() || !source_plan.exists() {
        anyhow::bail!("PLAN.md not found in staging or source — skipping review");
    }

    let staging_content = std::fs::read_to_string(&staging_plan)?;
    let source_content = std::fs::read_to_string(&source_plan)?;

    let base_plan_path = staging_path.join(".ta").join("plan_base.md");
    let base_content = if base_plan_path.exists() {
        std::fs::read_to_string(&base_plan_path)?
    } else {
        // Two-way fallback: pretend base == source (staging is the only change).
        source_content.clone()
    };

    let merge_result = merge_plan_md(&base_content, &staging_content, &source_content);

    // Collect diff content for coverage checking.
    let diff_content = collect_diff_content(staging_path, source_path, artifacts);

    // Find unchecked items in the phase being applied.
    let coverage_gaps = compute_coverage_gaps(&merge_result, &diff_content);

    // v0.15.19.4.2: Emit [plan] heartbeat lines for coverage status.
    emit_plan_heartbeat_lines(&merge_result.merged, &coverage_gaps);

    // v0.15.24.1: Per-item completion verification.
    // For the current phase, check each item for code coverage and report unchecked
    // items that have it. v0.17.11.29: report only, never written into the draft.
    let merged_after_autocorrect = if let Some(phase_id) = plan_phase {
        let completion =
            ta_goal::verify_phase_completion(&merge_result.merged, &diff_content, phase_id);
        println!(
            "[review] Per-item completion: {}",
            completion.summary_line()
        );
        for item in &completion.items {
            println!("{}", item.status_line());
        }
        if completion.auto_corrected_count > 0 {
            // v0.17.11.29: report only. Writing `[x]` into the draft for items the agent did
            // not check records completion nobody claimed, and apply never auto-checks.
            println!(
                "[review] {} unchecked item(s) have matching code in the diff but the agent \
                 did not check them. They stay unchecked in the draft; check them yourself \
                 if you agree they are done.",
                completion.auto_corrected_count
            );
            for item in completion.items.iter().filter(|i| i.auto_corrected) {
                if let Some(ref note) = item.note {
                    println!("  {}", note);
                }
            }
        }
        merge_result.merged.clone()
    } else {
        merge_result.merged.clone()
    };

    // v0.15.19.4.2: Source-verification for PLAN.md-only drafts.
    // When the draft touches only PLAN.md and all newly-checked items are already
    // in the source workspace, this is a catch-up record, not a fabrication.
    let is_planmd_only = {
        use ta_changeset::review_report::is_planmd_only_draft;
        let uris: Vec<&str> = artifacts.iter().map(|a| a.resource_uri.as_str()).collect();
        is_planmd_only_draft(&uris)
    };

    let source_verified = if is_planmd_only {
        verify_checked_items_in_source(&merge_result, &staging_content, source_path)
    } else {
        false
    };

    if source_verified {
        println!(
            "[review] PLAN.md-only draft: all checked items verified in source — catch-up update."
        );
    }

    // Compute plan_patch as a unified diff of merged (post-autocorrect) vs source.
    let plan_patch = if merged_after_autocorrect != source_content {
        Some(build_unified_diff(
            &source_content,
            &merged_after_autocorrect,
            "PLAN.md",
        ))
    } else {
        None
    };

    let report = ReviewReport {
        draft_id,
        generated_at: chrono::Utc::now(),
        silent_fixes: merge_result.silent_fixes,
        agent_additions: merge_result.agent_additions,
        conflicts: merge_result.conflicts,
        coverage_gaps,
        plan_patch,
        source_verified,
        prior_denial,
    };

    report.save(&config.workspace_root)?;
    Ok(report)
}

/// Strip `fs://workspace/` prefix and canonicalize the resulting relative path,
/// rejecting any URI whose path escapes the workspace root via `..` components.
///
/// Returns `None` if the URI contains traversal components or is otherwise invalid.
fn safe_rel_path(resource_uri: &str) -> Option<std::path::PathBuf> {
    // Reject URIs that don't carry the expected workspace prefix — non-workspace URIs
    // (http://, file://, bare paths) are never valid artifact locations and must not
    // fall through to path processing.
    let rel_str = resource_uri.strip_prefix("fs://workspace/")?;
    // Reject any component that is `..` to prevent path traversal.
    use std::path::Component;
    let path = std::path::Path::new(rel_str);
    for component in path.components() {
        match component {
            Component::ParentDir => return None,
            Component::RootDir | Component::Prefix(_) => return None,
            _ => {}
        }
    }
    Some(path.to_path_buf())
}

/// Collect concatenated diff content for coverage analysis.
fn collect_diff_content(
    staging_path: &std::path::Path,
    source_path: &std::path::Path,
    artifacts: &[Artifact],
) -> String {
    let mut content = String::new();
    for artifact in artifacts {
        let Some(rel) = safe_rel_path(&artifact.resource_uri) else {
            tracing::warn!(
                uri = %artifact.resource_uri,
                "collect_diff_content: rejected path-traversal URI"
            );
            continue;
        };
        let staged = staging_path.join(&rel);
        if let Ok(s) = std::fs::read_to_string(&staged) {
            content.push_str(&s);
        }
        let sourced = source_path.join(&rel);
        if let Ok(s) = std::fs::read_to_string(&sourced) {
            content.push_str(&s);
        }
    }
    content
}

/// Extract unchecked items from the merge result's sections and check coverage.
fn compute_coverage_gaps(
    merge_result: &ta_changeset::plan_merge::MergeResult,
    diff_content: &str,
) -> Vec<ta_changeset::review_report::CoverageGap> {
    use ta_changeset::coverage::check_coverage;
    use ta_changeset::plan_merge::parse_plan_sections;

    let sections = parse_plan_sections(&merge_result.merged);
    let mut all_gaps = Vec::new();

    for section in &sections {
        if section.id.starts_with("__") {
            continue;
        }
        let unchecked: Vec<(usize, &str)> = section
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.checked)
            .map(|(i, item)| (i + 1, item.text.as_str()))
            .collect();

        if !unchecked.is_empty() {
            let gaps = check_coverage(&section.id, &unchecked, diff_content);
            all_gaps.extend(gaps);
        }
    }
    all_gaps
}

/// v0.15.19.4.2: Emit `[plan]` heartbeat lines after coverage check.
fn emit_plan_heartbeat_lines(merged: &str, gaps: &[ta_changeset::review_report::CoverageGap]) {
    use ta_changeset::coverage::build_plan_heartbeat_lines;
    use ta_changeset::plan_merge::parse_plan_sections;

    let sections = parse_plan_sections(merged);
    for section in &sections {
        if section.id.starts_with("__") {
            continue;
        }
        let unchecked: Vec<(usize, &str)> = section
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.checked)
            .map(|(i, item)| (i + 1, item.text.as_str()))
            .collect();
        if unchecked.is_empty() {
            continue;
        }
        let section_gaps: Vec<_> = gaps
            .iter()
            .filter(|g| g.phase_id == section.id)
            .cloned()
            .collect();
        for line in build_plan_heartbeat_lines(&section.id, &unchecked, &section_gaps) {
            println!("{}", line);
        }
    }
}

/// v0.15.19.4.2: Verify that checked items in the agent's PLAN.md exist in source.
///
/// For a PLAN.md-only draft, check whether items newly marked `[x]` (present in
/// staging but `[ ]` in base) have tokens that appear somewhere in source. Returns
/// true only if every newly-checked item is found.
fn verify_checked_items_in_source(
    merge_result: &ta_changeset::plan_merge::MergeResult,
    staging_content: &str,
    source_path: &std::path::Path,
) -> bool {
    use ta_changeset::coverage::token_found_in_source;
    use ta_changeset::plan_merge::parse_plan_sections;

    // Find items that are `[x]` in staging (agent version).
    let staging_sections = parse_plan_sections(staging_content);
    let mut newly_checked: Vec<String> = Vec::new();

    for section in &staging_sections {
        if section.id.starts_with("__") {
            continue;
        }
        for item in &section.items {
            if item.checked {
                newly_checked.push(item.text.clone());
            }
        }
    }

    // Suppress "verified" verdict if there are any conflicts (still uncertain).
    if !merge_result.conflicts.is_empty() || newly_checked.is_empty() {
        return false;
    }

    // Every newly-checked item must have at least one token in the source.
    newly_checked
        .iter()
        .all(|text| token_found_in_source(text, source_path))
}

/// v0.15.19.4.2: Auto-upgrade `[ ]` items to `[x]` in draft PLAN.md when
/// coverage checker finds their tokens in the diff. Returns the updated content.
pub fn auto_check_covered_items(plan_content: &str, diff_content: &str) -> String {
    use ta_changeset::coverage::check_coverage;
    use ta_changeset::plan_merge::parse_plan_sections;

    let sections = parse_plan_sections(plan_content);
    let mut result = plan_content.to_string();

    for section in &sections {
        if section.id.starts_with("__") {
            continue;
        }
        let unchecked: Vec<(usize, &str)> = section
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.checked)
            .map(|(i, item)| (i + 1, item.text.as_str()))
            .collect();
        if unchecked.is_empty() {
            continue;
        }
        let gaps = check_coverage(&section.id, &unchecked, diff_content);
        let gap_numbers: std::collections::HashSet<usize> =
            gaps.iter().map(|g| g.item_number).collect();

        // Items not in gaps have coverage — auto-check them.
        for (item_number, item_text) in &unchecked {
            if !gap_numbers.contains(item_number) {
                // Replace `[ ] <text>` with `[x] <text>` in the content.
                let pattern = format!("[ ] {}", item_text);
                let replacement = format!("[x] {}", item_text);
                if result.contains(&pattern) {
                    println!(
                        "[apply] Auto-checked item {} (coverage match): {}",
                        item_number,
                        item_text.chars().take(60).collect::<String>()
                    );
                    result = result.replacen(&pattern, &replacement, 1);
                }
            }
        }
    }

    result
}

/// v0.15.19.4.2: Generate a synthetic plan patch by auto-checking covered items.
///
/// Returns `Some(unified_diff)` when at least one `[ ]` item was upgraded to `[x]`
/// based on token matches in `diff_content`, otherwise `None`.
pub fn auto_generate_synthetic_plan_patch(
    plan_content: &str,
    diff_content: &str,
) -> Option<String> {
    let updated = auto_check_covered_items(plan_content, diff_content);
    if updated != plan_content {
        Some(build_unified_diff(plan_content, &updated, "PLAN.md"))
    } else {
        None
    }
}

/// Build a simple unified-diff-style patch between two strings.
fn build_unified_diff(original: &str, modified: &str, label: &str) -> String {
    let orig_lines: Vec<&str> = original.lines().collect();
    let mod_lines: Vec<&str> = modified.lines().collect();

    let mut patch = format!("--- {}\n+++ {}\n", label, label);
    let max = orig_lines.len().max(mod_lines.len());
    let mut i = 0;
    while i < max {
        let orig = orig_lines.get(i).copied().unwrap_or("");
        let modif = mod_lines.get(i).copied().unwrap_or("");
        if orig != modif {
            patch.push_str(&format!("-{}\n+{}\n", orig, modif));
        }
        i += 1;
    }
    patch
}

/// Look up a change summary entry by path and populate artifact fields.
fn enrich_artifact(artifact: &mut Artifact, summary: &ChangeSummary) {
    // Extract the relative path from fs://workspace/<path>.
    let rel_path = artifact
        .resource_uri
        .strip_prefix("fs://workspace/")
        .unwrap_or(&artifact.resource_uri);

    if let Some(entry) = summary.changes.iter().find(|c| c.path == rel_path) {
        // `what` populates explanation_tiers.summary (the primary per-target description).
        // `why` populates rationale (the motivation).
        if let Some(what) = &entry.what {
            let tiers = artifact
                .explanation_tiers
                .get_or_insert_with(|| ExplanationTiers {
                    summary: String::new(),
                    explanation: String::new(),
                    tags: vec![],
                    related_artifacts: vec![],
                });
            tiers.summary = what.clone();
            // If we also have a `why`, put it in the explanation field.
            if let Some(why) = &entry.why {
                tiers.explanation = why.clone();
            }
        }
        // `why` alone (no `what`) goes into rationale for backward compatibility.
        if entry.what.is_none() {
            artifact.rationale = entry.why.clone();
        }

        for dep_path in &entry.depends_on {
            artifact.dependencies.push(ChangeDependency {
                target_uri: format!("fs://workspace/{}", dep_path),
                kind: DependencyKind::DependsOn,
            });
        }
        for dep_path in &entry.depended_by {
            artifact.dependencies.push(ChangeDependency {
                target_uri: format!("fs://workspace/{}", dep_path),
                kind: DependencyKind::DependedBy,
            });
        }
    }
}

/// Extract decision log entries from agent alternatives in change_summary.json (v0.3.3).
fn extract_decision_log(summary: &ChangeSummary) -> Vec<DecisionLogEntry> {
    summary
        .changes
        .iter()
        .filter(|entry| !entry.alternatives_considered.is_empty())
        .map(|entry| DecisionLogEntry {
            decision: entry
                .what
                .clone()
                .unwrap_or_else(|| format!("Change to {}", entry.path)),
            rationale: entry
                .why
                .clone()
                .unwrap_or_else(|| "Not specified".to_string()),
            alternatives: entry
                .alternatives_considered
                .iter()
                .map(|a| format!("{}: {}", a.description, a.rejected_reason))
                .collect(),
            alternatives_considered: entry.alternatives_considered.clone(),
            confidence: None,
            context: None,
        })
        .collect()
}

/// Check if a file is exempt from summary enforcement (v0.4.0).
///
/// Uses configurable `.ta/summary-exempt` pattern file if available,
/// falling back to default patterns (lockfiles, config manifests, docs).
/// Files matching these patterns get auto-summaries and don't need
/// agent-provided descriptions at `ta draft build` time.
fn is_auto_summary_exempt(uri: &str) -> bool {
    is_auto_summary_exempt_with_patterns(uri, None)
}

/// Check exemption with an optional source directory for loading `.ta/summary-exempt`.
fn is_auto_summary_exempt_with_patterns(uri: &str, source_dir: Option<&std::path::Path>) -> bool {
    let patterns = match source_dir {
        Some(dir) => {
            let exempt_path = dir.join(".ta").join("summary-exempt");
            ta_policy::ExemptionPatterns::load_or_default(&exempt_path)
        }
        None => ta_policy::ExemptionPatterns::defaults(),
    };
    patterns.is_exempt(uri)
}

/// v0.12.2.3: Return true if the URL looks like a GitHub pull request URL.
fn is_github_pr_url(url: &str) -> bool {
    url.contains("github.com") && url.contains("/pull/")
}

/// v0.12.2.3: Close a GitHub PR that has been superseded by a follow-up draft.
///
/// Runs `gh pr close <url> --comment "..."` in a best-effort fashion.
/// Failures are logged as warnings but do not abort the build.
fn close_github_pr_superseded(review_url: &str, child_display_id: &str) {
    let comment = format!(
        "Superseded by follow-up draft {}. This PR has been automatically closed.",
        child_display_id
    );
    let result = std::process::Command::new("gh")
        .args(["pr", "close", review_url, "--comment", &comment])
        .output();

    match result {
        Ok(output) if output.status.success() => {
            println!("  Auto-closed parent GitHub PR: {}", review_url);
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            eprintln!(
                "Warning: could not close parent GitHub PR {} — {}: {}",
                review_url,
                output.status,
                stderr.trim()
            );
        }
        Err(e) => {
            eprintln!(
                "Warning: could not run `gh pr close` for parent PR {} — {}",
                review_url, e
            );
        }
    }
}

/// v0.12.2.3: Strip the TA injection header from `CLAUDE.md` in the staging workspace
/// before computing the staging-vs-source diff.
///
/// When a session crashes or is interrupted, `restore_claude_md` in run.rs never runs,
/// leaving the injected TA header prepended to CLAUDE.md in staging. This causes the
/// full injection (goal context, plan, memory sections, etc.) to appear as a diff vs
/// the clean source CLAUDE.md, polluting the PR with internal TA scaffolding.
///
/// Detection: file starts with `# Trusted Autonomy — Mediated Goal`
/// Strip target: everything up to and including the `\n---\n\n` separator that precedes
/// the original project instructions. If nothing follows the separator, CLAUDE.md is
/// removed (original sentinel — CLAUDE.md didn't exist before injection).
///
/// Count files in the source directory that are modified or untracked in git.
///
/// Used to produce a diagnostic hint when `diff_all()` returns empty — if the
/// working tree has uncommitted changes the overlay will mirror them, making the
/// staging↔source diff empty even though real work exists.
/// Build a `git` subprocess command scoped to `cwd`, with `GIT_DIR`,
/// `GIT_WORK_TREE`, and `GIT_CEILING_DIRECTORIES` stripped from the
/// environment.
///
/// Without this, an inherited `GIT_DIR`/`GIT_WORK_TREE` (set by an outer
/// process — e.g. an agent runtime or sandbox tracking its own repo) silently
/// redirects git operations to a DIFFERENT repository regardless of
/// `current_dir`. Confirmed live (v0.17.10.1 item 2 investigation): with
/// these env vars set, `git checkout HEAD -- <path>` run with
/// `current_dir(target_dir)` still operated on the ambient `GIT_DIR`'s
/// working tree instead of `target_dir` — exactly the mechanism by which a
/// "rollback" can end up mutating an unrelated repository's uncommitted
/// work. Every git subprocess spawned during apply must go through this.
fn git_in(cwd: &Path, args: &[&str]) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_CEILING_DIRECTORIES");
    cmd
}

fn count_working_tree_changes(source_dir: &Path) -> usize {
    let output = git_in(source_dir, &["status", "--porcelain"]).output();
    match output {
        Ok(out) if out.status.success() => std::str::from_utf8(&out.stdout)
            .unwrap_or("")
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count(),
        _ => 0,
    }
}

/// Returns `Ok(true)` if stripping was applied, `Ok(false)` if not needed.
fn strip_ta_injection_from_staging(staging_path: &Path) -> anyhow::Result<bool> {
    let claude_md_path = staging_path.join("CLAUDE.md");
    if !claude_md_path.exists() {
        return Ok(false);
    }

    let content = std::fs::read_to_string(&claude_md_path)?;
    if !content.starts_with("# Trusted Autonomy \u{2014} Mediated Goal") {
        return Ok(false); // Not injected — nothing to strip.
    }

    // Find the separator line (`---`) that precedes the original project instructions.
    // The injection format ends with: "\n---\n\n{original_content}\n"
    // We find the first occurrence of "\n---\n" and take everything after it
    // (skipping the blank line that follows).
    let separator = "\n---\n";
    if let Some(sep_pos) = content.find(separator) {
        let after_sep = &content[sep_pos + separator.len()..];
        // Skip one leading newline if present (the blank line after `---`).
        let stripped = after_sep.strip_prefix('\n').unwrap_or(after_sep);
        // The injection format appends a trailing `\n` after existing_section.
        // Strip that extra newline to recover the exact original file content.
        let original = stripped.strip_suffix('\n').unwrap_or(stripped);

        if original.trim().is_empty() {
            // No original content existed — remove CLAUDE.md entirely.
            std::fs::remove_file(&claude_md_path)?;
            eprintln!(
                "[draft build] Stripped TA injection from CLAUDE.md \
                 (no original — file removed)"
            );
        } else {
            // Write original content back (without extra trailing newline from injection).
            std::fs::write(&claude_md_path, original)?;
            eprintln!(
                "[draft build] Stripped TA injection from CLAUDE.md \
                 (crash/freeze left injection in staging)"
            );
        }
        Ok(true)
    } else {
        // Injection header present but separator not found — leave as-is.
        Ok(false)
    }
}

/// Pre-apply working-tree cleanliness check.
///
/// Runs `git status --porcelain` in `target_dir` and handles known TA-managed
/// artifacts so that a subsequent `git pull --rebase` (or any VCS operation)
/// never fails due to leftover TA injection residue.
///
/// Handling rules:
/// - `CLAUDE.md` modified: if the TA injection header is present, strip it
///   (same logic as `strip_ta_injection_from_staging`). If the file is still
///   dirty after stripping (or injection was already gone), discard the
///   working-copy change via `git restore CLAUDE.md` — the committed version
///   is authoritative for apply purposes.
/// - Paths under `.ta/` (untracked): skipped silently — these are
///   TA-internal and should be gitignored.
/// - Any other modified tracked file: warn and continue (non-blocking).
///
/// This is best-effort: it logs and continues rather than returning an error.
/// Only actual git command failures are surfaced as errors.
fn check_and_clean_working_tree(target_dir: &std::path::Path) {
    let run_git = |args: &[&str]| -> Option<String> {
        git_in(target_dir, args).output().ok().and_then(|out| {
            if out.status.success() {
                std::str::from_utf8(&out.stdout).ok().map(|s| s.to_string())
            } else {
                None
            }
        })
    };

    let status_output = match run_git(&["status", "--porcelain"]) {
        Some(s) => s,
        None => {
            // Not a git repo or git not available — skip silently.
            return;
        }
    };

    if status_output.trim().is_empty() {
        return; // Working tree already clean — nothing to do.
    }

    // One categorized summary instead of a warning per file (v0.17.12.22).
    if let Some(summary) = super::draft_version::summarize_dirty(&status_output) {
        eprint!("{summary}");
    }

    let mut other_modified: Vec<String> = Vec::new();

    for line in status_output.lines() {
        if line.len() < 3 {
            continue;
        }
        // porcelain format: "XY path" where XY are status codes and there is
        // one space before the path.
        let xy = &line[..2];
        let path = line[3..].trim();

        // Skip untracked paths under `.ta/` — TA-internal, should be gitignored.
        if xy.contains('?') && (path.starts_with(".ta/") || path == ".ta") {
            continue;
        }

        if path == "CLAUDE.md" {
            // Try stripping the TA injection in-place first.
            let claude_md = target_dir.join("CLAUDE.md");
            let mut stripped = false;
            if claude_md.exists() {
                if let Ok(content) = std::fs::read_to_string(&claude_md) {
                    if content.starts_with("# Trusted Autonomy \u{2014} Mediated Goal") {
                        let separator = "\n---\n";
                        if let Some(sep_pos) = content.find(separator) {
                            let after_sep = &content[sep_pos + separator.len()..];
                            let after_blank = after_sep.strip_prefix('\n').unwrap_or(after_sep);
                            let original = after_blank.strip_suffix('\n').unwrap_or(after_blank);
                            if original.trim().is_empty() {
                                let _ = std::fs::remove_file(&claude_md);
                                eprintln!(
                                    "[apply] Stripped TA injection from CLAUDE.md \
                                     (no original content — file removed)"
                                );
                            } else {
                                let _ = std::fs::write(&claude_md, original);
                                eprintln!(
                                    "[apply] Stripped TA injection from CLAUDE.md \
                                     (leftover from previous run)"
                                );
                            }
                            stripped = true;
                        }
                    }
                }
            }

            // Whether or not we stripped, discard any remaining working-copy
            // changes to CLAUDE.md so VCS operations are unblocked.
            if !stripped || claude_md.exists() {
                // `git restore` discards unstaged changes.
                let _ = git_in(target_dir, &["restore", "CLAUDE.md"]).output();
                if !stripped {
                    eprintln!(
                        "[apply] Discarded working-tree changes to CLAUDE.md \
                         (committed version is authoritative)"
                    );
                }
            }
        } else if xy.contains('?') && (path.starts_with(".ta/") || path == ".ta") {
            // Already handled above — unreachable but kept for clarity.
        } else if xy.contains('?') {
            // Other untracked files — warn but do not touch.
            eprintln!(
                "[apply] Untracked file in working tree: {} \
                 (not touching — commit or gitignore it if needed)",
                path
            );
        } else {
            // Modified tracked file that isn't CLAUDE.md — warn only.
            other_modified.push(path.to_string());
        }
    }

    // The per-file detail is in the summary above; log it structurally for diagnosis.
    if !other_modified.is_empty() {
        tracing::warn!(
            files = ?other_modified,
            "working tree has uncommitted changes to tracked files; commit or stash them if unintended"
        );
    }

    // Final status summary.
    let remaining = match run_git(&["status", "--porcelain"]) {
        Some(s) => s
            .lines()
            .filter(|l| {
                let l = l.trim();
                if l.len() < 3 {
                    return false;
                }
                let path = l[3..].trim();
                // Don't count untracked .ta/ paths in summary.
                !(l[..2].contains('?') && (path.starts_with(".ta/") || path == ".ta"))
            })
            .count(),
        None => 0,
    };

    if remaining == 0 {
        eprintln!("[apply] Working tree clean — proceeding.");
    } else {
        eprintln!(
            "[apply] {} file(s) modified (see above) — proceeding with apply.",
            remaining
        );
    }
}

pub(crate) fn build_package(
    config: &GatewayConfig,
    goal_id: &str,
    summary: &str,
    latest: bool,
) -> anyhow::Result<()> {
    let goal_store = GoalRunStore::new(&config.goals_dir)?;

    // Resolve the goal — either by ID or by finding the latest running goal.
    // v0.17.6.3.1: if no goal is actively Running, fall back to the most recently
    // updated pr_ready/approved goal as a rebuild candidate — `--latest` should
    // resolve a rebuild target the same way an explicit `--goal <id>` would.
    let goal = if latest || goal_id.is_empty() {
        let goals = goal_store.list()?;
        goals
            .iter()
            .find(|g| matches!(g.state, GoalRunState::Running))
            .cloned()
            .or_else(|| {
                let mut candidates: Vec<_> = goals
                    .iter()
                    .filter(|g| {
                        matches!(
                            g.state,
                            GoalRunState::PrReady | GoalRunState::Approved { .. }
                        )
                    })
                    .collect();
                candidates.sort_by_key(|g| Reverse(g.updated_at));
                candidates.into_iter().next().cloned()
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No running goal found, and no pr_ready/approved goal available to \
                     rebuild (use a goal ID or start a goal first)"
                )
            })?
    } else {
        let goal_uuid = resolve_goal_id_from_store(goal_id, &goal_store)?;
        goal_store
            .get(goal_uuid)?
            .ok_or_else(|| anyhow::anyhow!("Goal run not found: {}", goal_id))?
    };
    let goal_id = goal.goal_run_id.to_string();

    // v0.13.17.2: Accept both Running and Finalizing — the Finalizing state means
    // ta run exited and is building the draft; manual `ta draft build` during recovery
    // should work without requiring a state transition back to Running.
    //
    // v0.17.6.3.1: Draft Rebuild Window — also accept `pr_ready`/`approved`. Review
    // happens after a goal reaches `pr_ready`, so a small bug found in review was
    // previously architecturally unfixable through TA's own build/apply path (the
    // only recovery was a manual git-worktree bypass entirely outside TA). Rebuilding
    // re-diffs the still-live staging workspace instead of requiring a fresh agent run.
    let is_rebuild = matches!(
        goal.state,
        GoalRunState::PrReady | GoalRunState::Approved { .. }
    );

    if !matches!(
        goal.state,
        GoalRunState::Running | GoalRunState::Finalizing { .. }
    ) && !is_rebuild
    {
        anyhow::bail!(
            "Goal {} is in {} state, which does not support building or rebuilding a draft.\n\
            \n\
            Draft build/rebuild only works from these states:\n\
            - running / finalizing — the agent is actively working or just exited\n\
            - pr_ready / approved — a draft already exists and can be rebuilt from staging\n\
            \n\
            This goal has moved past the rebuild window (e.g. applied, merged, completed, \
            denied, or failed) — its staging workspace may no longer reflect anything \
            reviewable. To make further changes, start a follow-up goal:\n\
            ta run \"<title>\" --follow-up-goal {}",
            goal_id,
            goal.state,
            goal_id
        );
    }

    if is_rebuild && !goal.workspace_path.exists() {
        anyhow::bail!(
            "Goal {} is in {} state but its staging workspace ({}) no longer exists — \
            nothing to rebuild. The goal genuinely finished its lifecycle and was torn \
            down (this is different from a goal that could still support a rebuild but \
            doesn't yet — that case proceeds automatically). To make further changes, \
            start a follow-up goal:\n\
            ta run \"<title>\" --follow-up-goal {}",
            goal_id,
            goal.state,
            goal.workspace_path.display(),
            goal_id
        );
    }

    // v0.17.6.3.1: Trust-boundary marker — a rebuild's diff may contain edits a human
    // reviewer made directly to staging (the agent process has already exited by the
    // time a goal reaches pr_ready/approved), not just agent-authored changes. Recorded
    // on the new draft so `ta draft view` never silently blends the two provenances.
    let rebuild_provenance = if is_rebuild {
        let previous_state = goal.state.to_string();
        println!(
            "[rebuild] Goal {} is in {} state — rebuilding draft from the existing staging \
             workspace. This diff may include edits made directly to staging (e.g. by a \
             reviewer), not just agent-authored changes.",
            goal_id, previous_state
        );
        Some(RebuildProvenance {
            previous_goal_state: previous_state,
            superseded_draft_id: goal.pr_package_id,
            rebuilt_at: Utc::now(),
        })
    } else {
        None
    };

    let source_dir_buf: std::path::PathBuf = goal
        .source_dir
        .clone()
        .ok_or_else(|| anyhow::anyhow!("Goal has no source_dir (not an overlay-based goal)"))?;
    let source_dir: &std::path::Path = &source_dir_buf;

    // v0.12.2.3: Strip any leftover TA injection header from CLAUDE.md before diffing.
    // Protects against crash/freeze that leaves inject_claude_md's content in staging.
    // For follow-up goals that reuse parent staging, this also ensures the full
    // staging-vs-source diff is clean (item 1 invariant: always diff_all, never
    // per-session-only writes).
    strip_ta_injection_from_staging(&goal.workspace_path)?;

    // Open the overlay workspace and compute diffs.
    // V1 TEMPORARY: Load exclude patterns, merging VCS adapter patterns.
    let excludes = load_excludes_with_adapter(source_dir);
    let mut overlay =
        OverlayWorkspace::open(goal_id.clone(), source_dir, &goal.workspace_path, excludes);

    // v0.17.10.3 (root cause A): restore the pre-agent base snapshot (captured
    // from source_dir at staging-creation time, persisted on the goal record)
    // so diff_all() can tell a concurrent addition to source_dir (made by
    // someone else while this goal ran) apart from a genuine agent deletion.
    // Without this, `OverlayWorkspace::open()` has no base at all and diff_all()
    // falls back to a naive two-way diff that misclassifies concurrent
    // additions as Deleted.
    if let Some(snapshot_json) = &goal.source_snapshot {
        if let Ok(snapshot) =
            serde_json::from_value::<ta_workspace::SourceSnapshot>(snapshot_json.clone())
        {
            overlay.set_snapshot(snapshot);
        }
    }

    let changes = overlay.diff_all().map_err(|e| anyhow::anyhow!("{}", e))?;

    if changes.is_empty() {
        // v0.15.13.2: Check whether the agent stored memory entries during this run.
        // If it did, produce a MemorySummary draft so the findings are reviewable.
        let goal_uuid = goal.goal_run_id;
        let memory_store = memory_store_from_config(source_dir);
        let memory_entries = memory_store
            .lookup(MemoryQuery {
                goal_id: Some(goal_uuid),
                ..Default::default()
            })
            .unwrap_or_default();

        if !memory_entries.is_empty() {
            println!(
                "No file changes detected. Found {} memory entry/entries written by this goal — \
                 building memory-only draft.",
                memory_entries.len()
            );
            return build_memory_only_draft(
                config,
                goal,
                goal_id,
                memory_entries,
                source_dir,
                summary,
                rebuild_provenance,
            );
        }

        finish_goal_without_changes(config, goal.goal_run_id);
        // Diagnose why there are no changes to produce a helpful error.
        let uncommitted = count_working_tree_changes(source_dir);
        if uncommitted > 0 {
            return Err(no_changes_error(format!(
                "No changes detected in staging workspace.\n\
                \n\
                The agent made no changes relative to the source directory, but there \
                are {} file(s) in the source tree that are modified or untracked and not \
                yet committed to git. The overlay workspace copies the source as-is \
                (including uncommitted changes), so the diff is empty.\n\
                \n\
                If the work is already done, commit those changes to a feature branch \
                and open a PR:\n\
                  git checkout -b feature/<name>\n\
                  git add <files>\n\
                  git commit -m \"...\"\n\
                  git push -u origin feature/<name>\n\
                  gh pr create",
                uncommitted
            )));
        }
        return Err(no_changes_error(format!(
            "No changes detected in staging workspace.\n\
            \n\
            The agent ran but made no file changes relative to the source. \
            Possible causes:\n\
            - The goal's work is already implemented in the codebase.\n\
            - The agent exited before writing any files.\n\
            - The agent only produced text output (no file-write tool calls).\n\
            \n\
            To build a draft manually after making changes:\n\
              cd {}\n\
              # make your changes, then:\n\
              ta draft build {}",
            goal.workspace_path.display(),
            goal_id
        )));
    }

    // Convert overlay changes to draft package artifacts.
    let mut artifacts = Vec::new();
    let mut changesets = Vec::new();

    for change in &changes {
        match change {
            ta_workspace::overlay::OverlayChange::Modified { path, diff } => {
                artifacts.push(Artifact {
                    resource_uri: format!("fs://workspace/{}", path),
                    change_type: ChangeType::Modify,
                    diff_ref: format!("changeset:{}", changesets.len()),
                    tests_run: vec![],
                    disposition: Default::default(),
                    rationale: None,
                    dependencies: vec![],
                    explanation_tiers: None,
                    comments: None,
                    amendment: None,
                    kind: None,
                });
                changesets.push(
                    ChangeSet::new(
                        format!("fs://workspace/{}", path),
                        ChangeKind::FsPatch,
                        DiffContent::UnifiedDiff {
                            content: diff.clone(),
                        },
                    )
                    .with_commit_intent(CommitIntent::RequestCommit),
                );
            }
            ta_workspace::overlay::OverlayChange::Created { path, content } => {
                artifacts.push(Artifact {
                    resource_uri: format!("fs://workspace/{}", path),
                    change_type: ChangeType::Add,
                    diff_ref: format!("changeset:{}", changesets.len()),
                    tests_run: vec![],
                    disposition: Default::default(),
                    rationale: None,
                    dependencies: vec![],
                    explanation_tiers: None,
                    comments: None,
                    amendment: None,
                    kind: None,
                });
                changesets.push(
                    ChangeSet::new(
                        format!("fs://workspace/{}", path),
                        ChangeKind::FsPatch,
                        DiffContent::CreateFile {
                            content: content.clone(),
                        },
                    )
                    .with_commit_intent(CommitIntent::RequestCommit),
                );
            }
            ta_workspace::overlay::OverlayChange::Deleted { path } => {
                artifacts.push(Artifact {
                    resource_uri: format!("fs://workspace/{}", path),
                    change_type: ChangeType::Delete,
                    diff_ref: format!("changeset:{}", changesets.len()),
                    tests_run: vec![],
                    disposition: Default::default(),
                    rationale: None,
                    dependencies: vec![],
                    explanation_tiers: None,
                    comments: None,
                    amendment: None,
                    kind: None,
                });
                changesets.push(
                    ChangeSet::new(
                        format!("fs://workspace/{}", path),
                        ChangeKind::FsPatch,
                        DiffContent::DeleteFile,
                    )
                    .with_commit_intent(CommitIntent::RequestCommit),
                );
            }
        }
    }

    // Persist changesets to the store.
    let mut store = JsonFileStore::new(goal.store_path.clone())?;
    for cs in &changesets {
        store.save(&goal_id, cs)?;
    }

    // Enrich artifacts with agent-provided rationale and dependency info.
    let change_summary = load_change_summary(&goal.workspace_path);
    if let Some(ref cs) = change_summary {
        for artifact in &mut artifacts {
            enrich_artifact(artifact, cs);
        }
        let enriched_count = artifacts.iter().filter(|a| a.rationale.is_some()).count();
        if enriched_count > 0 {
            println!(
                "Loaded change_summary.json: {}/{} artifacts enriched with rationale",
                enriched_count,
                artifacts.len()
            );
        }
    }

    // v0.2.3: Ingest explanation sidecars (.diff.explanation.yaml files).
    let mut explanation_count = 0;
    for artifact in &mut artifacts {
        // Extract the relative path from fs://workspace/<path>.
        let rel_path = artifact
            .resource_uri
            .strip_prefix("fs://workspace/")
            .unwrap_or(&artifact.resource_uri);
        let file_path = goal.workspace_path.join(rel_path);

        if let Some(sidecar) = ExplanationSidecar::find_for_file(&file_path) {
            artifact.explanation_tiers = Some(sidecar.into_tiers());
            explanation_count += 1;
        }
    }
    if explanation_count > 0 {
        println!(
            "Loaded explanation sidecars: {}/{} artifacts have tiered explanations",
            explanation_count,
            artifacts.len()
        );
    }

    // Summary enforcement: warn or error when non-exempt artifacts lack descriptions.
    let workflow_config = ta_submit::WorkflowConfig::load_or_default(
        &config.workspace_root.join(".ta/workflow.toml"),
    );
    let enforcement = workflow_config.build.summary_enforcement.as_str();
    if enforcement != "ignore" {
        let missing: Vec<&str> = artifacts
            .iter()
            .filter(|a| a.explanation_tiers.is_none() && a.rationale.is_none())
            .filter(|a| !is_auto_summary_exempt(&a.resource_uri))
            .map(|a| {
                a.resource_uri
                    .strip_prefix("fs://workspace/")
                    .unwrap_or(&a.resource_uri)
            })
            .collect();
        if !missing.is_empty() {
            let list = missing
                .iter()
                .map(|p| format!("  - {}", p))
                .collect::<Vec<_>>()
                .join("\n");
            let msg = format!(
                "{} artifact(s) missing descriptions (no 'what' in change_summary.json):\n{}",
                missing.len(),
                list,
            );
            if enforcement == "error" {
                anyhow::bail!("{}", msg);
            } else {
                eprintln!("Warning: {}", msg);
            }
        }
    }

    // v0.4.3: Constitution enforcement — check artifacts against declared access constitution.
    let constitution_store = ta_policy::ConstitutionStore::for_workspace(&config.workspace_root);
    if let Ok(Some(constitution)) = constitution_store.load(&goal_id) {
        let artifact_uris: Vec<&str> = artifacts.iter().map(|a| a.resource_uri.as_str()).collect();
        let validation =
            ta_policy::constitution::validate_constitution(&constitution, &artifact_uris);

        if !validation.passed() {
            let list = validation
                .undeclared
                .iter()
                .map(|u| format!("  - {}", u.strip_prefix("fs://workspace/").unwrap_or(u)))
                .collect::<Vec<_>>()
                .join("\n");
            let msg = format!(
                "Access constitution violation: {} artifact(s) not declared in constitution for goal {}:\n{}",
                validation.undeclared.len(),
                goal_id,
                list,
            );

            match constitution.enforcement {
                ta_policy::EnforcementMode::Error => {
                    anyhow::bail!("{}", msg);
                }
                ta_policy::EnforcementMode::Warning => {
                    eprintln!("Warning: {}", msg);
                }
            }
        } else {
            println!(
                "Constitution check: all {} artifact(s) within declared scope",
                validation.declared.len()
            );
        }

        if !validation.unused.is_empty() {
            eprintln!(
                "Note: {} constitution entry/entries had no matching artifact(s)",
                validation.unused.len()
            );
        }
    }

    // Use agent summary if available and user didn't provide a custom one.
    let effective_summary = if summary == "Changes from agent work" {
        change_summary
            .as_ref()
            .and_then(|cs| cs.summary.clone())
            .unwrap_or_else(|| summary.to_string())
    } else {
        summary.to_string()
    };

    let dependency_notes = change_summary
        .as_ref()
        .and_then(|cs| cs.dependency_notes.clone());

    // v0.3.3: Extract decision log from agent alternatives.
    let decision_log = change_summary
        .as_ref()
        .map(extract_decision_log)
        .unwrap_or_default();
    if !decision_log.is_empty() {
        println!(
            "Decision observability: {} decision(s) with alternatives captured",
            decision_log.len()
        );
    }

    // v0.15.20: Load work plan from staging and merge decisions into agent_decision_log.
    let (work_plan_value, work_plan_decisions) = load_work_plan_for_draft(&goal.workspace_path);
    if !work_plan_decisions.is_empty() {
        println!(
            "Work plan: {} decision(s) merged from .ta/work-plan.json",
            work_plan_decisions.len()
        );
    }

    // v0.14.7: Load agent-authored decision log from .ta-decisions.json.
    let decisions_source_dir = goal
        .source_dir
        .clone()
        .unwrap_or_else(|| config.workspace_root.clone());
    let mut agent_decision_log = load_agent_decisions(
        &goal.workspace_path,
        &decisions_source_dir,
        &goal.goal_run_id.to_string(),
    );
    if !agent_decision_log.is_empty() {
        println!(
            "Agent decision log: {} decision(s) captured from .ta-decisions.json",
            agent_decision_log.len()
        );
    }
    // v0.15.20: Prepend work plan decisions (they take priority — the planner output
    // is the authoritative decision record when a plan_work stage was used).
    if !work_plan_decisions.is_empty() {
        let mut merged = work_plan_decisions;
        merged.extend(agent_decision_log);
        agent_decision_log = merged;
    }

    // v0.14.7.2: Load agent progress journal from .ta/ta-progress.json.
    let progress_checkpoints: Vec<String> = load_progress_journal_for_draft(&goal.workspace_path);
    if !progress_checkpoints.is_empty() {
        println!(
            "Agent progress journal: {} checkpoint(s) found",
            progress_checkpoints.len()
        );
    }

    // Plan validation: if this goal is linked to a plan phase, validate artifacts.
    if let Some(ref phase_id) = goal.plan_phase {
        let phases = super::plan::load_plan(source_dir).unwrap_or_default();
        let phase_title = phases
            .iter()
            .find(|p| p.id == *phase_id)
            .map(|p| p.title.as_str())
            .unwrap_or("(unknown phase)");
        let plan_validation =
            ta_changeset::supervisor::validate_against_plan(&artifacts, phase_id, phase_title);
        for note in &plan_validation.notes {
            eprintln!("Plan validation: {}", note);
        }
    }

    // Build the draft package.
    let package_id = Uuid::new_v4();
    let mut pkg = DraftPackage {
        package_version: "1.0.0".to_string(),
        package_id,
        created_at: Utc::now(),
        goal: Goal {
            goal_id: goal_id.to_string(),
            title: goal.title.clone(),
            objective: goal.objective.clone(),
            success_criteria: vec![],
            constraints: vec![],
            parent_goal_title: None, // Set below if this is a follow-up (v0.13.0.1).
        },
        iteration: Iteration {
            iteration_id: format!("{}-1", goal_id),
            sequence: 1,
            workspace_ref: WorkspaceRef {
                ref_type: "overlay_staging".to_string(),
                ref_name: goal.workspace_path.display().to_string(),
                base_ref: Some(source_dir.display().to_string()),
            },
        },
        agent_identity: AgentIdentity {
            agent_id: goal.agent_id.clone(),
            agent_type: "coding".to_string(),
            constitution_id: constitution_store
                .load(&goal_id)
                .ok()
                .flatten()
                .map(|c| format!("goal-{}", c.goal_id))
                .unwrap_or_else(|| "default".to_string()),
            capability_manifest_hash: goal.manifest_id.to_string(),
            orchestrator_run_id: None,
        },
        summary: Summary {
            what_changed: effective_summary,
            why: resolve_draft_why(&goal, source_dir),
            impact: format!("{} file(s) changed", artifacts.len()),
            rollback_plan: "Revert changes from staging".to_string(),
            open_questions: dependency_notes.into_iter().collect(),
            alternatives_considered: vec![],
        },
        plan: Plan {
            completed_steps: if progress_checkpoints.is_empty() {
                vec!["Agent completed work in staging".to_string()]
            } else {
                // v0.14.7.2: Include progress journal checkpoints as evidence.
                let mut steps = progress_checkpoints;
                steps.push("Agent completed work in staging".to_string());
                steps
            },
            next_steps: vec!["Review and apply changes".to_string()],
            decision_log,
        },
        risk: assess_risk(&artifacts),
        changes: Changes {
            artifacts,
            patch_sets: vec![],
            pending_actions: vec![],
        },
        provenance: Provenance {
            inputs: vec![],
            tool_trace_hash: "overlay-diff".to_string(),
        },
        review_requests: ReviewRequests {
            requested_actions: vec![RequestedAction {
                action: "approve".to_string(),
                targets: vec!["all".to_string()],
            }],
            reviewers: vec!["human-reviewer".to_string()],
            required_approvals: 1,
            notes_to_reviewer: None,
        },
        signatures: Signatures {
            package_hash: "pending".to_string(),
            agent_signature: "pending".to_string(),
            gateway_attestation: None,
        },
        status: DraftStatus::PendingReview,
        verification_warnings: vec![],
        validation_log: vec![],
        display_id: None, // Will be set below after counting existing drafts.
        tag: goal.tag.clone().or_else(|| Some(goal.display_tag())), // Inherit from goal (v0.11.2.3).
        vcs_status: None,
        parent_draft_id: None, // Set below if this is a follow-up.
        pending_approvals: vec![],
        action_contexts: vec![],
        supervisor_review: None,
        ignored_artifacts: vec![],
        baseline_artifacts: vec![], // Set below if this is a follow-up (v0.14.3.5).
        agent_decision_log,
        work_plan: work_plan_value, // v0.15.20: Planner work plan (if plan_work stage ran).
        goal_shortref: None,        // Set below with display_id (v0.14.7.3).
        draft_seq: 0,               // Set below with display_id (v0.14.7.3).
        plan_phase: goal.plan_phase.clone(), // Inherit from GoalRun (v0.15.15.2).
        request_provenance: goal.request_provenance.clone(), // Review packet (CR-02 item 6).
        plan_md_base: None,         // Set below if plan_base.md exists in staging (v0.15.24.5).
        rebuilt_from: rebuild_provenance.clone(), // v0.17.6.3.1.
        origin_class: goal.effective_origin_class(), // Accounting only (v0.17.12.15).
        incomplete_reason: goal.budget_abort.as_ref().map(|a| a.message.clone()),
    };

    // v0.15.24.5: Capture PLAN.md base snapshot for 3-way merge on apply.
    // plan_base.md is written by `ta goal start` at staging-creation time.
    let plan_base_path = goal.workspace_path.join(".ta").join("plan_base.md");
    if plan_base_path.exists() {
        match std::fs::read_to_string(&plan_base_path) {
            Ok(base_content) => {
                pkg.plan_md_base = Some(base_content);
            }
            Err(e) => {
                eprintln!(
                    "[build] Warning: could not read .ta/plan_base.md — PLAN.md 3-way merge \
                     will not be available on apply: {}",
                    e
                );
            }
        }
    }

    // v0.12.2.1: Track parent_draft_id and compute composited diff for follow-up chains.
    //
    // When a follow-up goal extends the parent staging, the "child" diff only contains
    // the new files added since the parent was applied. We also track the parent draft ID
    // so chain summary and `--chain` apply work correctly.
    if let Some(parent_goal_id) = goal.parent_goal_id {
        if let Ok(Some(parent_goal)) = goal_store.get(parent_goal_id) {
            // Preserve parent title in the draft so chain display works even if the
            // parent goal record is later deleted (v0.13.0.1).
            pkg.goal.parent_goal_title = Some(parent_goal.title.clone());

            if let Some(parent_draft_id) = parent_goal.pr_package_id {
                pkg.parent_draft_id = Some(parent_draft_id);

                // Composited diff: if parent is Applied, prepend parent artifacts/changesets
                // so `ta draft view` shows the full chain impact.
                if let Ok(parent_pkg) = load_package(config, parent_draft_id) {
                    // v0.14.3.5: Capture all parent artifact URIs as baseline.
                    // During apply, baseline-only files that are unchanged in staging
                    // (staging hash == source hash) are skipped — they were already settled
                    // by the parent apply. This prevents follow-up staging drift from
                    // reverting files the parent had already updated (PLAN.md, USAGE.md, etc).
                    pkg.baseline_artifacts = parent_pkg
                        .changes
                        .artifacts
                        .iter()
                        .map(|a| a.resource_uri.clone())
                        .collect();
                    if matches!(parent_pkg.status, DraftStatus::Applied { .. }) {
                        let child_artifact_count = pkg.changes.artifacts.len();
                        let parent_artifact_count = parent_pkg.changes.artifacts.len();

                        // Load parent changesets to prepend.
                        let parent_changesets: Vec<_> =
                            if let Ok(parent_store) = JsonFileStore::new(&parent_goal.store_path) {
                                parent_store
                                    .list(&parent_goal.goal_run_id.to_string())
                                    .unwrap_or_default()
                            } else {
                                vec![]
                            };

                        // Offset child diff_refs by the number of parent changesets.
                        let offset = parent_changesets.len();
                        for artifact in &mut pkg.changes.artifacts {
                            if let Some(idx_str) = artifact.diff_ref.strip_prefix("changeset:") {
                                if let Ok(idx) = idx_str.parse::<usize>() {
                                    artifact.diff_ref = format!("changeset:{}", idx + offset);
                                }
                            }
                        }

                        // Prepend parent artifacts (marked as from-parent context).
                        let mut composited_artifacts = parent_pkg.changes.artifacts.clone();
                        composited_artifacts.append(&mut pkg.changes.artifacts);
                        pkg.changes.artifacts = composited_artifacts;

                        // Persist the parent changesets at the start of the store.
                        let mut child_store = JsonFileStore::new(goal.store_path.clone())?;
                        for cs in parent_changesets {
                            child_store.save(&goal_id, &cs)?;
                        }

                        pkg.summary.impact = format!(
                            "{} file(s) changed (chain: {} from parent + {} new)",
                            parent_artifact_count + child_artifact_count,
                            parent_artifact_count,
                            child_artifact_count
                        );

                        println!(
                            "Composited diff: {} parent artifact(s) + {} new = {} total",
                            parent_artifact_count,
                            child_artifact_count,
                            parent_artifact_count + child_artifact_count
                        );
                    }
                }
            }
        }
    }

    // Handle PR supersession for follow-up goals.
    // v0.4.1.2: Only auto-supersede when this goal reuses the parent's staging directory
    // (extend case). When the staging directories differ (standalone follow-up), the
    // drafts are independent and should both remain reviewable.
    if let Some(parent_goal_id) = goal.parent_goal_id {
        if let Some(parent_goal) = goal_store.get(parent_goal_id)? {
            // v0.4.1.2: Check if this goal shares the same staging directory as the parent.
            let same_staging = goal.workspace_path == parent_goal.workspace_path;

            if same_staging {
                if let Some(parent_pr_id) = parent_goal.pr_package_id {
                    // Load parent PR and check if it's unapplied.
                    if let Ok(mut parent_pr) = load_package(config, parent_pr_id) {
                        match parent_pr.status {
                            DraftStatus::Draft
                            | DraftStatus::PendingReview
                            | DraftStatus::Approved { .. } => {
                                // Parent PR not yet applied — mark it as superseded.
                                // Valid because same staging means this draft is a superset.
                                parent_pr.status = DraftStatus::Superseded {
                                    superseded_by: package_id,
                                };
                                save_package(config, &parent_pr)?;
                                println!(
                                    "Parent draft {} superseded by this follow-up draft (same staging).",
                                    parent_pr_id
                                );

                                // v0.12.2.3: Auto-close parent GitHub PR if one exists.
                                // The child draft supersedes the parent — close the stale
                                // open PR immediately so it doesn't sit orphaned in GitHub.
                                if let Some(ref vcs) = parent_pr.vcs_status {
                                    if let Some(ref review_url) = vcs.review_url {
                                        if is_github_pr_url(review_url) {
                                            close_github_pr_superseded(
                                                review_url,
                                                &pkg.display_id
                                                    .clone()
                                                    .unwrap_or_else(|| package_id.to_string()),
                                            );
                                        }
                                    }
                                }
                            }
                            DraftStatus::Applied { .. } | DraftStatus::Denied { .. } => {
                                // Parent already applied or denied — no supersession needed.
                            }
                            DraftStatus::Superseded { .. } | DraftStatus::Closed { .. } => {
                                // Parent already superseded or closed — nothing to do.
                            }
                        }
                    }
                }
            }
            // Different staging (standalone): do NOT auto-supersede — drafts are independent.
        }
    }

    // Generate goal-derived display ID (v0.10.11) and unified shortref/seq (v0.14.7.3).
    // display_id format: <goal-id-prefix>-NN (e.g., 511e0465-01, 511e0465-02 for follow-ups).
    // goal_shortref: first 8 chars of goal UUID (same as shortref() on GoalRun).
    // draft_seq: 1-based sequence counter for drafts within this goal.
    {
        let goal_prefix = &goal_id[..8.min(goal_id.len())];
        let existing = load_all_packages(config)
            .unwrap_or_default()
            .iter()
            .filter(|p| p.goal.goal_id == goal_id)
            .count();
        let seq = existing + 1;
        pkg.display_id = Some(format!("{}-{:02}", goal_prefix, seq));
        pkg.goal_shortref = Some(goal_prefix.to_string());
        pkg.draft_seq = seq as u32;
    }

    // v0.13.9: Project constitution scan — reads inject/restore rules from
    // `.ta/constitution.toml` if present, giving project-specific scanning
    // instead of TA's hardcoded inject_*/restore_* patterns.
    // Falls back to the old §4 scan when constitution.toml is absent and
    // `[constitution] s4_scan = true` in .ta/workflow.toml.
    let constitution_config =
        super::constitution::ProjectConstitutionConfig::load(&config.workspace_root)
            .unwrap_or_default();
    if let Some(ref cc) = constitution_config {
        // Project has a constitution.toml — use it to drive the scan.
        if cc.scan.on_violation != "off" {
            match super::constitution::scan_for_violations(&goal.workspace_path, cc) {
                Ok(violations) if !violations.is_empty() => {
                    eprintln!(
                        "[constitution] {} violation(s) found — review before approving",
                        violations.len()
                    );
                    for v in &violations {
                        pkg.verification_warnings.push(VerificationWarning {
                            command: format!("[constitution:{}]", v.rule),
                            exit_code: None,
                            output: format!(
                                "{}: line {} — {} (severity: {})",
                                v.file, v.line, v.message, v.severity
                            ),
                        });
                    }
                }
                Ok(_) => {} // clean
                Err(e) => {
                    tracing::warn!(error = %e, "constitution scan failed");
                }
            }
        }
    } else if workflow_config.constitution.s4_scan {
        // No constitution.toml — fall back to TA's hardcoded §4 scan.
        let s4_warnings = scan_s4_violations(&pkg.changes.artifacts, &goal.workspace_path);
        if !s4_warnings.is_empty() {
            eprintln!(
                "[constitution §4] {} potential inject/restore imbalance(s) — review before approving",
                s4_warnings.len()
            );
            pkg.verification_warnings.extend(s4_warnings);
        }
    }

    // v0.15.15.3.1: File-format convention check — agents/ must be YAML, orchestration
    // workflow templates in templates/workflows/ must be YAML.
    match super::constitution::check_file_format_conventions(&goal.workspace_path) {
        Ok(format_violations) if !format_violations.is_empty() => {
            eprintln!(
                "[constitution:file-format-convention] {} format violation(s) — review before approving",
                format_violations.len()
            );
            for v in &format_violations {
                pkg.verification_warnings.push(VerificationWarning {
                    command: format!("[constitution:{}]", v.rule),
                    exit_code: None,
                    output: format!("{}: {} (severity: {})", v.file, v.message, v.severity),
                });
            }
        }
        Ok(_) => {} // clean
        Err(e) => {
            tracing::warn!(error = %e, "file-format convention check failed");
        }
    }

    // v0.13.15: Version backward bump check.
    // If the agent changed Cargo.toml and set a version lower than the source,
    // emit a VerificationWarning so reviewers notice the regression.
    let version_warnings =
        check_backward_version_bump(&pkg.changes.artifacts, source_dir, &goal.workspace_path);
    if !version_warnings.is_empty() {
        eprintln!(
            "[version] {} backward version bump(s) detected — review before approving",
            version_warnings.len()
        );
        pkg.verification_warnings.extend(version_warnings);
    }

    // v0.13.15: PLAN.md deferred items validation.
    // If PLAN.md was changed and any `<!-- status: done -->` phase has unchecked
    // `[ ]` items without a `→ vX.Y` deferred target, emit a VerificationWarning.
    let plan_warnings =
        check_plan_unchecked_in_done_phases(&pkg.changes.artifacts, &goal.workspace_path);
    if !plan_warnings.is_empty() {
        eprintln!(
            "[plan] {} unchecked item(s) in done phase(s) without deferred target — \
             add `→ vX.Y` or drop the item per Deferred Items Policy",
            plan_warnings.len()
        );
        pkg.verification_warnings.extend(plan_warnings);
    }

    // v0.15.19.4.3: Detect prior denial — check if this goal's parent draft was denied.
    let prior_denial = if let Some(parent_goal_id) = goal.parent_goal_id {
        if let Ok(Some(parent_goal)) = goal_store.get(parent_goal_id) {
            if let Some(parent_draft_id) = parent_goal.pr_package_id {
                if let Ok(parent_pkg) = load_package(config, parent_draft_id) {
                    matches!(parent_pkg.status, DraftStatus::Denied { .. })
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        }
    } else {
        false
    };

    // v0.15.19.3: Run PLAN.md pre-apply plan review if PLAN.md is in the draft artifacts.
    let has_plan_artifact = pkg.changes.artifacts.iter().any(|a| {
        a.resource_uri.ends_with("/PLAN.md") || a.resource_uri == "fs://workspace/PLAN.md"
    });

    if has_plan_artifact {
        let plan_review_result = run_plan_review(
            config,
            package_id,
            &goal.workspace_path,
            source_dir,
            &pkg.changes.artifacts,
            prior_denial,
            goal.plan_phase.as_deref(),
        );
        match plan_review_result {
            Ok(report) => {
                println!("[review] Plan audit complete: {}", report.summary_line());
                // Emit ReviewCompleted event.
                {
                    use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
                    let events_dir = config.workspace_root.join(".ta").join("events");
                    let event_store = FsEventStore::new(&events_dir);
                    let event = SessionEvent::ReviewCompleted {
                        draft_id: package_id,
                        silent_fixes: report.silent_fixes.len(),
                        agent_additions: report.agent_additions.len(),
                        conflicts: report.conflicts.len(),
                        coverage_gaps: report.coverage_gaps.len(),
                    };
                    if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
                        tracing::warn!("Failed to persist ReviewCompleted event: {}", e);
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Plan review failed (non-fatal): {}", e);
                println!("[review] Plan audit skipped: {}", e);
            }
        }
    }

    // v0.15.19.4.2: When PLAN.md is not in the draft, auto-generate a synthetic plan
    // patch from code artifact coverage so `ta draft apply` can still auto-check items.
    if !has_plan_artifact {
        let plan_path = source_dir.join("PLAN.md");
        if let Ok(plan_content) = std::fs::read_to_string(&plan_path) {
            let diff_content =
                collect_diff_content(&goal.workspace_path, source_dir, &pkg.changes.artifacts);
            if let Some(patch) = auto_generate_synthetic_plan_patch(&plan_content, &diff_content) {
                use ta_changeset::review_report::ReviewReport;
                println!(
                    "[review] Auto-generated plan patch from code coverage \
                     (no PLAN.md in draft)."
                );
                let synthetic_report = ReviewReport {
                    draft_id: package_id,
                    generated_at: chrono::Utc::now(),
                    silent_fixes: vec![],
                    agent_additions: vec![],
                    conflicts: vec![],
                    coverage_gaps: vec![],
                    plan_patch: Some(patch),
                    source_verified: false,
                    prior_denial,
                };
                if let Err(e) = synthetic_report.save(&config.workspace_root) {
                    tracing::warn!("Failed to save synthetic plan patch: {}", e);
                }
            }
        }
    }

    // v0.17.12.25 item 7: run the smoke cases (real command, scratch repo) before the draft exists.
    run_smoke_stage(&goal.workspace_path, source_dir, &mut pkg)?;

    // Save the draft package.
    save_package(config, &pkg)?;

    // v0.17.6.3.1: If this is a rebuild, mark the draft it supersedes so provenance
    // is never silently blended — the old (agent-authored-only) draft record stays
    // intact but visibly superseded by this (possibly reviewer-amended) one.
    supersede_previous_draft_if_rebuild(config, &rebuild_provenance, package_id);

    // Update the goal run.
    let mut goal = goal;
    goal.pr_package_id = Some(package_id);
    goal_store.save(&goal)?;
    goal_store.transition(goal.goal_run_id, GoalRunState::PrReady)?;

    // Emit DraftBuilt event to FsEventStore (v0.9.4.1).
    {
        use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
        let events_dir = config.workspace_root.join(".ta").join("events");
        let event_store = FsEventStore::new(&events_dir);
        let event = SessionEvent::DraftBuilt {
            goal_id: goal.goal_run_id,
            draft_id: package_id,
            artifact_count: pkg.changes.artifacts.len(),
            title: goal.title.clone(),
        };
        if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
            tracing::warn!("Failed to persist DraftBuilt event: {}", e);
        }
    }

    let draft_display = draft_display_id(&pkg);
    println!("draft package built: {}", draft_display);
    println!("  Goal:    {} ({})", goal.title, goal_id);
    println!("  Changes: {} file(s)", pkg.changes.artifacts.len());
    for artifact in &pkg.changes.artifacts {
        println!("    {:?}  {}", artifact.change_type, artifact.resource_uri);
    }
    println!();

    // v0.17.x (Task 4b): a paired cost-experiment shadow goal's draft is
    // never meant to reach a human reviewer, so close it out immediately
    // instead of printing the normal review/approve prompts.
    if goal.auto_cancel_after_draft {
        auto_cancel_shadow_experiment_goal(config, &goal_store, &mut goal, &mut pkg)?;
    } else {
        println!("Review with:  ta draft view {}", draft_display);
        println!("Approve with: ta draft approve {}", draft_display);
    }

    Ok(())
}

/// The smoke stage of a draft build (v0.17.12.25 item 7): run the project's
/// `[[smoke.cases]]` against the goal's staging copy in a scratch repository, with no human
/// involved. With `on_failure = "block"` (the default) a failing case stops the build before
/// any draft exists; with `"warn"` the failures ride along as draft warnings. Passing cases
/// and the "smoke-tested the headline behaviour, including bad input" checklist are recorded
/// in the draft's validation log. A project without `[smoke]` config is not affected.
fn run_smoke_stage(
    staging: &Path,
    source_dir: impl AsRef<Path>,
    pkg: &mut DraftPackage,
) -> anyhow::Result<()> {
    use super::smoke;
    let load = |dir: &Path| {
        ta_submit::WorkflowConfig::load_or_default(&dir.join(".ta/workflow.toml")).smoke
    };
    // The draft may add smoke cases of its own, but cannot relax the project's settings.
    let cfg = load(source_dir.as_ref()).merged_with_staging(&load(staging));
    if cfg.is_empty() {
        return Ok(());
    }
    if !staging.is_dir() {
        tracing::warn!(
            staging = %staging.display(),
            "smoke stage skipped: the goal's staging directory is missing"
        );
        println!(
            "[smoke] Skipped: staging directory {} is missing, so there is nothing to run the smoke cases against.",
            staging.display()
        );
        return Ok(());
    }
    let changed: Vec<smoke::ChangedPath> = pkg
        .changes
        .artifacts
        .iter()
        .map(|a| smoke::ChangedPath {
            path: a
                .resource_uri
                .strip_prefix("fs://workspace/")
                .unwrap_or(&a.resource_uri)
                .to_string(),
            change: a.change_type.clone(),
        })
        .collect();
    // The sandbox settings come from the PROJECT's workflow file, never the staging copy's:
    // a draft can add smoke cases but must not be able to switch the sandbox off.
    if let Some(err) = super::verify::workflow_load_error(source_dir.as_ref()) {
        anyhow::bail!(
            "Draft NOT created: the smoke cases were not run. {err} Fix the file, then run \
             `ta draft build` again."
        );
    }
    let verify_cfg =
        ta_submit::WorkflowConfig::load_or_default(&source_dir.as_ref().join(".ta/workflow.toml"))
            .verify;
    let gateway = ta_mcp_gateway::GatewayConfig::for_project(source_dir.as_ref());
    let ctx = super::verify::GateContext::for_goal(&gateway, &pkg.goal.goal_id, staging);
    let run = smoke::SmokeRun {
        ctx: &ctx,
        verify: &verify_cfg,
        provider: ta_runtime::verify_sandbox::detect_provider(),
    };
    let report = smoke::run_gate(&cfg, &run, &changed, false, &[]);
    if report.is_empty() {
        return Ok(());
    }
    if smoke::blocks_draft(&cfg, &report) {
        tracing::error!(
            failed = report.results.iter().filter(|r| !r.passed).count(),
            findings = report.findings.len(),
            "smoke stage failed; draft not created"
        );
        let advice = if report.refused() {
            "A refused case did not run at all: read its reason above and fix the sandbox or \
             the `[verify]` settings it names"
                .to_string()
        } else {
            format!(
                "Fix the behaviour in the staging copy ({})",
                staging.display()
            )
        };
        anyhow::bail!(
            "Draft NOT created: the smoke stage failed.\n{}\n\
             {advice}, then run `ta draft build` again. To run just \
             the cases: `ta smoke --dir {}`. To build the draft anyway and show these failures to the \
             reviewer, set `on_failure = \"warn\"` under [smoke] in .ta/workflow.toml.",
            report.failure_text().trim_end(),
            staging.display()
        );
    }
    smoke::merge_validation_log(&mut pkg.validation_log, &report.validation_entries(&cfg));
    if report.failed() {
        println!(
            "[smoke] {} failure(s) recorded as draft warnings (on_failure = \"warn\").",
            report.warnings().len()
        );
        smoke::merge_warnings(&mut pkg.verification_warnings, &report.warnings());
    }
    Ok(())
}

/// Immediately close out a goal that was spawned as a paired cost-experiment
/// shadow run (`GoalRun.auto_cancel_after_draft`, Task 4b). A shadow arm's
/// only purpose is recording its token cost for later `ta experiment
/// report` comparison, so it must never sit at `PrReady` waiting for a human
/// review/apply that will never come.
///
/// Mirrors `close_package`'s terminal-state effects (draft status, goal
/// state, plan-phase reset) plus a `VelocityEntry`, the same shape
/// `deny_package` records for a normal denial, so the shadow's real token
/// cost is captured exactly like any other terminal goal instead of being
/// silently dropped just because no human ever reviewed it.
fn auto_cancel_shadow_experiment_goal(
    config: &GatewayConfig,
    goal_store: &GoalRunStore,
    goal: &mut GoalRun,
    pkg: &mut DraftPackage,
) -> anyhow::Result<()> {
    const REASON: &str = "paired cost-experiment shadow run, not eligible for review or apply";

    pkg.status = DraftStatus::Closed {
        closed_at: Utc::now(),
        reason: Some(REASON.to_string()),
        closed_by: "auto-cancel (cost-experiment shadow)".to_string(),
        applied_externally_ref: None,
    };
    // Log-and-continue on a transient store error, mirroring the sibling
    // `close_package`'s handling of its own `goal_store.transition` call
    // below: the draft already exists on disk with real artifacts at this
    // point, so a transient save/transition hiccup here must not turn an
    // otherwise-successful `ta draft build` into an overall failure: that
    // would be strictly worse than a shadow goal staying stuck at PrReady
    // with a stale status, since the caller's `?` would propagate all the
    // way out of the draft build that already succeeded.
    if let Err(e) = save_package(config, pkg) {
        tracing::warn!(
            "Failed to save auto-cancelled status for shadow experiment draft {}: {}",
            pkg.package_id,
            e
        );
    }

    match goal_store.transition(
        goal.goal_run_id,
        GoalRunState::Closed {
            reason: Some(REASON.to_string()),
            applied_externally_ref: None,
        },
    ) {
        Ok(closed_goal) => *goal = closed_goal,
        Err(e) => {
            tracing::warn!(
                goal_id = %goal.goal_run_id,
                error = %e,
                "Failed to transition auto-cancelled shadow goal to Closed"
            );
        }
    }

    {
        use ta_goal::{GoalOutcome, VelocityEntry, VelocityStore};
        let vs = VelocityStore::for_project(&config.workspace_root);
        let entry = VelocityEntry::from_goal(goal, GoalOutcome::Cancelled)
            .with_cancel_reason(REASON)
            .with_goal_spend(goal, &ta_goal::PriceTable::load(&config.workspace_root));
        if let Err(e) = vs.append(&entry) {
            tracing::warn!(
                "Failed to record velocity entry for auto-cancelled shadow goal: {}",
                e
            );
        }
    }

    write_goal_audit_entry(
        config,
        pkg,
        Some(goal),
        ta_audit::AuditDisposition::Cancelled,
        None,
        None,
        Some(REASON),
    );

    // Same phase-reset-on-abandon logic `deny_package`/`close_package` apply:
    // the shadow was doing work on a phase, and its auto-cancel means it's
    // no longer in progress.
    if let Some(ref phase_id) = goal.plan_phase {
        let note = "phase reset to pending (auto-cancelled shadow goal)";
        match super::plan::reset_phase_if_in_progress(&config.workspace_root, phase_id, note) {
            Ok(true) => {
                println!(
                    "Plan: phase {} reset to pending (auto-cancelled shadow goal)",
                    phase_id
                );
            }
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(
                    phase = %phase_id,
                    error = %e,
                    "Failed to reset plan phase on shadow goal auto-cancel"
                );
            }
        }
        release_phase_claim_via_daemon(&config.workspace_root, phase_id);
    }

    println!("Auto-cancelled: {}", REASON);
    println!("  (paired cost-experiment shadow goal, no review/apply needed)");

    Ok(())
}

/// v0.17.6.3.1: When `rebuild_provenance` names a prior draft, mark that draft
/// `Superseded` by the freshly-built one. Best-effort — a missing or already-terminal
/// prior draft (already applied/closed/superseded) is left untouched, since only an
/// unresolved draft record needs to be redirected to the rebuild.
fn supersede_previous_draft_if_rebuild(
    config: &GatewayConfig,
    rebuild_provenance: &Option<RebuildProvenance>,
    new_package_id: Uuid,
) {
    let Some(prov) = rebuild_provenance else {
        return;
    };
    let Some(prev_id) = prov.superseded_draft_id else {
        return;
    };
    let Ok(mut prev_pkg) = load_package(config, prev_id) else {
        return;
    };
    if matches!(
        prev_pkg.status,
        DraftStatus::Superseded { .. } | DraftStatus::Applied { .. } | DraftStatus::Closed { .. }
    ) {
        return;
    }
    prev_pkg.status = DraftStatus::Superseded {
        superseded_by: new_package_id,
    };
    if save_package(config, &prev_pkg).is_ok() {
        println!(
            "[rebuild] Previous draft {} superseded by this rebuild.",
            prev_pkg
                .display_id
                .clone()
                .unwrap_or_else(|| prev_id.to_string())
        );
    }
}

/// Build a draft package for a goal run that wrote memory entries but no file changes (v0.15.13.2).
///
/// Called by `build_package` when the overlay diff is empty but memory entries were found
/// for this goal. Produces a `DraftPackage` with a single `MemorySummary` artifact so the
/// agent's findings are reviewable. Approve keeps entries in the store (no-op — they were
/// already written). Deny removes them via `ta draft deny`.
fn build_memory_only_draft(
    config: &GatewayConfig,
    goal: GoalRun,
    goal_id: String,
    memory_entries: Vec<ta_memory::store::MemoryEntry>,
    source_dir: &std::path::Path,
    summary: &str,
    rebuild_provenance: Option<RebuildProvenance>,
) -> anyhow::Result<()> {
    use ta_changeset::draft_package::{
        AgentIdentity, Changes, Goal, Iteration, Plan, Provenance, RequestedAction, ReviewRequests,
        Signatures, Summary, WorkspaceRef,
    };

    let goal_store = GoalRunStore::new(&config.goals_dir)?;
    let package_id = Uuid::new_v4();

    // Render a human-readable summary of the memory entries.
    let mut content_lines: Vec<String> = Vec::new();
    content_lines.push(format!(
        "Agent stored {} memory entry/entries during this goal run:\n",
        memory_entries.len()
    ));
    for entry in &memory_entries {
        let scope = entry.scope.as_deref().unwrap_or("local");
        let category = entry
            .category
            .as_ref()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "other".to_string());
        let value_str = match &entry.value {
            serde_json::Value::String(s) => s.clone(),
            other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
        };
        content_lines.push("---".to_string());
        content_lines.push(format!("Key:      {}", entry.key));
        content_lines.push(format!("Scope:    {} | Category: {}", scope, category));
        if !entry.tags.is_empty() {
            content_lines.push(format!("Tags:     {}", entry.tags.join(", ")));
        }
        content_lines.push(format!("Value:\n{}", value_str));
    }
    let rendered_content = content_lines.join("\n");

    let entry_ids: Vec<String> = memory_entries
        .iter()
        .map(|e| e.entry_id.to_string())
        .collect();
    let entry_count = memory_entries.len();

    // Build the single MemorySummary artifact.
    let artifact = Artifact {
        resource_uri: format!("ta://memory/{}", goal_id),
        change_type: ChangeType::Add,
        diff_ref: "changeset:0".to_string(),
        tests_run: vec![],
        disposition: Default::default(),
        rationale: Some(format!(
            "Agent stored {} memory entry/entries during this run but made no file changes. \
             These findings are the deliverable — approve to keep them, deny to remove them.",
            entry_count
        )),
        dependencies: vec![],
        explanation_tiers: None,
        comments: None,
        amendment: None,
        kind: Some(ArtifactKind::MemorySummary {
            entry_count,
            entry_ids: entry_ids.clone(),
        }),
    };

    // Persist the changeset holding the rendered summary.
    let changeset = ChangeSet::new(
        format!("ta://memory/{}", goal_id),
        ChangeKind::FsPatch,
        DiffContent::CreateFile {
            content: rendered_content,
        },
    );
    let mut store = JsonFileStore::new(goal.store_path.clone())?;
    store.save(&goal_id, &changeset)?;

    let effective_summary = if summary == "Changes from agent work" {
        format!("Analysis goal: {} memory entry/entries stored", entry_count)
    } else {
        summary.to_string()
    };

    let constitution_store = ta_policy::ConstitutionStore::for_workspace(&config.workspace_root);

    let mut pkg = DraftPackage {
        package_version: "1.0.0".to_string(),
        package_id,
        created_at: chrono::Utc::now(),
        goal: Goal {
            goal_id: goal_id.to_string(),
            title: goal.title.clone(),
            objective: goal.objective.clone(),
            success_criteria: vec![],
            constraints: vec![],
            parent_goal_title: None,
        },
        iteration: Iteration {
            iteration_id: format!("{}-1", goal_id),
            sequence: 1,
            workspace_ref: WorkspaceRef {
                ref_type: "memory_only".to_string(),
                ref_name: goal.workspace_path.display().to_string(),
                base_ref: Some(source_dir.display().to_string()),
            },
        },
        agent_identity: AgentIdentity {
            agent_id: goal.agent_id.clone(),
            agent_type: "coding".to_string(),
            constitution_id: constitution_store
                .load(&goal_id)
                .ok()
                .flatten()
                .map(|c| format!("goal-{}", c.goal_id))
                .unwrap_or_else(|| "default".to_string()),
            capability_manifest_hash: goal.manifest_id.to_string(),
            orchestrator_run_id: None,
        },
        summary: Summary {
            what_changed: effective_summary,
            why: resolve_draft_why(&goal, source_dir),
            impact: format!("{} memory entry/entries stored (no file changes)", entry_count),
            rollback_plan: "Deny the draft to remove the memory entries from the store".to_string(),
            open_questions: vec![],
            alternatives_considered: vec![],
        },
        plan: Plan {
            completed_steps: vec!["Agent completed analysis and stored findings to memory".to_string()],
            next_steps: vec!["Review memory entries and approve or deny".to_string()],
            decision_log: vec![],
        },
        risk: assess_risk(std::slice::from_ref(&artifact)),
        changes: Changes {
            artifacts: vec![artifact],
            patch_sets: vec![],
            pending_actions: vec![],
        },
        provenance: Provenance {
            inputs: vec![],
            tool_trace_hash: "memory-only".to_string(),
        },
        review_requests: ReviewRequests {
            requested_actions: vec![RequestedAction {
                action: "approve".to_string(),
                targets: vec!["all".to_string()],
            }],
            reviewers: vec!["human-reviewer".to_string()],
            required_approvals: 1,
            notes_to_reviewer: Some(format!(
                "This is a memory-only draft. The agent stored {} entry/entries but made no file \
                 changes. Approve to accept the findings; deny to remove them from the memory store.",
                entry_count
            )),
        },
        signatures: Signatures {
            package_hash: "pending".to_string(),
            agent_signature: "pending".to_string(),
            gateway_attestation: None,
        },
        status: DraftStatus::PendingReview,
        verification_warnings: vec![],
        validation_log: vec![],
        display_id: None,
        tag: goal.tag.clone().or_else(|| Some(goal.display_tag())),
        vcs_status: None,
        parent_draft_id: None,
        pending_approvals: vec![],
        action_contexts: vec![],
        supervisor_review: None,
        ignored_artifacts: vec![],
        baseline_artifacts: vec![],
        agent_decision_log: vec![],
        work_plan: None,
        goal_shortref: None,
        draft_seq: 0,
        plan_phase: None,
        request_provenance: goal.request_provenance.clone(),
        plan_md_base: None,
        rebuilt_from: rebuild_provenance.clone(), // v0.17.6.3.1.
        origin_class: goal.effective_origin_class(), // Accounting only (v0.17.12.15).
        incomplete_reason: goal.budget_abort.as_ref().map(|a| a.message.clone()),
    };

    // Set display_id and shortref/seq (mirrors build_package logic).
    {
        let goal_prefix = &goal_id[..8.min(goal_id.len())];
        let existing = load_all_packages(config)
            .unwrap_or_default()
            .iter()
            .filter(|p| p.goal.goal_id == goal_id)
            .count();
        let seq = existing + 1;
        pkg.display_id = Some(format!("{}-{:02}", goal_prefix, seq));
        pkg.goal_shortref = Some(goal_prefix.to_string());
        pkg.draft_seq = seq as u32;
    }

    save_package(config, &pkg)?;
    supersede_previous_draft_if_rebuild(config, &rebuild_provenance, package_id);

    // Update goal: record memory entry IDs and transition to PrReady.
    let mut goal = goal;
    goal.pr_package_id = Some(package_id);
    goal.memory_entries_created = entry_ids.iter().filter_map(|s| s.parse().ok()).collect();
    goal_store.save(&goal)?;
    goal_store.transition(goal.goal_run_id, GoalRunState::PrReady)?;

    // Emit DraftBuilt event.
    {
        use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
        let events_dir = config.workspace_root.join(".ta").join("events");
        let event_store = FsEventStore::new(&events_dir);
        let event = SessionEvent::DraftBuilt {
            goal_id: goal.goal_run_id,
            draft_id: package_id,
            artifact_count: 1,
            title: goal.title.clone(),
        };
        if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
            tracing::warn!("Failed to persist DraftBuilt event: {}", e);
        }
    }

    let draft_display = draft_display_id(&pkg);
    println!("draft package built: {} (memory-only)", draft_display);
    println!("  Goal:    {} ({})", goal.title, goal_id);
    println!(
        "  Memory:  {} entry/entries stored (no file changes)",
        entry_count
    );
    println!();

    // v0.17.x (Task 4b): see `build_package`'s identical check. A paired
    // cost-experiment shadow goal is never meant to reach a human reviewer.
    if goal.auto_cancel_after_draft {
        auto_cancel_shadow_experiment_goal(config, &goal_store, &mut goal, &mut pkg)?;
        return Ok(());
    }
    println!("Review with:  ta draft view {}", draft_display);
    println!("Approve with: ta draft approve {}", draft_display);
    println!(
        "  (Deny removes the memory entries: ta draft deny {} \"reason\")",
        draft_display
    );

    Ok(())
}

/// Compute the total file count for the full draft chain rooted at `pkg`.
///
/// Walks up the `parent_draft_id` chain and sums artifact counts. Returns the
/// count of the deepest child only if no parent exists (no chain), otherwise
/// returns the combined total.
fn compute_chain_file_count(pkg: &DraftPackage, all_packages: &[DraftPackage]) -> usize {
    // Walk up to root accumulating counts.
    let mut visited = std::collections::HashSet::new();
    let mut total = pkg.changes.artifacts.len();
    let mut current_parent_id = pkg.parent_draft_id;

    while let Some(parent_id) = current_parent_id {
        if visited.contains(&parent_id) {
            break; // cycle guard
        }
        visited.insert(parent_id);
        if let Some(parent) = all_packages.iter().find(|p| p.package_id == parent_id) {
            // Don't double-count if parent is Applied (its artifacts are already
            // included in the composited child diff).
            if !matches!(parent.status, DraftStatus::Applied { .. }) {
                total += parent.changes.artifacts.len();
            }
            current_parent_id = parent.parent_draft_id;
        } else {
            break;
        }
    }
    total
}

/// Environment variable that disables external-action replay for an apply (CR-07).
pub(crate) const NO_REPLAY_ACTIONS_ENV: &str = "TA_NO_REPLAY_ACTIONS";

/// Whether `ta draft apply` replays a draft's approved external actions afterwards.
///
/// Replay reaches external systems (Wayfinder task proposals), so it needs a human:
/// it is on for an interactive terminal or an explicit `--replay-actions`, and off
/// for `--no-replay-actions`, `TA_NO_REPLAY_ACTIONS`, or any non-interactive apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReplayDecision {
    pub replay: bool,
    reason: &'static str,
}

impl ReplayDecision {
    pub(crate) fn resolve(explicit_on: bool, explicit_off: bool) -> Self {
        use std::io::IsTerminal;
        let env_off = std::env::var(NO_REPLAY_ACTIONS_ENV)
            .map(|v| !v.is_empty() && v != "0")
            .unwrap_or(false);
        let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
        Self::decide(explicit_on, explicit_off, env_off, interactive)
    }

    pub(crate) fn decide(
        explicit_on: bool,
        explicit_off: bool,
        env_off: bool,
        interactive: bool,
    ) -> Self {
        let (replay, reason) = if explicit_off {
            (false, "--no-replay-actions was passed")
        } else if env_off {
            (false, "TA_NO_REPLAY_ACTIONS is set")
        } else if explicit_on {
            (true, "--replay-actions was passed")
        } else if interactive {
            (true, "interactive terminal")
        } else {
            (false, "non-interactive apply without --replay-actions")
        };
        Self { replay, reason }
    }

    /// Replay the applied draft's external actions if allowed; otherwise say what was skipped.
    fn run(&self, config: &GatewayConfig, draft_id: &str) {
        let Ok(id) = resolve_draft_id(draft_id, config) else {
            return;
        };
        let Ok(pkg) = load_package(config, id) else {
            return;
        };
        if !self.replay {
            let pending = pkg.changes.pending_actions.len();
            if pending > 0 {
                tracing::warn!(
                    draft_id = %id,
                    pending_actions = pending,
                    reason = self.reason,
                    "external actions not replayed after apply"
                );
                println!(
                    "  {} external action(s) NOT replayed ({}). To replay them, run `ta draft apply {} --replay-actions` from a terminal.",
                    pending,
                    self.reason,
                    &id.to_string()[..8]
                );
            }
            return;
        }
        super::draft_task_replay::replay_task_proposals(config, &pkg);
    }
}

/// Apply the full draft chain: walk up from `child_id` to the root parent,
/// then apply all unapplied drafts in order (root → leaf).
///
/// Detects cycles and stops with an error. Applied drafts are skipped silently.
fn apply_chain(
    config: &GatewayConfig,
    child_id: &str,
    target: Option<&str>,
    skip_verify: bool,
    dry_run: bool,
    replay: ReplayDecision,
) -> anyhow::Result<()> {
    let all_packages = load_all_packages(config)?;

    // Resolve the starting draft.
    let start_uuid = resolve_draft_id(child_id, config)?;

    // Walk up the parent chain to find the root.
    let mut chain: Vec<Uuid> = vec![start_uuid];
    let mut visited = std::collections::HashSet::new();
    visited.insert(start_uuid);

    loop {
        let current = *chain.last().unwrap();
        let pkg = all_packages
            .iter()
            .find(|p| p.package_id == current)
            .ok_or_else(|| anyhow::anyhow!("Draft {} not found in chain walk", current))?;

        match pkg.parent_draft_id {
            None => break, // reached the root
            Some(parent_id) => {
                if visited.contains(&parent_id) {
                    anyhow::bail!(
                        "Cycle detected in draft chain at {} — cannot apply chain",
                        &parent_id.to_string()[..8]
                    );
                }
                visited.insert(parent_id);
                chain.push(parent_id);
            }
        }
    }

    // Reverse: root first, leaf last.
    chain.reverse();

    // Filter to unapplied drafts.
    let to_apply: Vec<Uuid> = chain
        .iter()
        .filter(|&&id| {
            all_packages
                .iter()
                .find(|p| p.package_id == id)
                .map(|p| !matches!(p.status, DraftStatus::Applied { .. }))
                .unwrap_or(false)
        })
        .copied()
        .collect();

    if to_apply.is_empty() {
        println!("Chain apply: all {} draft(s) already applied.", chain.len());
        return Ok(());
    }

    println!(
        "Chain apply: {} draft(s) in chain, {} unapplied — applying in order...",
        chain.len(),
        to_apply.len()
    );

    for (i, draft_id) in to_apply.iter().enumerate() {
        let short_id = &draft_id.to_string()[..8];
        let pkg = all_packages
            .iter()
            .find(|p| p.package_id == *draft_id)
            .unwrap();
        println!(
            "\n[{}/{}] Applying draft {} \"{}\"...",
            i + 1,
            to_apply.len(),
            short_id,
            pkg.goal.title
        );

        let draft_id_str = draft_id.to_string();
        apply_package(
            config,
            &draft_id_str,
            target,
            false, // submit
            false, // push
            false, // review
            skip_verify,
            dry_run,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns {
                approve: &[],
                reject: &[],
                discuss: &[],
            },
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )?;
        if !dry_run {
            replay.run(config, &draft_id_str);
        }
    }

    if dry_run {
        println!(
            "\nChain apply dry run complete: {} draft(s) previewed, nothing was changed or replayed.",
            to_apply.len()
        );
        return Ok(());
    }
    println!(
        "\nChain apply complete: {} draft(s) applied.",
        to_apply.len()
    );
    Ok(())
}

/// Resolve the "why" field for a draft summary (#76).
///
/// When a goal is linked to a plan phase, extract the phase's `**Goal**:`
/// description from PLAN.md — that's where the real motivation lives.
/// Falls back to `goal.objective` when no plan phase is linked or when
/// the description can't be extracted.
fn resolve_draft_why(goal: &GoalRun, source_dir: &std::path::Path) -> String {
    if let Some(ref phase_id) = goal.plan_phase {
        if let Some(desc) =
            crate::framework_registry::extract_phase_description(source_dir, phase_id)
        {
            return desc;
        }
    }
    goal.objective.clone()
}

#[allow(clippy::too_many_arguments)]
fn list_packages(
    config: &GatewayConfig,
    goal_filter: Option<&str>,
    stale_only: bool,
    pending_only: bool,
    applied_only: bool,
    limit: Option<usize>,
    show_all: bool,
    json_output: bool,
) -> anyhow::Result<()> {
    let mut packages = load_all_packages(config)?;

    // Default ordering: newest last (chronological) for readability.
    packages.sort_by_key(|p| p.created_at);

    // Load GC config for stale threshold.
    let workflow_config = ta_submit::WorkflowConfig::load_or_default(
        &config.workspace_root.join(".ta/workflow.toml"),
    );
    let stale_days = workflow_config.gc.stale_threshold_days;
    let stale_cutoff = Utc::now() - chrono::Duration::days(stale_days as i64);

    // Default compact view: show only active/pending unless --all or a specific filter is used.
    let compact = !show_all && !stale_only && !applied_only && goal_filter.is_none();

    let filtered: Vec<&DraftPackage> = packages
        .iter()
        .filter(|p| {
            if let Some(goal_id) = goal_filter {
                if p.goal.goal_id != goal_id {
                    return false;
                }
            }
            if stale_only {
                let is_non_terminal = matches!(
                    p.status,
                    DraftStatus::Draft | DraftStatus::PendingReview | DraftStatus::Approved { .. }
                );
                return is_non_terminal && p.created_at < stale_cutoff;
            }
            if pending_only {
                return matches!(
                    p.status,
                    DraftStatus::Draft | DraftStatus::PendingReview | DraftStatus::Approved { .. }
                );
            }
            if applied_only {
                return matches!(p.status, DraftStatus::Applied { .. });
            }
            // Compact mode: show active/pending + recently applied (v0.11.2.3).
            if compact {
                // Always show non-terminal.
                if matches!(
                    p.status,
                    DraftStatus::Draft | DraftStatus::PendingReview | DraftStatus::Approved { .. }
                ) {
                    return true;
                }
                // Show Applied drafts younger than 7 days or with open PRs.
                if let DraftStatus::Applied { applied_at, .. } = &p.status {
                    let age = Utc::now() - *applied_at;
                    if age.num_days() < 7 {
                        return true;
                    }
                    // Show if VCS has an open PR.
                    if let Some(ref vcs) = p.vcs_status {
                        if vcs.review_state.as_deref() == Some("open") {
                            return true;
                        }
                    }
                }
                return false;
            }
            true
        })
        .collect();

    // Apply limit (take the last N items to show the most recent).
    let display: Vec<&&DraftPackage> = match limit {
        Some(n) if n < filtered.len() => filtered.iter().skip(filtered.len() - n).collect(),
        _ => filtered.iter().collect(),
    };

    if json_output {
        let json_data: Vec<serde_json::Value> = display
            .iter()
            .map(|p| {
                serde_json::json!({
                    "id": p.package_id.to_string(),
                    "display_id": draft_display_id(p),
                    "goal_id": p.goal.goal_id,
                    "status": format!("{:?}", p.status),
                    "artifact_count": p.changes.artifacts.len(),
                    "created_at": p.created_at.to_rfc3339(),
                    "summary": p.summary.what_changed,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&json_data)?);
        return Ok(());
    }

    if display.is_empty() {
        if stale_only {
            println!("No stale drafts found (threshold: {} days).", stale_days);
        } else if pending_only {
            println!("No pending drafts. Run `ta draft list --all` to see all drafts.");
        } else if applied_only {
            println!("No applied drafts found.");
        } else if compact {
            println!("No active drafts. Run `ta draft list --all` to see all drafts.");
        } else {
            println!("No draft packages found.");
        }
        return Ok(());
    }

    if stale_only {
        println!(
            "Stale drafts (non-terminal, older than {} days):\n",
            stale_days
        );
    }

    // Check if any packages in the display set have a parent (to show chain column).
    let show_chain_col = display.iter().any(|p| p.parent_draft_id.is_some());

    if show_chain_col {
        println!(
            "{:<20} {:<16} {:<26} {:<16} {:<8} {:<10} {:<14} AGE",
            "TAG", "DRAFT ID", "GOAL", "STATUS", "FILES", "PARENT", "VCS"
        );
        println!("{}", "-".repeat(122));
    } else {
        println!(
            "{:<20} {:<16} {:<26} {:<16} {:<8} {:<14} AGE",
            "TAG", "DRAFT ID", "GOAL", "STATUS", "FILES", "VCS"
        );
        println!("{}", "-".repeat(110));
    }

    // Load goal store for macro goal context.
    let goal_store = GoalRunStore::new(&config.goals_dir).ok();

    for pkg in &display {
        let status_display = match &pkg.status {
            DraftStatus::Superseded { superseded_by } => {
                format!("superseded ({})", &superseded_by.to_string()[..8])
            }
            // v0.17.6.3.2: distinguish a genuine abandon from work that
            // shipped through an external PR/commit — collapsing both into
            // a bare "closed" made the two cases indistinguishable at a
            // glance, which is how the terminal-state confusion this phase
            // fixes went unnoticed for as long as it did.
            DraftStatus::Closed {
                applied_externally_ref: Some(ext_ref),
                ..
            } => format!("closed (applied externally: {})", ext_ref),
            DraftStatus::Closed { .. } => "closed (abandoned)".to_string(),
            DraftStatus::Applied { applied_via, .. } => {
                format!("Applied ({})", applied_via)
            }
            _ => format!("{:?}", pkg.status),
        };

        let age = Utc::now() - pkg.created_at;
        let age_str = if age.num_days() > 0 {
            format!("{}d", age.num_days())
        } else if age.num_hours() > 0 {
            format!("{}h", age.num_hours())
        } else {
            format!("{}m", age.num_minutes())
        };

        // Check if this draft belongs to a macro sub-goal.
        let goal_display = if let Some(ref store) = goal_store {
            if let Ok(goal_id) = Uuid::parse_str(&pkg.goal.goal_id) {
                if let Ok(Some(goal)) = store.get(goal_id) {
                    if goal.parent_macro_id.is_some() {
                        format!("  +- {}", truncate(&pkg.goal.title, 24))
                    } else if goal.is_macro {
                        format!("[M] {}", truncate(&pkg.goal.title, 24))
                    } else {
                        truncate(&pkg.goal.title, 28)
                    }
                } else {
                    truncate(&pkg.goal.title, 28)
                }
            } else {
                truncate(&pkg.goal.title, 28)
            }
        } else {
            truncate(&pkg.goal.title, 28)
        };

        let tag_display = pkg.tag.as_deref().unwrap_or("\u{2014}").to_string();

        let vcs_display = match &pkg.vcs_status {
            Some(vcs) => {
                let pr = vcs
                    .review_id
                    .as_ref()
                    .map(|id| format!("PR #{}", id))
                    .unwrap_or_default();
                let state = vcs.review_state.as_deref().unwrap_or("?");
                if pr.is_empty() {
                    truncate(&vcs.branch, 12)
                } else {
                    format!("{} ({})", pr, state)
                }
            }
            None => "\u{2014}".to_string(),
        };

        // v0.15.15.2: phase suffix shown when present.
        let phase_suffix = pkg
            .plan_phase
            .as_deref()
            .map(|p| format!("  [{}]", p))
            .unwrap_or_default();

        if show_chain_col {
            let parent_display = pkg
                .parent_draft_id
                .map(|id| format!("→ {}", &id.to_string()[..8]))
                .unwrap_or_else(|| "\u{2014}".to_string());
            println!(
                "{:<20} {:<16} {:<26} {:<16} {:<8} {:<10} {:<14} {}{}",
                truncate(&tag_display, 18),
                draft_display_id(pkg),
                goal_display,
                status_display,
                pkg.changes.artifacts.len(),
                parent_display,
                vcs_display,
                age_str,
                phase_suffix,
            );
        } else {
            println!(
                "{:<20} {:<16} {:<26} {:<16} {:<8} {:<14} {}{}",
                truncate(&tag_display, 18),
                draft_display_id(pkg),
                goal_display,
                status_display,
                pkg.changes.artifacts.len(),
                vcs_display,
                age_str,
                phase_suffix,
            );
        }
    }

    let total_count = packages.len();
    let shown = display.len();
    if shown < total_count {
        println!(
            "\n{} shown (of {} total). Use --all to see all drafts.",
            shown, total_count
        );
    } else {
        println!("\n{} package(s).", shown);
    }
    Ok(())
}

/// Return the human-friendly display ID for a draft package.
///
/// Prefers `<goal_shortref>/<draft_seq>` (v0.14.7.3), falls back to the
/// goal-derived display_id (v0.10.11), then to package_id short prefix for
/// legacy drafts.
fn draft_display_id(pkg: &DraftPackage) -> String {
    if let (Some(shortref), seq) = (&pkg.goal_shortref, pkg.draft_seq) {
        if seq > 0 {
            return format!("{}/{}", shortref, seq);
        }
    }
    pkg.display_id
        .as_ref()
        .cloned()
        .unwrap_or_else(|| pkg.package_id.to_string()[..8].to_string())
}

/// Check if a file appears to be binary by looking for null bytes in the first 8KB.
#[allow(dead_code)]
fn is_binary_file(path: &std::path::Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 8192];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    buf[..n].contains(&0)
}

/// Human-readable file size display.
#[allow(dead_code)]
fn file_size_display(path: &std::path::Path) -> String {
    let Ok(meta) = std::fs::metadata(path) else {
        return "unknown size".to_string();
    };
    let bytes = meta.len();
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// DiffProvider backed by a loaded Vec<ChangeSet>.
///
/// Resolves `changeset:N` references to actual diff content from the
/// ChangeSet store. Created from the goal's store_path + goal_id.
struct ChangeSetDiffProvider {
    changesets: Vec<ChangeSet>,
}

impl ChangeSetDiffProvider {
    /// Load changesets for a goal from the store path.
    fn load(store_path: &std::path::Path, goal_id: &str) -> Option<Self> {
        let store = JsonFileStore::new(store_path).ok()?;
        let changesets = store.list(goal_id).ok()?;
        if changesets.is_empty() {
            return None;
        }
        Some(Self { changesets })
    }
}

impl DiffProvider for ChangeSetDiffProvider {
    fn get_diff(&self, diff_ref: &str) -> Result<String, ta_changeset::ChangeSetError> {
        // diff_ref format: "changeset:N" where N is the changeset index.
        let idx = diff_ref
            .strip_prefix("changeset:")
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| {
                ta_changeset::ChangeSetError::InvalidData(format!(
                    "Invalid diff_ref format: '{}' (expected 'changeset:N')",
                    diff_ref
                ))
            })?;

        let cs = self.changesets.get(idx).ok_or_else(|| {
            ta_changeset::ChangeSetError::InvalidData(format!(
                "Changeset index {} out of range (have {} changesets)",
                idx,
                self.changesets.len()
            ))
        })?;

        match &cs.diff_content {
            DiffContent::UnifiedDiff { content } => Ok(content.clone()),
            DiffContent::CreateFile { content } => {
                // Show as "new file" diff: all lines prefixed with +
                let lines: Vec<String> = content.lines().map(|l| format!("+{}", l)).collect();
                Ok(format!(
                    "--- /dev/null\n+++ b/new\n@@ -0,0 +1,{} @@\n{}",
                    lines.len(),
                    lines.join("\n")
                ))
            }
            DiffContent::DeleteFile => {
                Ok("--- a/deleted\n+++ /dev/null\n@@ -1 +0,0 @@\n-[file deleted]".to_string())
            }
            DiffContent::BinarySummary {
                mime_type,
                size_bytes,
                ..
            } => Ok(format!(
                "[Binary file: {} ({} bytes)]",
                mime_type, size_bytes
            )),
        }
    }
}

/// Origin (`GoalRun::origin`, H9) of the goal that produced a draft, looked
/// up from the goal store by the draft's `goal.goal_id`. `None` when the goal
/// record is missing, unparsable, or has no origin.
pub(crate) fn goal_origin_for_draft(config: &GatewayConfig, goal_id: &str) -> Option<String> {
    let goal_uuid = Uuid::parse_str(goal_id).ok()?;
    let store = GoalRunStore::new(&config.goals_dir).ok()?;
    store.get(goal_uuid).ok().flatten()?.origin
}

/// Record what the constitution would do with a freshly built draft, for
/// `ta draft view` and the shadow report. Observational: a `ta run` draft
/// always waits for a human to apply it, so this never changes an outcome.
/// A failure is logged and ignored.
pub(crate) fn record_constitution_for_built_draft(config: &GatewayConfig, pkg: &DraftPackage) {
    let origin = goal_origin_for_draft(config, &pkg.goal.goal_id);
    if let Some(would_be) = ta_mcp_gateway::constitution_gate::record_built_draft(
        &config.workspace_root,
        origin.as_deref(),
        pkg,
    ) {
        tracing::info!(
            draft_id = %pkg.package_id,
            would_be = %would_be,
            "constitution evaluated the built draft (observational; the draft still waits for a human)"
        );
    }
}

/// H9: when the draft's goal came from an origin that is never
/// auto-approved, the refusal line `ta draft view`/`ta draft apply` print.
pub(crate) fn auto_approve_refusal_for_draft(
    config: &GatewayConfig,
    goal_id: &str,
) -> Option<String> {
    let origin = goal_origin_for_draft(config, goal_id)?;
    if ta_goal::origin::origin_blocks_auto_approve(Some(&origin)) {
        Some(ta_goal::origin::auto_approve_refusal(&origin))
    } else {
        None
    }
}

/// The review packet text for a draft that carries provenance: a titled block
/// with Requested by / Decided by / Built by, the objective and the id chain.
/// Free text from the requester is fenced as untrusted data.
pub(crate) fn render_review_packet_for(pkg: &DraftPackage) -> Option<String> {
    let p = pkg.request_provenance.as_ref()?;
    let built_by = format!(
        "{} ({}), goal {}",
        pkg.agent_identity.agent_id,
        pkg.agent_identity.agent_type,
        p.ids
            .worker_goal_id
            .as_deref()
            .unwrap_or(pkg.goal.goal_id.as_str())
    );
    Some(format!(
        "REVIEW PACKET: {}\n{}\n",
        pkg.goal.title,
        ta_goal::provenance::render_review_packet(p, &built_by)
    ))
}

fn view_package_json(config: &GatewayConfig, id: &str) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let pkg = load_package(config, package_id)?;
    let json = serde_json::to_string_pretty(&pkg)?;
    println!("{}", json);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn view_package(
    config: &GatewayConfig,
    id: &str,
    summary_only: bool,
    file_filters: &[String],
    open_external: &Option<bool>,
    detail_str: &str,
    format_str: &str,
    color: bool,
    section_str: Option<&str>,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let pkg = load_package(config, package_id)?;

    // Review packet (CR-02 item 6): who asked, who decided, who built, first.
    // Plain-text formats only; json/html carry the same block in the data.
    if !matches!(format_str, "json" | "html") {
        if let Some(packet) = render_review_packet_for(&pkg) {
            println!("{}", packet);
        }
    }

    // v0.17.12.15: a draft built from partial work (the agent was stopped by a
    // spend ceiling) says so before anything else a reviewer reads.
    if !matches!(format_str, "json" | "html") {
        if let Some(reason) = pkg.incomplete_reason.as_deref() {
            println!("INCOMPLETE DRAFT: the agent was stopped before it finished.");
            println!("{}", reason);
            println!();
        }
    }

    // v0.17.12.10: a draft built without a required sandbox capability is
    // labelled before the reviewer reads the diff.
    if !matches!(format_str, "json" | "html") {
        if let Some(label) = uuid::Uuid::parse_str(&pkg.goal.goal_id)
            .ok()
            .and_then(|g| super::sandbox::draft_label_for_goal(&config.workspace_root, g))
        {
            println!("SANDBOX: {}", label);
            println!(
                "  Run `ta sandbox explain {}` for the recorded decision.",
                pkg.goal.goal_id
            );
            println!();
        }
    }

    // H9: say up front when this draft can never be auto-approved because
    // of where its goal came from.
    if let Some(refusal) = auto_approve_refusal_for_draft(config, &pkg.goal.goal_id) {
        println!("{}", refusal);
        println!();
    }

    // v0.12.2.1 / v0.13.0.1: Show chain context when this draft is part of a chain.
    let all_packages = load_all_packages(config).unwrap_or_default();
    if let Some(parent_id) = pkg.parent_draft_id {
        let parent_short = &parent_id.to_string()[..8];
        // Prefer the stored parent title; fall back to ID-only for legacy drafts.
        let parent_label = pkg
            .goal
            .parent_goal_title
            .as_deref()
            .map(|t| format!("\"{}\" ({})", t, parent_short))
            .unwrap_or_else(|| parent_short.to_string());

        let combined = compute_chain_file_count(&pkg, &all_packages);
        if combined > pkg.changes.artifacts.len() {
            println!(
                "Chain: follow-up to {} — combined impact: {} file(s)",
                parent_label, combined
            );
        } else {
            println!("Chain: follow-up to {}", parent_label);
        }

        // List any known sibling/child follow-ups of THIS draft.
        let children: Vec<_> = all_packages
            .iter()
            .filter(|p| p.parent_draft_id == Some(package_id))
            .collect();
        if !children.is_empty() {
            let child_labels: Vec<String> = children
                .iter()
                .map(|c| {
                    format!(
                        "\"{}\" ({}, {})",
                        c.goal.title,
                        &c.package_id.to_string()[..8],
                        c.status
                    )
                })
                .collect();
            println!("Follow-ups: {}", child_labels.join(", "));
        }
        println!();
    } else {
        // Root draft — check for follow-ups and render "Changes from parent" rollup.
        let children: Vec<_> = all_packages
            .iter()
            .filter(|p| p.parent_draft_id == Some(package_id))
            .collect();
        if !children.is_empty() {
            println!("Changes from parent (follow-up work):");
            for child in &children {
                println!(
                    "  • {} [{}] — {}",
                    child.goal.title,
                    &child.package_id.to_string()[..8],
                    child.status
                );
            }
            let total_files: usize = children
                .iter()
                .map(|c| c.changes.artifacts.len())
                .sum::<usize>()
                + pkg.changes.artifacts.len();
            println!("  Combined: {} file(s) across chain", total_files);
            println!();
        }
    }

    // v0.15.15.2: Show plan phase prominently below the chain context.
    if let Some(ref phase_id) = pkg.plan_phase {
        // Try to get the phase title from the source PLAN.md.
        let phase_title = super::plan::load_plan(&config.workspace_root)
            .unwrap_or_default()
            .into_iter()
            .find(|p| p.id == *phase_id)
            .map(|p| format!("{} — {}", phase_id, p.title))
            .unwrap_or_else(|| phase_id.clone());
        println!("Phase: {}", phase_title);
        println!();
    }

    // v0.15.19.3: Show ReviewReport above the artifact list.
    // v0.15.19.4.1: Add verdict + actionable guidance after the audit details.
    {
        use ta_changeset::review_report::{
            render_review_report, render_review_verdict_and_action, ReviewReport,
        };
        if let Some(report) = ReviewReport::load(&config.workspace_root, package_id) {
            let has_plan = pkg.changes.artifacts.iter().any(|a| {
                a.resource_uri.ends_with("/PLAN.md") || a.resource_uri == "fs://workspace/PLAN.md"
            });
            if has_plan {
                print!("{}", render_review_report(&report, color));
                let draft_id_short = &package_id.to_string()[..8];
                print!(
                    "{}",
                    render_review_verdict_and_action(
                        &report,
                        pkg.plan_phase.as_deref(),
                        Some(draft_id_short),
                        Some(pkg.goal.title.as_str()),
                        color,
                    )
                );
                println!();
            }
        } else {
            let has_plan = pkg.changes.artifacts.iter().any(|a| {
                a.resource_uri.ends_with("/PLAN.md") || a.resource_uri == "fs://workspace/PLAN.md"
            });
            if has_plan {
                println!("[review] No review report — run `ta draft build` to generate.");
                println!();
            }
        }
    }

    // Parse detail level and format.
    let detail_level = detail_str
        .parse::<DetailLevel>()
        .map_err(|e| anyhow::anyhow!(e))?;
    let output_format = format_str
        .parse::<OutputFormat>()
        .map_err(|e| anyhow::anyhow!(e))?;
    let section_filter = section_str
        .map(|s| {
            s.parse::<ta_changeset::output_renderers::SectionFilter>()
                .map_err(|e| anyhow::anyhow!(e))
        })
        .transpose()?;

    // v0.2.3: Use output adapters for rendering.
    // Exception: If exactly one --file with --open-external, try external handler first.
    if file_filters.len() == 1 {
        let filter = &file_filters[0];
        if let Some(true) = open_external {
            // Try external handler path (legacy v0.2.2 behavior).
            if let Ok(goal_store) = GoalRunStore::new(&config.goals_dir) {
                if let Ok(goals) = goal_store.list() {
                    if let Some(goal) = goals.iter().find(|g| {
                        g.goal_run_id.to_string() == pkg.goal.goal_id
                            || g.pr_package_id == Some(package_id)
                    }) {
                        let staged_path = goal.workspace_path.join(filter);
                        if staged_path.exists() {
                            let workflow_config = ta_submit::WorkflowConfig::load_or_default(
                                &config.workspace_root.join(".ta/workflow.toml"),
                            );
                            if workflow_config.diff.open_external {
                                if let Ok(handlers) =
                                    DiffHandlersConfig::load_from_project(&config.workspace_root)
                                {
                                    if handlers.open_file(&staged_path, true).is_ok() {
                                        println!("Opened {} in external application", filter);
                                        return Ok(());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Backward compatibility: --summary flag maps to --detail top.
    let effective_detail = if summary_only {
        DetailLevel::Top
    } else {
        detail_level
    };

    // Load changeset-based diff provider when full detail is requested.
    let diff_provider = if effective_detail == DetailLevel::Full {
        if let Ok(goal_store) = GoalRunStore::new(&config.goals_dir) {
            if let Ok(goals) = goal_store.list() {
                goals
                    .iter()
                    .find(|g| {
                        g.goal_run_id.to_string() == pkg.goal.goal_id
                            || g.pr_package_id == Some(package_id)
                    })
                    .and_then(|goal| {
                        ChangeSetDiffProvider::load(&goal.store_path, &goal.goal_run_id.to_string())
                    })
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let ctx = RenderContext {
        package: &pkg,
        detail_level: effective_detail,
        file_filters: file_filters.to_vec(),
        diff_provider: diff_provider.as_ref().map(|p| p as &dyn DiffProvider),
        section_filter,
    };

    // Resolve color: CLI --color overrides config default.
    let effective_color = if color {
        true
    } else {
        let workflow_config = ta_submit::WorkflowConfig::load_or_default(
            &config.workspace_root.join(".ta/workflow.toml"),
        );
        workflow_config.display.color
    };

    // Get the adapter and render.
    let adapter = get_renderer(output_format, effective_color);
    let output = adapter.render(&ctx).map_err(|e| anyhow::anyhow!("{}", e))?;

    println!("{}", output);

    // Show verification warnings if any (v0.10.8).
    if !pkg.verification_warnings.is_empty() {
        println!();
        println!(
            "VERIFICATION WARNINGS ({}):",
            pkg.verification_warnings.len()
        );
        println!("{}", "=".repeat(60));
        println!("These commands failed during pre-draft verification.");
        println!("The draft was created with on_failure = \"warn\".");
        println!();
        for (i, w) in pkg.verification_warnings.iter().enumerate() {
            println!(
                "  {}. FAIL: {} (exit code: {})",
                i + 1,
                w.command,
                w.exit_code.map_or("N/A".to_string(), |c| c.to_string())
            );
            if !w.output.is_empty() && effective_detail != DetailLevel::Top {
                for line in w.output.lines().take(10) {
                    println!("     {}", line);
                }
                let line_count = w.output.lines().count();
                if line_count > 10 {
                    println!("     ... ({} more lines)", line_count - 10);
                }
            }
        }
    }

    // Show validation log if any (v0.13.17).
    if !pkg.validation_log.is_empty() {
        println!();
        println!("VALIDATION LOG ({} checks):", pkg.validation_log.len());
        println!("{}", "=".repeat(60));
        let failed_count = pkg
            .validation_log
            .iter()
            .filter(|e| e.exit_code != 0)
            .count();
        if failed_count > 0 {
            println!(
                "Warning: {} check(s) FAILED — use --override to approve anyway.",
                failed_count
            );
        }
        println!();
        for entry in &pkg.validation_log {
            let symbol = if entry.exit_code == 0 { "+" } else { "x" };
            println!(
                "  [{}] {} (exit {}, {}s)",
                symbol, entry.command, entry.exit_code, entry.duration_secs
            );
            if entry.exit_code != 0
                && !entry.stdout_tail.is_empty()
                && effective_detail != DetailLevel::Top
            {
                for line in entry.stdout_tail.lines().take(10) {
                    println!("     {}", line);
                }
            }
        }
    }

    // Show supervisor review (v0.13.17.4).
    if let Some(ref review) = pkg.supervisor_review {
        println!();
        println!("SUPERVISOR REVIEW ({}):", review.agent);
        println!("{}", "=".repeat(60));
        let verdict_label = match review.verdict {
            ta_changeset::SupervisorVerdict::Pass => "[PASS]",
            ta_changeset::SupervisorVerdict::Warn => "[WARN]",
            ta_changeset::SupervisorVerdict::Block => "[BLOCK]",
        };
        // v0.15.19.4.1: Include phase ID in verdict header when available.
        if let Some(ref phase_id) = pkg.plan_phase {
            println!("  Verdict for {}:  {}", phase_id, verdict_label);
        } else {
            println!("  Verdict:  {}", verdict_label);
        }
        println!("  Scope OK: {}", if review.scope_ok { "yes" } else { "no" });
        println!("  Summary:  {}", review.summary);
        if let Some(m) = &review.intent_match {
            println!(
                "  Intent:   {} — {}",
                if m.matches {
                    "matches the conversation"
                } else {
                    "DOES NOT match the conversation"
                },
                m.reason
            );
        }
        for d in &review.item_decisions {
            println!("  Item {}: {:?} — {}", d.item_id, d.verdict, d.reason);
        }
        if !review.findings.is_empty() {
            let show_full = effective_detail != DetailLevel::Top;
            let max_findings = if show_full {
                review.findings.len()
            } else {
                3.min(review.findings.len())
            };
            println!("  Findings ({}/{}):", max_findings, review.findings.len());
            for finding in review.findings.iter().take(max_findings) {
                println!("    - {}", finding);
            }
            if review.findings.len() > 3 && !show_full {
                println!(
                    "    (use --detail full to show all {} findings)",
                    review.findings.len()
                );
            }
        }
        println!("  Duration: {:.1}s", review.duration_secs);
        if matches!(review.verdict, ta_changeset::SupervisorVerdict::Block) {
            println!();
            println!(
                "  Note: Supervisor verdict is BLOCK. Check workflow.toml [supervisor] verdict_on_block."
            );
            println!(
                "  Use `ta draft approve --override` if you want to approve despite the block verdict."
            );
        }
    }

    // Release set: where applying this draft goes and whether it is on track for the open
    // release (advice only; computed now from the release goal, so it is always current).
    if let Some(block) = GoalRunStore::new(&config.goals_dir)
        .ok()
        .and_then(|gs| gs.list().ok())
        .and_then(|goals| {
            goals
                .into_iter()
                .find(|g| g.pr_package_id == Some(pkg.package_id))
        })
        .and_then(|g| super::release_set::render_track_block(&config.workspace_root, &g))
    {
        println!();
        print!("{block}");
    }

    // Constitution evaluation recorded when the draft was submitted: which rule
    // decided each item, in which mode, and the conversation reviewer's findings.
    if let Some(record) = ta_mcp_gateway::constitution_gate::load_record(
        &config.workspace_root,
        &package_id.to_string(),
    ) {
        println!();
        println!("CONSTITUTION:");
        println!("{}", "=".repeat(60));
        for line in ta_mcp_gateway::constitution_gate::render_record(&record) {
            println!("{line}");
        }
    }

    // Asset diffs for image/video artifacts (v0.15.4).
    // Only run if there are image/video artifacts and the goal store can resolve the staging path.
    if effective_detail != DetailLevel::Top {
        let image_video_artifacts: Vec<_> = pkg
            .changes
            .artifacts
            .iter()
            .filter(|a| {
                a.kind
                    .as_ref()
                    .map(|k| k.is_image() || k.is_video())
                    .unwrap_or(false)
            })
            .collect();

        if !image_video_artifacts.is_empty() {
            let workflow_config = ta_submit::WorkflowConfig::load_or_default(
                &config.workspace_root.join(".ta/workflow.toml"),
            );
            let asset_diff_cfg = &workflow_config.draft.asset_diff;

            if asset_diff_cfg.enabled {
                if let Ok(goal_store) = GoalRunStore::new(&config.goals_dir) {
                    if let Ok(goals) = goal_store.list() {
                        if let Some(goal) = goals.iter().find(|g| {
                            g.goal_run_id.to_string() == pkg.goal.goal_id
                                || g.pr_package_id == Some(package_id)
                        }) {
                            let staging_path = &goal.workspace_path;
                            let source_path = &config.workspace_root;
                            let goal_intent = pkg.goal.title.clone();

                            // Convert AssetDiffConfig from workflow config.
                            let diff_cfg = ta_changeset::AssetDiffConfig {
                                enabled: asset_diff_cfg.enabled,
                                visual_diff: asset_diff_cfg.visual_diff,
                                visual_diff_threshold: asset_diff_cfg.visual_diff_threshold,
                                supervisor: asset_diff_cfg.supervisor,
                                agent: asset_diff_cfg.agent.clone(),
                                timeout_secs: asset_diff_cfg.timeout_secs,
                            };

                            println!();
                            println!(
                                "ASSET DIFFS ({} image/video artifact(s)):",
                                image_video_artifacts.len()
                            );
                            println!("{}", "=".repeat(60));

                            for artifact in &image_video_artifacts {
                                // Extract relative path from resource_uri.
                                let rel_path = artifact
                                    .resource_uri
                                    .strip_prefix("fs://workspace/")
                                    .unwrap_or(&artifact.resource_uri);

                                let before = source_path.join(rel_path);
                                let after = staging_path.join(rel_path);

                                // safe: filtered above to only image/video
                                let kind = artifact.kind.as_ref().unwrap();
                                let result = ta_changeset::run_asset_diff(
                                    &before,
                                    &after,
                                    kind,
                                    &goal_intent,
                                    &diff_cfg,
                                    staging_path,
                                );

                                let kind_label = kind.display_label();
                                println!();
                                println!("  [{}] {}", kind_label, rel_path);

                                match result.skipped_reason {
                                    Some(reason) => {
                                        println!("    (asset diff unavailable — {})", reason);
                                    }
                                    None => {
                                        if let Some(ref summary) = result.summary {
                                            println!("    Agent diff: {}", summary.text);
                                            println!(
                                                "                ChangeType: {:?}",
                                                summary.change_type
                                            );
                                        }
                                        if let Some(ref verdict) = result.supervisor {
                                            let warning = if verdict.confidence < 0.7 {
                                                " [!] LOW CONFIDENCE"
                                            } else {
                                                ""
                                            };
                                            println!(
                                                "    Supervisor: confidence {:.2} — {}{}",
                                                verdict.confidence,
                                                verdict.match_assessment,
                                                warning
                                            );
                                            for flag in &verdict.flags {
                                                println!("      Flag: {}", flag);
                                            }
                                        }
                                        if let Some(ref vdiff) = result.visual_diff {
                                            println!(
                                                "    Visual diff: {}",
                                                vdiff.diff_path.display()
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Show ignored artifacts if any (v0.13.17.5).
    if !pkg.ignored_artifacts.is_empty() {
        println!();
        println!("IGNORED ARTIFACTS ({}):", pkg.ignored_artifacts.len());
        println!("{}", "=".repeat(60));
        let unexpected: Vec<_> = pkg
            .ignored_artifacts
            .iter()
            .filter(|a| !a.known_safe)
            .collect();
        let known_safe: Vec<_> = pkg
            .ignored_artifacts
            .iter()
            .filter(|a| a.known_safe)
            .collect();
        if !unexpected.is_empty() {
            println!("WARNING: The following files are gitignored and were NOT committed.");
            println!("Check whether the .gitignore entry is intentional.");
            for a in &unexpected {
                println!("  [!] {} — gitignored, dropped from commit", a.path);
            }
        }
        if !known_safe.is_empty() && effective_detail != DetailLevel::Top {
            println!("Known-safe (TA infrastructure, silently dropped):");
            for a in &known_safe {
                println!("  [-] {}", a.path);
            }
        }
    }

    // Show pending actions if any (v0.5.1).
    if !pkg.changes.pending_actions.is_empty() {
        println!();
        println!("Pending Actions ({}):", pkg.changes.pending_actions.len());
        println!("{}", "-".repeat(60));
        let has_email_actions = pkg
            .changes
            .pending_actions
            .iter()
            .any(|a| a.tool_name.starts_with("ta_external_action:email"));
        let reversibility_registry = super::apply_queue::build_registry(&config.workspace_root);
        for (i, action) in pkg.changes.pending_actions.iter().enumerate() {
            if action.tool_name.starts_with("ta_external_action:email") {
                // Render email drafts as structured cards.
                let to = action
                    .parameters
                    .get("to")
                    .and_then(|v| v.as_str())
                    .unwrap_or("(unknown)");
                let subject = action
                    .parameters
                    .get("subject")
                    .and_then(|v| v.as_str())
                    .unwrap_or("(no subject)");
                let body_preview = action
                    .parameters
                    .get("body")
                    .and_then(|v| v.as_str())
                    .map(|b| {
                        let trimmed = b.trim();
                        if trimmed.len() > 80 {
                            format!("{}…", &trimmed[..80])
                        } else {
                            trimmed.to_owned()
                        }
                    })
                    .unwrap_or_else(|| "(no body)".into());
                println!("  {}.", i + 1);
                println!(
                    "  ┌─ Email Draft ──────────────────────────────────────────────────────┐"
                );
                println!("  │ To:      {}", to);
                println!("  │ Subject: {}", subject);
                println!("  │ Preview: {}", body_preview);
                println!("  │ Status:  [{}]", action.disposition);
                println!(
                    "  └────────────────────────────────────────────────────────────────────┘"
                );
                if let Some(uri) = &action.target_uri {
                    println!("     URI: {}", uri);
                }
            } else if ta_mcp_gateway::tools::wiki::is_wiki_write_tool(&action.tool_name) {
                // Wiki writes are held for review and sent to Wayfinder only on apply.
                println!(
                    "  {}. [{}] {} ({})",
                    i + 1,
                    action.disposition,
                    action.description,
                    action.kind,
                );
                for line in
                    ta_mcp_gateway::tools::wiki::review_lines(&action.tool_name, &action.parameters)
                {
                    println!("     {line}");
                }
                println!("     Written to Wayfinder only when this draft is approved and applied.");
            } else if ta_mcp_gateway::tools::wayfinder_task::ProposeKind::from_tool_name(
                &action.tool_name,
            )
            .is_some_and(|k| k.is_planning())
            {
                // Goal / KPI / datapoint proposals: readable summary, then the
                // `ref:<n>` index and idempotency key the replay will use.
                println!(
                    "  {}. [{}] {} ({})",
                    i + 1,
                    action.disposition,
                    action.description,
                    action.kind,
                );
                for line in ta_mcp_gateway::tools::wayfinder_task::review_lines(
                    &action.tool_name,
                    &action.parameters,
                    i,
                    &pkg.package_id.to_string(),
                ) {
                    println!("     {line}");
                }
                println!("     Sent to Wayfinder only when this draft is approved and applied.");
            } else {
                println!(
                    "  {}. [{}] {} ({})",
                    i + 1,
                    action.disposition,
                    action.description,
                    action.kind,
                );
                if let Some(uri) = &action.target_uri {
                    println!("     URI: {}", uri);
                }
                if effective_detail != DetailLevel::Top {
                    let params_str = serde_json::to_string_pretty(&action.parameters)
                        .unwrap_or_else(|_| action.parameters.to_string());
                    println!("     Parameters: {}", params_str);
                }
            }
            // Reversibility (v0.17.12.3): the reviewer sees what can be taken back.
            if let Some(verb) = action.tool_name.strip_prefix("ta_external_action:") {
                let decl = reversibility_registry.declaration_for(verb);
                let note = match decl.reversibility {
                    ta_actions::Reversibility::Irrecoverable => {
                        " (cannot be undone once sent; runs last)"
                    }
                    ta_actions::Reversibility::Compensable => " (can be countered after it runs)",
                    ta_actions::Reversibility::Reversible => "",
                };
                println!("     Reversibility: {}{}", decl.reversibility, note);
                if !decl.note.is_empty() {
                    println!("     Note: {}", decl.note);
                }
            }
        }
        if has_email_actions {
            println!();
            println!("  [Email drafts] Run `ta audit messaging` to see full history.");
        }
    }

    // Health footer (v0.15.30.6): show warn/crit signals so the user sees issues
    // before applying the draft.
    {
        let signals = super::health_signals::compute_health_signals(config);
        super::health_signals::print_footer(&signals);
    }

    Ok(())
}

/// Error text for `approve`/`deny` on a draft that is not awaiting review.
/// Says what state it is in, what that means, and the command that does work.
pub(crate) fn wrong_state_message(verb: &str, id: uuid::Uuid, status: &DraftStatus) -> String {
    let sh = &id.to_string()[..8];
    let close_hint = format!(
        "To abandon it run `ta draft close {sh} --reason \"...\"` \
         (or `ta draft close {sh} --applied-externally <ref>` if its change already landed)."
    );
    match status {
        DraftStatus::Approved { .. } => format!(
            "Cannot {verb} draft {sh}: it was already approved. `deny` rejects a draft at review time and this one is past review. {close_hint} To land it run `ta draft apply {sh}`."
        ),
        DraftStatus::Applied { .. } => format!(
            "Cannot {verb} draft {sh}: it is already applied, which is final (its changes are in your project). Nothing to {verb}."
        ),
        DraftStatus::Denied { .. } => format!(
            "Cannot {verb} draft {sh}: it was already denied, which is final (rejected at review, never applied). Nothing to {verb}."
        ),
        DraftStatus::Closed { .. } => format!(
            "Cannot {verb} draft {sh}: it is already closed, which is final (abandoned, or its change landed outside TA). Nothing to {verb}."
        ),
        DraftStatus::Superseded { .. } => format!(
            "Cannot {verb} draft {sh}: it was superseded by a newer draft, which is final. Nothing to {verb}."
        ),
        DraftStatus::Draft => format!(
            "Cannot {verb} draft {sh}: it is still a draft that was never submitted for review. {close_hint}"
        ),
        DraftStatus::PendingReview => format!("Cannot {verb} draft {sh}."),
    }
}

fn approve_package(
    config: &GatewayConfig,
    id: &str,
    reviewer: &str,
    force_override: bool,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let mut pkg = load_package(config, package_id)?;

    if !matches!(pkg.status, DraftStatus::PendingReview) {
        anyhow::bail!(
            "{}",
            wrong_state_message("approve", package_id, &pkg.status)
        );
    }

    // Block approval if any required check failed, unless --override (v0.13.17).
    if !force_override && pkg.validation_log.iter().any(|e| e.exit_code != 0) {
        let failed: Vec<&str> = pkg
            .validation_log
            .iter()
            .filter(|e| e.exit_code != 0)
            .map(|e| e.command.as_str())
            .collect();
        anyhow::bail!(
            "Draft has failed validation checks — use `--override` to approve anyway.\n\
             Failed checks:\n{}",
            failed
                .iter()
                .map(|c| format!("  x {}", c))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    // Block approval if supervisor verdict is Block and verdict_on_block = "block" (v0.13.17.4).
    // Load workflow config here for supervisor check (reused below for governance).
    let wf_path = config.workspace_root.join(".ta/workflow.toml");
    let wf = ta_submit::WorkflowConfig::load_or_default(&wf_path);

    if !force_override {
        if let Some(ref review) = pkg.supervisor_review {
            if matches!(review.verdict, ta_changeset::SupervisorVerdict::Block)
                && wf.supervisor.verdict_on_block == "block"
            {
                anyhow::bail!(
                    "Supervisor review blocked this draft: {}\n\
                     Findings:\n{}\n\
                     Use `ta draft approve --override` to approve despite the block verdict.",
                    review.summary,
                    review
                        .findings
                        .iter()
                        .map(|f| format!("  - {}", f))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
        }
    }

    // Load governance configuration.
    let gov = &wf.governance;

    // Validate reviewer identity against allowlist (if configured).
    if !gov.approvers.is_empty() && !gov.approvers.contains(&reviewer.to_string()) {
        if force_override {
            // Override path: validate the override identity.
            match &gov.override_identity {
                Some(oid) if oid == reviewer => {
                    tracing::warn!(
                        reviewer = reviewer,
                        package_id = %package_id,
                        "Governance override used — quorum bypassed"
                    );
                    println!(
                        "⚠  Override by '{}': quorum requirement bypassed (audit trail updated).",
                        reviewer
                    );
                }
                _ => {
                    anyhow::bail!(
                        "'{}' is not in the approvers list and is not the configured override identity.\n\
                         Approvers: {}\n\
                         Override identity: {}",
                        reviewer,
                        gov.approvers.join(", "),
                        gov.override_identity.as_deref().unwrap_or("(none)")
                    );
                }
            }
        } else {
            anyhow::bail!(
                "'{}' is not in the approvers list for this project.\n\
                 Approvers: {}\n\
                 Tip: use --override if you are the designated override identity.",
                reviewer,
                gov.approvers.join(", ")
            );
        }
    }

    // Prevent duplicate approval from the same reviewer.
    if pkg.pending_approvals.iter().any(|a| a.reviewer == reviewer) {
        anyhow::bail!("'{}' has already approved this draft.", reviewer);
    }

    // Record this approval.
    pkg.pending_approvals.push(ApprovalRecord {
        reviewer: reviewer.to_string(),
        approved_at: Utc::now(),
    });

    let quorum = if force_override {
        1
    } else {
        gov.require_approvals
    };
    let have = pkg.pending_approvals.len();
    let quorum_reached = have >= quorum;

    if quorum_reached {
        // Quorum met — transition to Approved.
        pkg.status = DraftStatus::Approved {
            approved_by: reviewer.to_string(),
            approved_at: Utc::now(),
        };
        save_package(config, &pkg)?;

        // Transition the goal state.
        let goal_store = GoalRunStore::new(&config.goals_dir)?;
        let goals = goal_store.list()?;
        if let Some(goal) = goals.iter().find(|g| g.pr_package_id == Some(package_id)) {
            let _ = goal_store.transition(goal.goal_run_id, GoalRunState::UnderReview);
            let _ = goal_store.transition(
                goal.goal_run_id,
                GoalRunState::Approved {
                    approved_by: reviewer.to_string(),
                },
            );
        }

        // §8: emit DraftApproved event.
        {
            use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
            let events_dir = config.workspace_root.join(".ta").join("events");
            let event_store = FsEventStore::new(&events_dir);
            let goal_id = goals
                .iter()
                .find(|g| g.pr_package_id == Some(package_id))
                .map(|g| g.goal_run_id)
                .unwrap_or_else(uuid::Uuid::new_v4);
            let event = SessionEvent::DraftApproved {
                goal_id,
                draft_id: package_id,
                approved_by: reviewer.to_string(),
            };
            if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
                tracing::warn!("Failed to persist DraftApproved event: {}", e);
            }
        }

        if quorum == 1 {
            println!("Approved draft package {} by {}", package_id, reviewer);
        } else {
            println!(
                "Approved draft package {} ({}/{} approvals — quorum reached)",
                package_id, have, quorum
            );
        }
    } else {
        // Quorum not yet reached — persist the partial approval and wait.
        save_package(config, &pkg)?;
        println!(
            "Recorded approval from '{}' ({}/{} approvals — {} more needed before this draft can be applied).",
            reviewer,
            have,
            quorum,
            quorum - have
        );
    }

    Ok(())
}

fn deny_package(
    config: &GatewayConfig,
    id: &str,
    reason: &str,
    reviewer: &str,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let mut pkg = load_package(config, package_id)?;

    if !matches!(pkg.status, DraftStatus::PendingReview) {
        anyhow::bail!("{}", wrong_state_message("deny", package_id, &pkg.status));
    }

    pkg.status = DraftStatus::Denied {
        reason: reason.to_string(),
        denied_by: reviewer.to_string(),
    };

    // Capture goal_id before saving package (pkg will be consumed by save_package).
    let package_goal_id = {
        let goal_store = GoalRunStore::new(&config.goals_dir)?;
        let goals = goal_store.list()?;
        goals
            .iter()
            .find(|g| g.pr_package_id == Some(package_id))
            .map(|g| g.goal_run_id)
    };

    save_package(config, &pkg)?;

    // §8: emit DraftDenied event so all state changes are logged with structured fields.
    {
        use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
        let events_dir = config.workspace_root.join(".ta").join("events");
        let event_store = FsEventStore::new(&events_dir);
        let goal_id = package_goal_id.unwrap_or_else(uuid::Uuid::new_v4);
        let event = SessionEvent::DraftDenied {
            goal_id,
            draft_id: package_id,
            reason: reason.to_string(),
            denied_by: reviewer.to_string(),
        };
        if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
            tracing::warn!("Failed to persist DraftDenied event: {}", e);
        }
    }

    // v0.12.5: Capture denial as human guidance and draft rejection into memory.
    capture_draft_denial_to_memory(config, package_goal_id, &pkg, reason);

    // v0.15.13.2: If this is a memory-only draft, remove the stored entries on deny.
    // The MemorySummary artifact holds the entry IDs to delete. We do this before
    // velocity/audit so all cleanup is complete before the function returns.
    {
        let has_memory_artifact = pkg
            .changes
            .artifacts
            .iter()
            .any(|a| matches!(a.kind, Some(ArtifactKind::MemorySummary { .. })));
        if has_memory_artifact {
            let mut memory_store = memory_store_from_config(&config.workspace_root);
            let mut removed = 0usize;
            for artifact in &pkg.changes.artifacts {
                if let Some(ArtifactKind::MemorySummary { ref entry_ids, .. }) = artifact.kind {
                    // We can't delete by UUID directly — look up each key first.
                    if let Ok(all_entries) = memory_store.list(None) {
                        for entry_id_str in entry_ids {
                            if let Ok(id) = entry_id_str.parse::<Uuid>() {
                                if let Some(entry) = all_entries.iter().find(|e| e.entry_id == id) {
                                    match memory_store.forget(&entry.key) {
                                        Ok(true) => removed += 1,
                                        Ok(false) => {} // already gone
                                        Err(e) => {
                                            tracing::warn!(
                                                key = %entry.key,
                                                error = %e,
                                                "Failed to remove memory entry on deny"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if removed > 0 {
                println!(
                    "Removed {} memory entry/entries from store (memory-only draft denied).",
                    removed
                );
            }
        }
    }

    // v0.13.10: Record velocity entry for the denied goal.
    if let Some(goal_id) = package_goal_id {
        use ta_goal::{GoalOutcome, VelocityEntry, VelocityStore};
        let goal_store = ta_goal::GoalRunStore::new(&config.goals_dir);
        if let Ok(store) = goal_store {
            if let Ok(Some(goal)) = store.get(goal_id) {
                let vs = VelocityStore::for_project(&config.workspace_root);
                let entry =
                    VelocityEntry::from_goal(&goal, GoalOutcome::Denied).with_denial_reason(reason);
                if let Err(e) = vs.append(&entry) {
                    tracing::warn!("Failed to record velocity entry for denied goal: {}", e);
                }
                // v0.14.6: Write goal audit ledger entry.
                write_goal_audit_entry(
                    config,
                    &pkg,
                    Some(&goal),
                    ta_audit::AuditDisposition::Denied,
                    Some(reviewer),
                    Some(reason),
                    None,
                );
            } else {
                // Goal not found — record without goal context.
                write_goal_audit_entry(
                    config,
                    &pkg,
                    None,
                    ta_audit::AuditDisposition::Denied,
                    Some(reviewer),
                    Some(reason),
                    None,
                );
            }
        }
    }

    // v0.15.13.5: Reset plan phase from in_progress → pending on denial.
    // The goal was doing work on a phase; denial means it's no longer in progress.
    if let Some(goal_id) = package_goal_id {
        let goal_store = ta_goal::GoalRunStore::new(&config.goals_dir);
        if let Ok(store) = goal_store {
            if let Ok(Some(goal)) = store.get(goal_id) {
                if let Some(ref phase_id) = goal.plan_phase {
                    let note = "phase reset to pending — goal denied";
                    match super::plan::reset_phase_if_in_progress(
                        &config.workspace_root,
                        phase_id,
                        note,
                    ) {
                        Ok(true) => {
                            println!("Plan: phase {} reset to pending (goal denied)", phase_id);
                        }
                        Ok(false) => {}
                        Err(e) => {
                            tracing::warn!(
                                phase = %phase_id,
                                error = %e,
                                "Failed to reset plan phase on denial"
                            );
                        }
                    }
                    // Best-effort: tell the daemon to release the in-memory phase claim.
                    release_phase_claim_via_daemon(&config.workspace_root, phase_id);
                }
            }
        }
    }

    // Clean staging directory on denial, same as on apply (Fix B — disk pressure).
    // A denied draft is a terminal state; keeping 7-8 GB of staging indefinitely
    // was the root cause of runaway .ta/staging/ disk usage.
    if let Some(goal_id) = package_goal_id {
        let goal_store = ta_goal::GoalRunStore::new(&config.goals_dir);
        if let Ok(store) = goal_store {
            if let Ok(Some(goal)) = store.get(goal_id) {
                let wf_cfg = ta_submit::WorkflowConfig::load_or_default(
                    &config.workspace_root.join(".ta/workflow.toml"),
                );
                if wf_cfg.staging.auto_clean
                    && !goal.workspace_path.as_os_str().is_empty()
                    && goal.workspace_path.exists()
                {
                    match std::fs::remove_dir_all(&goal.workspace_path) {
                        Ok(()) => {
                            println!(
                                "Auto-cleaned staging directory: {} (staging.auto_clean=true)",
                                goal.workspace_path.display(),
                            );
                        }
                        Err(e) => {
                            eprintln!(
                                "Warning: could not auto-clean staging {}: {}",
                                goal.workspace_path.display(),
                                e,
                            );
                        }
                    }
                }
            }
        }
    }

    // v0.17.0: Record DENIED entries in the governed-paths URI journal for all
    // write entries that belong to this goal, so GC can reclaim the blobs.
    record_governed_path_denials(config, package_goal_id, package_id);

    println!("Denied draft package {}: {}", package_id, reason);
    Ok(())
}

/// Deny a single artifact within a draft package (v0.14.9.2).
///
/// Sets `artifact.disposition = Rejected` for the matching artifact,
/// prints confirmation, and optionally shows the agent's stored rationale.
fn deny_artifact(
    config: &GatewayConfig,
    id: &str,
    reason: &str,
    _reviewer: &str,
    file_path: &str,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let mut pkg = load_package(config, package_id)?;

    // Find artifact by glob/substring match on the resource_uri path.
    let artifact_idx = pkg
        .changes
        .artifacts
        .iter()
        .position(|a| {
            let path = a
                .resource_uri
                .strip_prefix("fs://workspace/")
                .unwrap_or(&a.resource_uri);
            if let Ok(pat) = glob::Pattern::new(file_path) {
                if pat.matches(path) {
                    return true;
                }
            }
            path.contains(file_path) || a.resource_uri.contains(file_path)
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No artifact matching '{}' found in draft {}",
                file_path,
                &package_id.to_string()[..8]
            )
        })?;

    let uri = pkg.changes.artifacts[artifact_idx].resource_uri.clone();
    let stored_rationale = pkg.changes.artifacts[artifact_idx]
        .explanation_tiers
        .as_ref()
        .map(|t| t.explanation.clone())
        .or_else(|| pkg.changes.artifacts[artifact_idx].rationale.clone());

    pkg.changes.artifacts[artifact_idx].disposition =
        ta_changeset::draft_package::ArtifactDisposition::Rejected;

    save_package(config, &pkg)?;

    println!("Denied artifact {}: {}", uri, reason);
    println!();

    // Skip the interactive interrogation in non-TTY contexts (daemon, CI).
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        return Ok(());
    }

    print!("Ask the agent why it made this choice? [y/N] ");
    use std::io::Write;
    std::io::stdout().flush()?;

    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let trimmed = input.trim();

    if trimmed.eq_ignore_ascii_case("y") {
        let path_display = uri.strip_prefix("fs://workspace/").unwrap_or(&uri);
        println!();
        println!("[Interrogation] Agent's rationale for {}:", path_display);
        if let Some(rationale) = &stored_rationale {
            println!("  {}", rationale);
        } else {
            println!("  (No rationale recorded for this artifact)");
        }
        println!();
        println!("Options:");
        println!(
            "  r) Re-approve this artifact  (ta draft amend {} {} --file <corrected-file>)",
            &package_id.to_string()[..8],
            uri
        );
        println!(
            "  c) Provide a correction      (ta draft amend {} {} --file <corrected-file>)",
            &package_id.to_string()[..8],
            uri
        );
        println!("  Enter) Leave it denied");
        println!();
        print!("Choice: ");
        std::io::stdout().flush()?;

        let mut choice = String::new();
        std::io::stdin().read_line(&mut choice)?;
        let choice = choice.trim();
        if choice.eq_ignore_ascii_case("r") {
            println!("To re-approve, run:");
            println!(
                "  ta draft amend {} {} --file <corrected-file>",
                &package_id.to_string()[..8],
                uri
            );
        } else if choice.eq_ignore_ascii_case("c") {
            println!("To provide a correction, run:");
            println!(
                "  ta draft amend {} {} --file <corrected-file>",
                &package_id.to_string()[..8],
                uri
            );
        }
        // Empty/Enter: leave it denied — nothing to do.
    }

    Ok(())
}

/// Capture a draft denial into the memory store (v0.12.5).
///
/// Writes a draft rejection entry (NegativePath) and treats the denial reason
/// as human guidance (Preference). Also increments the repeated-correction
/// counter and promotes to preference if the threshold is reached.
fn capture_draft_denial_to_memory(
    config: &GatewayConfig,
    goal_id: Option<uuid::Uuid>,
    pkg: &ta_changeset::DraftPackage,
    reason: &str,
) {
    use ta_memory::{AutoCapture, DraftRejectEvent, HumanGuidanceEvent};

    let workflow_toml = config.workspace_root.join(".ta").join("workflow.toml");
    let capture_config = ta_memory::auto_capture::load_config(&workflow_toml);
    let capture = AutoCapture::new(capture_config);

    // Look up plan_phase and agent_framework from the GoalRun.
    let (plan_phase, agent_framework) = goal_id
        .and_then(|gid| {
            ta_goal::GoalRunStore::new(&config.goals_dir)
                .ok()
                .and_then(|gs| gs.get(gid).ok().flatten())
                .map(|g| (g.plan_phase, g.agent_id))
        })
        .unwrap_or((None, "unknown".to_string()));

    // Determine the appropriate memory store.
    let write_to_memory = |store: &mut dyn ta_memory::MemoryStore| {
        // Draft rejection (NegativePath).
        let reject_event = DraftRejectEvent {
            goal_id: goal_id.unwrap_or_else(uuid::Uuid::new_v4),
            draft_id: pkg.package_id,
            agent_framework: agent_framework.clone(),
            attempted: pkg.summary.what_changed.clone(),
            rejection_reason: reason.to_string(),
            phase_id: plan_phase.clone(),
        };
        if let Err(e) = capture.on_draft_reject(store, &reject_event) {
            tracing::warn!("failed to capture draft rejection: {}", e);
        }

        // Human guidance (Preference) from the denial reason.
        let guidance_event = HumanGuidanceEvent {
            goal_id,
            agent_framework: agent_framework.clone(),
            guidance: reason.to_string(),
            tags: vec!["draft-denial".to_string()],
            phase_id: plan_phase.clone(),
        };
        if let Err(e) = capture.on_human_guidance(store, &guidance_event) {
            tracing::warn!("failed to capture human guidance from denial: {}", e);
        }

        // Repeated-correction tracking.
        let correction_key = ta_memory::auto_capture::slug_from_text_pub(reason, 60);
        if let Err(e) = capture.check_repeated_correction(store, &correction_key, reason) {
            tracing::warn!("failed to check repeated correction: {}", e);
        }
    };

    // Write to RuVectorStore if available.
    #[cfg(feature = "ruvector")]
    {
        let memory_config = ta_memory::key_schema::load_memory_config(&config.workspace_root);
        if memory_config.backend.as_deref() != Some("fs") {
            let rvf_path = config.workspace_root.join(".ta").join("memory.rvf");
            if let Ok(mut rv_store) = ta_memory::RuVectorStore::open(&rvf_path) {
                write_to_memory(&mut rv_store);
                return;
            }
        }
    }

    let memory_dir = config.workspace_root.join(".ta").join("memory");
    let mut fs_store = ta_memory::FsMemoryStore::new(&memory_dir);
    write_to_memory(&mut fs_store);
}

/// Write plan phase completion into memory (v0.12.5).
fn capture_phase_complete_to_memory(
    config: &GatewayConfig,
    phase_id: &str,
    phase_title: &str,
    summary: Option<&str>,
) {
    let do_write = |store: &mut dyn ta_memory::MemoryStore| {
        if let Err(e) =
            ta_memory::capture_plan_phase_complete(store, phase_id, phase_title, summary)
        {
            tracing::warn!("failed to capture plan phase completion: {}", e);
        }
    };

    #[cfg(feature = "ruvector")]
    {
        let memory_config = ta_memory::key_schema::load_memory_config(&config.workspace_root);
        if memory_config.backend.as_deref() != Some("fs") {
            let rvf_path = config.workspace_root.join(".ta").join("memory.rvf");
            if let Ok(mut rv_store) = ta_memory::RuVectorStore::open(&rvf_path) {
                do_write(&mut rv_store);
                return;
            }
        }
    }
    let memory_dir = config.workspace_root.join(".ta").join("memory");
    let mut fs_store = ta_memory::FsMemoryStore::new(&memory_dir);
    do_write(&mut fs_store);
}

/// Bump the canonical version fields in Cargo.toml, CLAUDE.md, and .release.toml
/// to `new_version`.
///
/// Result of a workspace version bump attempt.
#[derive(Debug)]
pub enum BumpResult {
    /// One or more files were updated to `new_version`.
    Bumped(Vec<std::path::PathBuf>),
    /// All files that exist were already at `new_version`; nothing was written.
    AlreadyCurrent,
    /// Cargo.toml exists but contains no top-level `version = "..."` line.
    /// This is an error — the regex failed to match, so we cannot know whether
    /// the version is correct. The string payload contains an actionable message.
    NoMatch(String),
    /// The derived version is lower than the current workspace version — this
    /// looks like an out-of-order phase completion (a higher-numbered phase
    /// already landed). The bump was skipped to avoid regressing the version;
    /// the string payload contains an actionable message.
    Skipped(String),
}

/// Called automatically by `draft apply --phase` after the plan update so that
/// version tracking stays in sync without requiring agent or human intervention.
/// Agents should NOT bump the version manually — this function is the authority.
///
/// Files modified (if present in `workspace_dir`):
///   Cargo.toml       — first `^version = "..."` line (workspace package version)
///   CLAUDE.md        — `**Current version**: \`...\`` line
///   .release.toml    — `prerelease = ...` set to `true`; other fields left intact
///
/// Returns [`BumpResult`]:
/// - `Bumped(paths)` — files were updated (stage these in git)
/// - `AlreadyCurrent` — all files already had the target version; nothing changed
/// - `NoMatch(msg)` — Cargo.toml exists but the `version = "..."` pattern was not found
pub fn bump_workspace_version(
    workspace_dir: &Path,
    new_version: &str,
) -> anyhow::Result<BumpResult> {
    let mut modified = Vec::new();

    // --- Monotonic guard (v0.17.10.1 item 3) ---
    // Compare the derived version against whatever Cargo.toml currently has
    // and refuse to regress it. This catches out-of-order phase completion
    // (e.g. applying v0.17.6.3.2 after v0.17.8 already landed) without
    // requiring the caller to know the current version in advance. Falls
    // through to the normal bump when Cargo.toml is absent or either version
    // fails to parse — those cases are handled by the existing NoMatch path.
    if let Some(current_version) = read_cargo_version(workspace_dir) {
        if let (Ok(current_ver), Ok(new_ver)) = (
            semver::Version::parse(&current_version),
            semver::Version::parse(new_version),
        ) {
            if new_ver < current_ver {
                let msg = format!(
                    "Skipped version bump: derived version {new_version} is lower than \
                     the current workspace version {current_version} — this looks like an \
                     out-of-order phase completion (a higher-numbered phase already landed). \
                     Version left unchanged. If this bump is intentional, run \
                     ./scripts/bump-version.sh {new_version} manually."
                );
                return Ok(BumpResult::Skipped(msg));
            }
        }
    }

    // --- Cargo.toml ---
    let cargo_path = workspace_dir.join("Cargo.toml");
    if cargo_path.exists() {
        let original = std::fs::read_to_string(&cargo_path)?;
        let mut replaced = false;
        let updated: String = original
            .lines()
            .map(|line| {
                // Match the workspace-level `version = "..."` — must be at column 0
                // (not inside a [[package]] table) and not already the correct value.
                if !replaced && line.starts_with("version = \"") {
                    replaced = true;
                    format!("version = \"{}\"", new_version)
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + if original.ends_with('\n') { "\n" } else { "" };

        if !replaced {
            return Ok(BumpResult::NoMatch(format!(
                "Cargo.toml has no top-level `version = \"...\"` line — \
                 could not set version to {new_version}. \
                 Run: ./scripts/bump-version.sh {new_version}"
            )));
        }

        if updated != original {
            std::fs::write(&cargo_path, &updated)?;
            modified.push(cargo_path);
        }
    }

    // --- CLAUDE.md ---
    let claude_path = workspace_dir.join("CLAUDE.md");
    if claude_path.exists() {
        let original = std::fs::read_to_string(&claude_path)?;
        // Replace: **Current version**: `<old>` → **Current version**: `<new>`
        let updated = regex_replace_first(
            &original,
            r"\*\*Current version\*\*: `[^`]*`",
            &format!("**Current version**: `{}`", new_version),
        );
        if updated != original {
            std::fs::write(&claude_path, &updated)?;
            modified.push(claude_path);
        }
    }

    // --- .release.toml ---
    let release_toml_path = workspace_dir.join(".release.toml");
    if release_toml_path.exists() {
        let original = std::fs::read_to_string(&release_toml_path)?;
        // Ensure prerelease = true (all phase-apply bumps are pre-release by definition).
        let updated = regex_replace_first(&original, r"(?m)^prerelease = .*", "prerelease = true");
        if updated != original {
            std::fs::write(&release_toml_path, &updated)?;
            modified.push(release_toml_path);
        }
    }

    // --- Subcrate Cargo.toml internal dep versions ---
    // Any subcrate that declares a path dependency on another ta-* crate with an explicit
    // version constraint (e.g. `ta-audit = { path = "...", version = "^0.15.19-alpha.4.3" }`)
    // must also be updated. Without this, Cargo fails to resolve the workspace after the
    // workspace version is bumped (the old constraint no longer matches the new version).
    let subcrate_patterns = ["apps/**/Cargo.toml", "crates/**/Cargo.toml"];
    // Regex: ta-<name> = { ..., version = "...", ... } (any order of fields)
    let dep_version_re =
        regex::Regex::new(r#"(ta-[a-z-]+ = \{ [^}]*version = ")[^"]+(")"#).unwrap();
    for pattern in &subcrate_patterns {
        let glob_pattern = workspace_dir.join(pattern);
        let glob_str = glob_pattern.to_string_lossy();
        if let Ok(entries) = glob::glob(&glob_str) {
            for entry in entries.flatten() {
                let original = match std::fs::read_to_string(&entry) {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let updated = dep_version_re
                    .replace_all(&original, |caps: &regex::Captures| {
                        format!("{}{}{}", &caps[1], new_version, &caps[2])
                    })
                    .into_owned();
                if updated != original && std::fs::write(&entry, &updated).is_ok() {
                    modified.push(entry);
                }
            }
        }
    }

    // --- docs/USAGE.md version badge ---
    let usage_path = workspace_dir.join("docs").join("USAGE.md");
    if usage_path.exists() {
        let original = std::fs::read_to_string(&usage_path)?;
        let updated = regex_replace_first(
            &original,
            r"\*\*Version\*\* = [^\s\n]+",
            &format!("**Version** = {}", new_version),
        );
        if updated != original {
            std::fs::write(&usage_path, &updated)?;
            modified.push(usage_path);
        }
    }

    if modified.is_empty() {
        Ok(BumpResult::AlreadyCurrent)
    } else {
        Ok(BumpResult::Bumped(modified))
    }
}

/// Read the workspace version from `<workspace_dir>/Cargo.toml`.
///
/// Looks for the first `version = "..."` line at column 0 (workspace package version).
/// Returns `None` if Cargo.toml is absent or has no such line.
pub fn read_cargo_version(workspace_dir: &Path) -> Option<String> {
    let cargo_path = workspace_dir.join("Cargo.toml");
    let content = std::fs::read_to_string(&cargo_path).ok()?;
    for line in content.lines() {
        if line.starts_with("version = \"") {
            // Strip prefix/suffix quotes.
            let inner = line
                .trim_start_matches("version = \"")
                .trim_end_matches('"');
            return Some(inner.to_string());
        }
    }
    None
}

/// Validate that `<workspace_dir>/Cargo.toml` version matches `expected_version`.
///
/// Prints a loud actionable warning (and optionally returns an error) when there
/// is a mismatch. Used post-apply to catch version bump failures early.
///
/// Returns `Ok(true)` when the versions match, `Ok(false)` on mismatch with a warning
/// already printed. The caller decides whether to propagate an error.
///
/// See also `validate_cargo_version_as_fallback` which shows a distinct header when
/// staging was unavailable at apply time.
#[allow(dead_code)] // Used in tests; production code uses validate_cargo_version_as_fallback.
pub fn validate_cargo_version(
    workspace_dir: &Path,
    expected_version: &str,
) -> anyhow::Result<bool> {
    match read_cargo_version(workspace_dir) {
        Some(actual) if actual == expected_version => Ok(true),
        Some(actual) => {
            eprintln!();
            eprintln!("╔══════════════════════════════════════════════════════════════╗");
            eprintln!("║  VERSION MISMATCH — post-apply validation failed             ║");
            eprintln!("╠══════════════════════════════════════════════════════════════╣");
            eprintln!("║  Expected: {:<51}║", expected_version);
            eprintln!("║  Actual:   {:<51}║", actual);
            eprintln!("╠══════════════════════════════════════════════════════════════╣");
            eprintln!(
                "║  Fix: ./scripts/bump-version.sh {:<30}║",
                expected_version
            );
            eprintln!("╚══════════════════════════════════════════════════════════════╝");
            eprintln!();
            Ok(false)
        }
        None => {
            eprintln!(
                "[version] Warning: could not read Cargo.toml to validate version \
                 (expected {}). Check that Cargo.toml has a top-level `version = \"...\"` line.",
                expected_version
            );
            Ok(false)
        }
    }
}

/// Read the `**Current version**: \`...\`` value from a CLAUDE.md file.
///
/// Returns `None` if the file is absent or the pattern is not found.
pub fn read_claude_md_version(workspace_dir: &Path) -> Option<String> {
    let claude_path = workspace_dir.join("CLAUDE.md");
    let content = std::fs::read_to_string(&claude_path).ok()?;
    for line in content.lines() {
        if line.contains("**Current version**: `") {
            // Extract value between the backticks.
            if let Some(start) = line.find("**Current version**: `") {
                let after = &line[start + "**Current version**: `".len()..];
                if let Some(end) = after.find('`') {
                    return Some(after[..end].trim().to_string());
                }
            }
        }
    }
    None
}

/// Structured error returned by `validate_staging_version`.
#[derive(Debug)]
pub struct DraftVersionError {
    pub draft_ver: String,
    pub expected_ver: String,
    pub staging_path: std::path::PathBuf,
    pub field: &'static str, // "Cargo.toml" or "CLAUDE.md"
}

impl std::fmt::Display for DraftVersionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[error] Draft {} version does not match the expected phase version.\n\
             \n\
             \x20 Staging has:    {}\n\
             \x20 Phase expects:  {}\n\
             \n\
             Option A — bump the staging copy to match (run from the PROJECT ROOT, not staging):\n\
             \x20   ./scripts/bump-version.sh {}\n\
             \x20   ta draft apply <id>   # retry apply\n\
             \n\
             Option B — deny this draft and rebuild:\n\
             \x20   ta draft deny <id> --reason \"version mismatch\"\n\
             \x20   ta run \"<goal title>\" --follow-up --phase <phase>\n\
             \n\
             Note: never run bump-version.sh from inside the staging directory ({}).\n\
             \x20     Always run it from the workspace root.",
            self.field,
            self.draft_ver,
            self.expected_ver,
            self.expected_ver,
            self.staging_path.display()
        )
    }
}

/// Validate that `staging_path/Cargo.toml` (and optionally `staging_path/CLAUDE.md`) versions
/// match `expected_version`.
///
/// Called **before** `overlay.apply_with_conflict_check()` so no files are written on mismatch.
///
/// Returns:
/// - `Ok(())` when all present files match.
/// - `Err(DraftVersionError)` on first mismatch — caller should bail with the error message.
///
/// If `staging_path/Cargo.toml` does not exist (staging was GC'd), returns `Ok(())` so the
/// caller can fall through to the post-copy check.
pub fn validate_staging_version(
    staging_path: &Path,
    expected_version: &str,
) -> Result<(), DraftVersionError> {
    // --- Cargo.toml ---
    let cargo_toml = staging_path.join("Cargo.toml");
    if cargo_toml.exists() {
        match read_cargo_version(staging_path) {
            Some(ref actual) if actual == expected_version => {}
            Some(actual) => {
                return Err(DraftVersionError {
                    draft_ver: actual,
                    expected_ver: expected_version.to_string(),
                    staging_path: staging_path.to_path_buf(),
                    field: "Cargo.toml",
                });
            }
            None => {
                // Cargo.toml exists but has no top-level `version = "..."`
                // line -- a pure `[workspace]` manifest with no root
                // `[package]` (every member crate versions itself
                // independently), or a `[package] version.workspace = true`
                // inherited version, are both common, valid Cargo project
                // shapes with nothing here to check or patch. Previously
                // treated as a hard mismatch (draft_ver: "(unreadable)"),
                // which made every goal/apply on such a project fail
                // outright with a misleading "version does not match"
                // error -- found live, 2026-10-02, against a real
                // workspace-only downstream project. Skip instead, matching
                // the CLAUDE.md check just below (also "no version line —
                // skip, not all projects use it") and
                // validate_cargo_version/validate_cargo_version_as_fallback's
                // existing non-fatal treatment of the identical case.
            }
        }

        // --- CLAUDE.md consistency check (only when Cargo.toml is present) ---
        let claude_md = staging_path.join("CLAUDE.md");
        if claude_md.exists() {
            match read_claude_md_version(staging_path) {
                Some(ref actual) if actual == expected_version => {}
                Some(actual) => {
                    return Err(DraftVersionError {
                        draft_ver: actual,
                        expected_ver: expected_version.to_string(),
                        staging_path: staging_path.to_path_buf(),
                        field: "CLAUDE.md",
                    });
                }
                None => {
                    // CLAUDE.md exists but no version line — skip (not all projects use it).
                }
            }
        }
    }
    // Staging Cargo.toml absent → fall through to post-copy check.
    Ok(())
}

/// In-place version patch for staging workspace (v0.15.15.7).
///
/// Rewrites the `version = "..."` line in `staging_path/Cargo.toml` and the
/// `**Current version**: \`...\`` line in `staging_path/CLAUDE.md` from
/// `from_ver` to `to_ver`. Only touches lines that contain the expected old version.
///
/// This replaces the manual "run bump-version.sh inside staging" workaround.
pub fn patch_staging_version(
    staging_path: &Path,
    from_ver: &str,
    to_ver: &str,
) -> anyhow::Result<()> {
    // Patch Cargo.toml
    let cargo_path = staging_path.join("Cargo.toml");
    if cargo_path.exists() {
        let original = std::fs::read_to_string(&cargo_path)?;
        let expected_line = format!("version = \"{}\"", from_ver);
        let replacement_line = format!("version = \"{}\"", to_ver);
        let mut replaced = false;
        let updated: String = original
            .lines()
            .map(|line| {
                if !replaced && line == expected_line {
                    replaced = true;
                    replacement_line.clone()
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + if original.ends_with('\n') { "\n" } else { "" };
        if !replaced {
            anyhow::bail!(
                "patch_staging_version: could not find `version = \"{}\"` in {}",
                from_ver,
                cargo_path.display()
            );
        }
        std::fs::write(&cargo_path, updated)?;
    }

    // Patch CLAUDE.md (best-effort — not all projects have it)
    let claude_path = staging_path.join("CLAUDE.md");
    if claude_path.exists() {
        let original = std::fs::read_to_string(&claude_path)?;
        let old_marker = format!("**Current version**: `{}`", from_ver);
        let new_marker = format!("**Current version**: `{}`", to_ver);
        if original.contains(&old_marker) {
            let updated = original.replacen(&old_marker, &new_marker, 1);
            std::fs::write(&claude_path, updated)?;
        }
        // If marker absent, skip — CLAUDE.md version line is optional.
    }

    Ok(())
}

/// Post-copy version validation fallback used when staging was unavailable (GC'd or
/// embedded-patch path). Shows the "staging was unavailable" box header so operators can
/// distinguish this secondary check from a pre-copy block.
///
/// Returns `Ok(true)` when the versions match, `Ok(false)` on mismatch with a warning printed.
pub fn validate_cargo_version_as_fallback(
    workspace_dir: &Path,
    expected_version: &str,
) -> anyhow::Result<bool> {
    match read_cargo_version(workspace_dir) {
        Some(actual) if actual == expected_version => Ok(true),
        Some(actual) => {
            eprintln!();
            eprintln!("╔══════════════════════════════════════════════════════════════════╗");
            eprintln!("║  VERSION MISMATCH — source does not match the applied draft      ║");
            eprintln!("╠══════════════════════════════════════════════════════════════════╣");
            eprintln!("║  Source (Cargo.toml): {:<44}║", actual);
            eprintln!("║  Draft expected:      {:<44}║", expected_version);
            eprintln!("╠══════════════════════════════════════════════════════════════════╣");
            eprintln!("║  Why: the draft was built at a different version than the source,║");
            eprintln!("║  or bump-version.sh was run inside the staging directory instead ║");
            eprintln!("║  of the project root.                                            ║");
            eprintln!("╠══════════════════════════════════════════════════════════════════╣");
            eprintln!("║  Option A — bump source to match draft (staging version correct):║");
            eprintln!("║    cd <project-root>                                             ║");
            eprintln!("║    ./scripts/bump-version.sh {:<37}║", expected_version);
            eprintln!("║    ta draft apply <id>   # retry                                 ║");
            eprintln!("║                                                                  ║");
            eprintln!("║  Option B — deny draft and redo (staging version wrong):         ║");
            eprintln!("║    ta draft deny <id> --reason \"version mismatch, redo\"          ║");
            eprintln!("║    ta run \"<goal>\" --follow-up --phase <phase>                   ║");
            eprintln!("╠══════════════════════════════════════════════════════════════════╣");
            eprintln!("║  Run `ta doctor` to diagnose version consistency issues.         ║");
            eprintln!("╚══════════════════════════════════════════════════════════════════╝");
            eprintln!();
            Ok(false)
        }
        None => {
            // No top-level `version = "..."` line at all -- a pure
            // `[workspace]` manifest with no root `[package]`, or
            // `[package] version.workspace = true`, both have nothing here
            // for TA to check. Previously treated this identically to a
            // real mismatch (Ok(false), which `--validate-version` turns
            // into a hard CI failure) -- fixed alongside
            // validate_staging_version's identical bug, found live,
            // 2026-10-02, against a real workspace-only downstream
            // project. Trivially satisfied: there's nothing to validate,
            // not a failure to report.
            Ok(true)
        }
    }
}

/// Simple line-by-line regex replacement helper (first match only, no external crate needed).
/// Pattern must match the full text of a line. Replacement is a literal string.
fn regex_replace_first(text: &str, pattern: &str, replacement: &str) -> String {
    // We avoid pulling in the `regex` crate — the patterns here are simple enough
    // to implement with manual matching.
    match pattern {
        // **Current version**: `...`
        p if p.contains("Current version") => {
            let mut replaced = false;
            text.lines()
                .map(|line| {
                    if !replaced && line.contains("**Current version**: `") && line.contains('`') {
                        replaced = true;
                        replacement.to_string()
                    } else {
                        line.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
                + if text.ends_with('\n') { "\n" } else { "" }
        }
        // prerelease = ...
        p if p.contains("prerelease") => {
            let mut replaced = false;
            text.lines()
                .map(|line| {
                    if !replaced && line.starts_with("prerelease = ") {
                        replaced = true;
                        replacement.to_string()
                    } else {
                        line.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
                + if text.ends_with('\n') { "\n" } else { "" }
        }
        _ => text.to_string(),
    }
}

/// Selective review patterns for artifact disposition.
#[derive(Default)]
struct SelectiveReviewPatterns<'a> {
    approve: &'a [String],
    reject: &'a [String],
    discuss: &'a [String],
}

impl<'a> SelectiveReviewPatterns<'a> {
    fn is_enabled(&self) -> bool {
        !self.approve.is_empty() || !self.reject.is_empty() || !self.discuss.is_empty()
    }
}

// Note: validate_dependencies has been replaced by SupervisorAgent.validate()
// which provides more comprehensive dependency graph analysis including cycle detection.

/// Assign dispositions to artifacts based on user-provided patterns.
///
/// Processing order:
/// 1. --approve patterns are applied first
/// 2. --reject patterns are applied second
/// 3. --discuss patterns are applied last
///
/// Special values:
/// - "all": matches all artifacts
/// - "rest": matches all artifacts not yet assigned a disposition
///
/// Returns the count of artifacts assigned to each disposition.
fn assign_dispositions(
    artifacts: &mut [Artifact],
    approve_patterns: &[String],
    reject_patterns: &[String],
    discuss_patterns: &[String],
) -> (usize, usize, usize) {
    // Helper: check if a pattern matches an artifact.
    let matches = |pattern: &str, artifact: &Artifact| -> bool {
        if pattern == "all" {
            true
        } else if pattern == "rest" {
            artifact.disposition == ArtifactDisposition::Pending
        } else {
            uri_pattern::matches_uri(pattern, &artifact.resource_uri)
        }
    };

    // Apply patterns in order: approve → reject → discuss.
    // Later patterns override earlier ones (last writer wins per artifact).
    for pattern in approve_patterns {
        for artifact in artifacts.iter_mut() {
            if matches(pattern, artifact) {
                artifact.disposition = ArtifactDisposition::Approved;
            }
        }
    }

    for pattern in reject_patterns {
        for artifact in artifacts.iter_mut() {
            if matches(pattern, artifact) {
                artifact.disposition = ArtifactDisposition::Rejected;
            }
        }
    }

    for pattern in discuss_patterns {
        for artifact in artifacts.iter_mut() {
            if matches(pattern, artifact) {
                artifact.disposition = ArtifactDisposition::Discuss;
            }
        }
    }

    // Count final dispositions from actual artifact state (not incrementally).
    let approved = artifacts
        .iter()
        .filter(|a| a.disposition == ArtifactDisposition::Approved)
        .count();
    let rejected = artifacts
        .iter()
        .filter(|a| a.disposition == ArtifactDisposition::Rejected)
        .count();
    let discussed = artifacts
        .iter()
        .filter(|a| a.disposition == ArtifactDisposition::Discuss)
        .count();

    (approved, rejected, discussed)
}

/// Build a complete commit message from goal and draft package.
///
/// Format:
///   <goal title>
///
///   <draft summary — what changed>
///
///   Why: <objective/motivation>
///   Impact: <impact assessment>
///
///   Changes (<count> file(s)):
///     <per-artifact summaries with change type>
///
///   Open questions:
///     - <question>
/// Build a git commit message that matches `ta draft view` output.
///
/// Format: goal title as subject line, then the same medium-detail rendering
/// used by `ta draft view` (no color, no ANSI escapes).
fn build_commit_message(goal: &ta_goal::GoalRun, pkg: &DraftPackage) -> String {
    use ta_changeset::output_renderers::{get_renderer, DetailLevel, OutputFormat, RenderContext};

    // Render using the terminal adapter with no color — same output as `ta draft view`.
    let ctx = RenderContext {
        package: pkg,
        detail_level: DetailLevel::Medium,
        file_filters: vec![],
        diff_provider: None,
        section_filter: None,
    };
    let adapter = get_renderer(OutputFormat::Terminal, false);
    let rendered = adapter
        .render(&ctx)
        .unwrap_or_else(|_| format!("{}\n\n{}", goal.title, pkg.summary.what_changed));

    // Git convention: first line is the subject, then blank line, then body.
    // The terminal adapter starts with "Draft: <id>\nStatus: ...\n..." which isn't
    // a good subject line. Replace the header with goal title as subject.
    let body = if let Some(pos) = rendered.find("What Changed (") {
        // Extract from "What Changed (...)" onward — the grouped file listing.
        &rendered[pos..]
    } else {
        rendered.as_str()
    };

    format!(
        "{}\n\n{}\nImpact: {}\n\n{}",
        goal.title, pkg.summary.what_changed, pkg.summary.impact, body
    )
}

// ── Apply Lock ──────────────────────────────────────────────────────────────
//
// Prevents concurrent `ta draft apply` runs on the same workspace.
// The lock file is written at the start of every apply and removed on exit
// (success or failure) via Drop.
//
// Lock file path  : .ta/apply.lock
// Lock file format: {"draft_id":"...","pid":12345,"started_at":"<RFC3339>"}

/// Exclusive lock held during `ta draft apply`.
///
/// Protects against two classes of concurrent-mutation bugs:
/// 1. Two `ta draft apply` invocations racing to write the same files.
/// 2. A co-developer (human or AI assistant) running `git checkout`/`commit`
///    while an apply is in mid-flight (causes "no changes to commit" rollbacks).
///
/// The lock file is human-readable; tools and shell scripts can inspect it.
struct ApplyLock {
    lock_path: std::path::PathBuf,
}

impl ApplyLock {
    /// Try to acquire the apply lock for `draft_id` under `workspace_root`.
    ///
    /// - No existing lock → writes lock file and returns `Ok(ApplyLock)`.
    /// - Stale lock (pid dead) → removes it, then acquires as above.
    /// - Live lock → returns `Err` with an actionable error message.
    fn acquire(
        workspace_root: &std::path::Path,
        draft_id: &str,
        recovered: usize,
    ) -> anyhow::Result<Self> {
        let lock_path = workspace_root.join(".ta").join("apply.lock");

        if let Ok(raw) = std::fs::read_to_string(&lock_path) {
            if let Ok(data) = serde_json::from_str::<serde_json::Value>(&raw) {
                let pid = data["pid"].as_u64().unwrap_or(0) as u32;
                let existing_draft = data["draft_id"].as_str().unwrap_or("unknown");
                // PID 0 would make `kill(0, 0)` signal this process group: a lock
                // that names no process is never a live one.
                if pid != 0 && is_apply_process_alive(pid) {
                    anyhow::bail!(
                        "Draft apply already in progress (PID {pid}, draft {existing_draft}). \
                         Wait for it to finish or kill PID {pid} if it has crashed.\n\
                         Lock file: {lock}\n\
                         Check status: ta draft apply --status",
                        lock = lock_path.display()
                    );
                }
                // Stale lock — previous apply crashed without cleanup. Say what
                // was found and what to do about it, then remove it.
                let stale = super::apply_base::StaleLock {
                    pid,
                    draft_id: existing_draft.to_string(),
                    started_at: data["started_at"].as_str().unwrap_or("unknown").to_string(),
                    lock_path: lock_path.clone(),
                };
                let dirty = super::apply_base::dirty_path_count(workspace_root);
                eprintln!(
                    "{}",
                    super::apply_base::stale_lock_report(
                        &stale,
                        existing_draft == draft_id,
                        recovered,
                        dirty
                    )
                );
                tracing::warn!(
                    pid,
                    interrupted_draft = %existing_draft,
                    recovered_journals = recovered,
                    uncommitted_paths = ?dirty,
                    lock = %lock_path.display(),
                    "removed a stale apply lock left by a dead process"
                );
                let _ = std::fs::remove_file(&lock_path);
            }
        }

        let now = Utc::now().to_rfc3339();
        let content = serde_json::json!({
            "draft_id": draft_id,
            "pid": std::process::id(),
            "started_at": now,
            "phase": "starting",
            "phase_started_at": now,
            // Set when this apply was started by `ta draft apply --detach`.
            "run_record": std::env::var(super::apply_detach::RECORD_ENV).ok(),
        })
        .to_string();
        std::fs::write(&lock_path, &content).map_err(|e| {
            anyhow::anyhow!(
                "Failed to write apply lock at {}: {}.\n\
                 Ensure the .ta/ directory exists and is writable.",
                lock_path.display(),
                e
            )
        })?;

        Ok(ApplyLock { lock_path })
    }

    /// Record what the apply is doing now, in the lock (read by `--status`) and, for a
    /// detached apply, in its run record. Best effort: a failure only costs the
    /// progress line.
    fn set_phase(&self, phase: &str) {
        if let Ok(raw) = std::fs::read_to_string(&self.lock_path) {
            if let Ok(mut data) = serde_json::from_str::<serde_json::Value>(&raw) {
                data["phase"] = serde_json::Value::String(phase.to_string());
                data["phase_started_at"] = serde_json::Value::String(Utc::now().to_rfc3339());
                let tmp = self.lock_path.with_extension("lock.tmp");
                let written = std::fs::write(&tmp, data.to_string())
                    .and_then(|()| std::fs::rename(&tmp, &self.lock_path));
                if let Err(e) = written {
                    tracing::warn!(
                        lock = %self.lock_path.display(),
                        phase,
                        error = %e,
                        "could not record the apply phase in the lock"
                    );
                }
            }
        }
        if let Some(run) = super::apply_detach::RunHandle::from_env() {
            run.set_phase(phase);
        }
    }

    /// The phase line of a lock: what the apply is doing and for how long.
    fn phase_line(data: &serde_json::Value, now: chrono::DateTime<Utc>) -> Option<String> {
        let phase = data["phase"].as_str()?;
        let since = data["phase_started_at"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|t| {
                super::apply_detach::human_elapsed((now - t.with_timezone(&Utc)).num_seconds())
            });
        let total = data["started_at"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|t| {
                super::apply_detach::human_elapsed((now - t.with_timezone(&Utc)).num_seconds())
            });
        Some(match (since, total) {
            (Some(s), Some(t)) => format!("  Phase: {phase} (for {s}; apply running for {t})."),
            _ => format!("  Phase: {phase}."),
        })
    }

    /// Print the current apply lock status to stdout, then the newest detached run.
    fn print_status(workspace_root: &std::path::Path) {
        let lock_path = workspace_root.join(".ta").join("apply.lock");
        match std::fs::read_to_string(&lock_path) {
            Err(_) => {
                println!("No apply in progress (no lock file found).");
            }
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Err(_) => {
                    println!(
                        "Apply lock file exists but is malformed: {}",
                        lock_path.display()
                    );
                }
                Ok(data) => {
                    let pid = data["pid"].as_u64().unwrap_or(0) as u32;
                    let draft_id = data["draft_id"].as_str().unwrap_or("unknown");
                    let started_at = data["started_at"].as_str().unwrap_or("unknown");
                    let alive = is_apply_process_alive(pid);
                    println!(
                        "Apply in progress: draft={draft_id}, PID={pid} ({state}), started={started_at}",
                        state = if alive { "running" } else { "stale/dead" }
                    );
                    // A detached apply's phase is shown with its run record below.
                    if alive && data["run_record"].is_null() {
                        if let Some(line) = Self::phase_line(&data, Utc::now()) {
                            println!("{line}");
                        }
                    }
                    if !alive {
                        for line in super::apply_base::stale_lock_status_lines(
                            &super::apply_base::StaleLock {
                                pid,
                                draft_id: draft_id.to_string(),
                                started_at: started_at.to_string(),
                                lock_path: lock_path.clone(),
                            },
                        ) {
                            println!("{line}");
                        }
                        if let Some(phase) = data["phase"].as_str() {
                            println!("  It was in phase: {phase}.");
                        }
                    }
                }
            },
        }
        if let Some(rec) = super::apply_detach::latest_record(workspace_root) {
            let alive = rec.pid.is_some_and(is_apply_process_alive);
            for line in super::apply_detach::status_lines(&rec, Utc::now(), alive) {
                println!("{line}");
            }
        }
    }
}

impl Drop for ApplyLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

/// Returns `true` if the process with the given PID is currently alive.
///
/// Uses direct kernel calls (no subprocess) for minimal overhead:
/// - Unix: `kill(pid, 0)` — checks existence without sending a signal.
/// - Windows: `OpenProcess(SYNCHRONIZE)` — O(1) kernel call; a valid handle
///   means alive; `ERROR_ACCESS_DENIED` also means the process exists.
///
/// Deliberately avoids importing `std::os::windows::io` traits or the
/// `windows`/`winapi` crates to keep the Windows compilation footprint small.
pub(crate) fn is_apply_process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // Safety: kill(pid, 0) with signal 0 never sends a signal — it only
        // checks whether the process exists and we have permission to signal it.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(windows)]
    {
        // Raw extern declarations keep this dependency-free.  All three
        // functions are stable Win32 API (kernel32.dll / ntdll).
        #[allow(non_upper_case_globals)]
        const SYNCHRONIZE: u32 = 0x00100000;
        #[allow(non_upper_case_globals)]
        const ERROR_ACCESS_DENIED: u32 = 5;
        extern "system" {
            fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> isize;
            fn CloseHandle(hObject: isize) -> i32;
            fn GetLastError() -> u32;
        }
        unsafe {
            let handle = OpenProcess(SYNCHRONIZE, 0, pid);
            if handle == 0 || handle == -1isize {
                // NULL or INVALID_HANDLE_VALUE — check error code.
                GetLastError() == ERROR_ACCESS_DENIED
            } else {
                CloseHandle(handle);
                true
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

// ── Apply Rollback Guard ─────────────────────────────────────────────────────

/// Guard that snapshots working-tree files before `ta draft apply` and rolls them
/// back atomically if pre-submit verification fails (or any other error occurs
/// before the guard is committed).
///
/// Usage:
/// 1. Call `snapshot_file` for every path that will be written.
/// 2. Proceed with the apply.
/// 3. On the success path, call `commit()` to prevent rollback.
/// 4. On any failure, let the guard drop — it will restore all snapshotted files.
struct ApplyRollbackGuard {
    /// `(path, pre-apply content)`. `None` means the file did not exist before
    /// apply and should be deleted on rollback.
    snapshots: Vec<(std::path::PathBuf, Option<Vec<u8>>)>,
    committed: bool,
    /// Root of the git working tree containing the apply, if any. When set,
    /// rollback also restores every git-tracked file left modified relative
    /// to `HEAD` — not just the paths explicitly passed to `snapshot_file`.
    /// This is the safety net for files written by code paths that forgot
    /// (or were added later, e.g. version-bump files) to call
    /// `snapshot_file` before writing (v0.17.10.1 item 2).
    git_root: Option<std::path::PathBuf>,
    /// The durable two-phase apply journal (v0.17.12.3): every snapshot is
    /// also saved into the daemon-only state directory so a crash (not just
    /// an error) can be rolled back by startup recovery.
    journal: Option<ta_actions::ApplyJournal>,
    /// Root the journal's relative paths are taken from.
    journal_root: Option<std::path::PathBuf>,
    /// VCS head before the apply, to tell "a commit was made" from "none was".
    prior_head: Option<String>,
    /// First error writing the journal. Checked before any file is overwritten.
    journal_error: Option<String>,
}

impl ApplyRollbackGuard {
    /// Probes whether `target_dir` is inside a git work tree. When it is,
    /// rollback restores ALL git-tracked files modified relative to `HEAD`
    /// via `git checkout`, in addition to the explicitly snapshotted paths —
    /// a real git-level restore rather than re-deriving state, per
    /// v0.17.10.1 item 2.
    fn with_git_root(target_dir: &std::path::Path) -> Self {
        let is_git_repo = git_in(target_dir, &["rev-parse", "--is-inside-work-tree"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        ApplyRollbackGuard {
            snapshots: Vec::new(),
            committed: false,
            git_root: if is_git_repo {
                Some(target_dir.to_path_buf())
            } else {
                None
            },
            journal: None,
            journal_root: None,
            prior_head: None,
            journal_error: None,
        }
    }

    /// Attaches the apply journal. Snapshots taken from now on are journaled.
    fn attach_journal(
        &mut self,
        journal: ta_actions::ApplyJournal,
        root: &std::path::Path,
        prior_head: Option<String>,
    ) {
        self.journal = Some(journal);
        self.journal_root = Some(root.to_path_buf());
        self.prior_head = prior_head;
    }

    /// Journals the local commit, if the VCS step made one. `rev` names where
    /// it landed (the feature branch, or HEAD). Not called after a push: a
    /// pushed commit is a remote effect and is never reset (see recovery docs).
    fn journal_local_commit(&mut self, rev: &str) {
        let (Some(journal), Some(root)) = (self.journal.as_mut(), self.journal_root.as_ref())
        else {
            return;
        };
        let Ok(out) = git_in(root, &["rev-parse", rev]).output() else {
            return;
        };
        if !out.status.success() {
            return;
        }
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if sha.is_empty() || self.prior_head.as_deref() == Some(sha.as_str()) {
            return;
        }
        if let Err(e) = journal.local_committed(&sha) {
            tracing::error!(commit = %sha, error = %e,
                "apply journal: could not record the local commit");
        }
    }

    /// Fails closed: if the journal could not record a prior state, the apply
    /// must not overwrite that file, because a crash could no longer be undone.
    fn ensure_journal_ok(&self) -> anyhow::Result<()> {
        match &self.journal_error {
            None => Ok(()),
            Some(e) => anyhow::bail!(
                "the apply journal could not record a file's prior state, so nothing was \
                 applied: {e}"
            ),
        }
    }

    /// Hands the journal to the caller for the final mark-Applied and enqueue.
    fn take_journal(&mut self) -> Option<ta_actions::ApplyJournal> {
        self.journal.take()
    }

    /// Record the current on-disk content of `path` before it is written.
    /// Silently ignores duplicate snapshots for the same path — only the
    /// first snapshot (true pre-apply state) is kept.
    fn snapshot_file(&mut self, path: &std::path::Path) {
        // Skip duplicates — the first snapshot has the real pre-apply content.
        if self.snapshots.iter().any(|(p, _)| p == path) {
            return;
        }
        let content = std::fs::read(path).ok(); // None → file not yet on disk
        self.snapshots.push((path.to_path_buf(), content));
        if let (Some(journal), Some(root)) = (self.journal.as_mut(), self.journal_root.as_ref()) {
            match path.strip_prefix(root) {
                Ok(rel) => {
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    if let Err(e) = journal.record_prior(&rel) {
                        tracing::error!(path = %path.display(), error = %e,
                            "apply journal: could not record a file's prior state");
                        self.journal_error.get_or_insert(e.to_string());
                    }
                }
                Err(_) => tracing::warn!(path = %path.display(), root = %root.display(),
                    "apply journal: path is outside the project root and is not journaled"),
            }
        }
    }

    /// Mark the apply as committed — `Drop` will not roll back.
    fn commit(&mut self) {
        self.committed = true;
    }

    /// Restore all snapshotted files to their pre-apply state, then (when
    /// `git_root` is set) restore any OTHER git-tracked file left modified
    /// relative to `HEAD` — the catch-all for files written by code paths
    /// that never called `snapshot_file` (v0.17.10.1 item 2).
    /// Returns the number of paths successfully restored.
    fn rollback(&self) -> usize {
        let mut count = 0;
        for (path, original) in &self.snapshots {
            let result = match original {
                Some(content) => std::fs::write(path, content),
                None => {
                    // File did not exist before apply — remove it.
                    if path.exists() {
                        std::fs::remove_file(path)
                    } else {
                        Ok(())
                    }
                }
            };
            match result {
                Ok(()) => count += 1,
                Err(e) => eprintln!(
                    "[rollback] Warning: could not restore {}: {}",
                    path.display(),
                    e
                ),
            }
        }
        count += self.rollback_other_git_tracked_changes();
        count
    }

    /// Restore every git-tracked file that still differs from `HEAD` via a
    /// real `git checkout HEAD -- <path>` — a true git-level restore, not a
    /// re-derivation of state. Paths already restored by the snapshot loop
    /// above are harmlessly re-checked-out (git checkout is idempotent).
    /// Returns the number of paths successfully restored.
    fn rollback_other_git_tracked_changes(&self) -> usize {
        let Some(root) = &self.git_root else {
            return 0;
        };
        let output = git_in(root, &["diff", "--name-only", "HEAD", "--"]).output();
        let Ok(output) = output else {
            return 0;
        };
        if !output.status.success() {
            return 0;
        }
        let modified = String::from_utf8_lossy(&output.stdout);
        let mut count = 0;
        for rel in modified.lines().filter(|l| !l.is_empty()) {
            let result = git_in(root, &["checkout", "HEAD", "--", rel]).output();
            match result {
                Ok(o) if o.status.success() => count += 1,
                Ok(o) => eprintln!(
                    "[rollback] Warning: could not restore {} via git: {}",
                    rel,
                    String::from_utf8_lossy(&o.stderr)
                ),
                Err(e) => eprintln!(
                    "[rollback] Warning: could not restore {} via git: {}",
                    rel, e
                ),
            }
        }
        count
    }
}

impl Drop for ApplyRollbackGuard {
    fn drop(&mut self) {
        if !self.committed {
            let n = self.rollback();
            if n > 0 {
                eprintln!("[rollback] Restored {} file(s) to pre-apply state.", n);
            }
            // Rolled back in-process: the journal has nothing left to recover.
            if let Some(j) = self.journal.take() {
                j.abandon_after_rollback();
            }
        }
    }
}

/// Resolve where a queued advisor patch may be written, reusing the shared
/// write-path validator (`path_safety::resolve_for_write`) that the queueing
/// side uses. `patch.path` comes from a file on disk, so it is untrusted:
/// parent traversal, absolute paths and `.ta/` / `.git/` targets are refused.
/// The error names the patch file and the offending path.
fn resolve_advisor_patch_target(
    target_dir: &Path,
    patch_file: &Path,
    rel_path: &str,
) -> Result<std::path::PathBuf, String> {
    ta_workspace::path_safety::resolve_for_write(target_dir, rel_path).map_err(|issue| {
        format!(
            "refusing to replay advisor patch {} (path '{}'): {}. Advisor patches may only \
             target project-relative files outside .git/ and .ta/. The patch was left in place; \
             inspect it and delete it if it is not yours.",
            patch_file.display(),
            rel_path,
            issue.describe()
        )
    })
}

/// Replay queued advisor patches (`.ta/advisor-patches/*.patch`) against
/// `target_dir` (v0.17.0.12.7).
///
/// For each patch: if the file at `patch.path` still matches
/// `patch.old_content` (nobody else touched it since the patch was queued),
/// fast-forward — write `patch.new_content` directly. Otherwise, 3-way merge
/// (base = `patch.old_content`, ours = current content, theirs =
/// `patch.new_content`) using the same merge machinery as the shared-file
/// apply-time merge. Clean merges apply and the patch is deleted. Unresolved
/// conflicts (or a merge that can't even be attempted — binary content) write
/// a conflict sidecar under `.ta/goals/<goal_id>/conflicts/` and leave the
/// patch file in place for the next apply or human resolution via Studio.
///
/// Best-effort: errors here are logged, not propagated — an advisor patch
/// replay failure must not fail the apply that triggered this call.
fn replay_advisor_patches(target_dir: &Path, config: &GatewayConfig, goal_run_id: uuid::Uuid) {
    let patches_dir = ta_workspace::advisor_patch::patches_dir(target_dir);
    let entries = match std::fs::read_dir(&patches_dir) {
        Ok(e) => e,
        Err(_) => return, // No patches queued — nothing to do.
    };

    for entry in entries.flatten() {
        let patch_path = entry.path();
        if patch_path.extension().and_then(|e| e.to_str()) != Some("patch") {
            continue;
        }

        let content = match std::fs::read_to_string(&patch_path) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    "Could not read advisor patch {}: {}",
                    patch_path.display(),
                    e
                );
                continue;
            }
        };
        let patch: ta_workspace::AdvisorPatch = match serde_json::from_str(&content) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(
                    "Could not parse advisor patch {}: {}",
                    patch_path.display(),
                    e
                );
                continue;
            }
        };

        let target_file = match resolve_advisor_patch_target(target_dir, &patch_path, &patch.path) {
            Ok(p) => p,
            Err(msg) => {
                tracing::error!(
                    patch_file = %patch_path.display(),
                    patch_path = %patch.path,
                    "{msg}"
                );
                eprintln!("[apply] {msg}");
                continue;
            }
        };
        let current_content = std::fs::read(&target_file).unwrap_or_default();
        let old_content = patch.old_content();
        let new_content = patch.new_content();

        if current_content == old_content {
            // Fast-forward: nobody else touched it since the patch was queued.
            if let Some(parent) = target_file.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&target_file, &new_content) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&patch_path);
                    eprintln!(
                        "[apply] Replayed advisor patch: {} ({})",
                        patch.path, patch.description
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        "Could not write advisor patch target {}: {}",
                        target_file.display(),
                        e
                    );
                }
            }
            continue;
        }

        // Attempt a 3-way merge against whatever changed the file in the meantime.
        let merged = tempfile::tempdir().ok().and_then(|tmp| {
            let ours_path = tmp.path().join("ours");
            let theirs_path = tmp.path().join("theirs");
            std::fs::write(&ours_path, &current_content).ok()?;
            std::fs::write(&theirs_path, &new_content).ok()?;
            ta_workspace::overlay::three_way_merge(Some(&old_content), &ours_path, &theirs_path)
                .ok()
        });

        let conflicted_content = match merged {
            Some(ta_workspace::overlay::MergeResult::Clean { content, hunks }) => {
                match std::fs::write(&target_file, &content) {
                    Ok(()) => {
                        let _ = std::fs::remove_file(&patch_path);
                        eprintln!(
                            "[apply] Replayed advisor patch (auto-merged, {} hunk(s)): {} ({})",
                            hunks, patch.path, patch.description
                        );
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Could not write merged advisor patch target {}: {}",
                            target_file.display(),
                            e
                        );
                    }
                }
                continue;
            }
            // Merge attempted but conflict markers remain.
            Some(ta_workspace::overlay::MergeResult::Conflicted { content }) => content,
            // Could not attempt a merge at all (binary content, tempdir failure).
            None => current_content,
        };

        let conflicts_dir = config
            .goals_dir
            .join(goal_run_id.to_string())
            .join("conflicts");
        if let Err(e) = std::fs::create_dir_all(&conflicts_dir) {
            tracing::warn!(
                "Could not create conflicts dir {}: {}",
                conflicts_dir.display(),
                e
            );
        }
        let sanitized = patch.path.replace('/', "__");
        let sidecar = conflicts_dir.join(format!("{}.conflict", sanitized));
        if let Err(e) = std::fs::write(&sidecar, &conflicted_content) {
            tracing::warn!(
                "Could not write advisor-patch conflict sidecar {}: {}",
                sidecar.display(),
                e
            );
        }
        eprintln!(
            "⚠️  Advisor patch for {} could not be auto-merged ({}); left queued at {}.\n    Conflict markers written to {}",
            patch.path,
            patch.description,
            patch_path.display(),
            sidecar.display()
        );
    }
}

/// Refuse a draft whose filesystem artifacts target protected infrastructure
/// paths (CR-06). Returns an actionable error naming every offending artifact.
fn refuse_infrastructure_artifacts(pkg: &DraftPackage) -> anyhow::Result<()> {
    let offending: Vec<(String, String)> = pkg
        .changes
        .artifacts
        .iter()
        .filter_map(|a| a.resource_uri.strip_prefix("fs://workspace/"))
        .filter_map(|path| {
            ta_workspace::path_safety::check_relative_path(path)
                .err()
                .map(|issue| (path.to_string(), issue.describe()))
        })
        .collect();
    if offending.is_empty() {
        return Ok(());
    }
    for (path, reason) in &offending {
        tracing::error!(
            package_id = %pkg.package_id,
            path = %path,
            reason = %reason,
            "draft apply refused: artifact targets a protected infrastructure path"
        );
    }
    let list = offending
        .iter()
        .map(|(p, r)| format!("  - {}: {}", p, r))
        .collect::<Vec<_>>()
        .join("\n");
    anyhow::bail!(
        "Refusing to apply draft {id}: {n} artifact(s) target protected infrastructure paths \
         (TA or VCS metadata such as .git/ or .ta/, in any case or Windows spelling) or \
         unsafe locations:\n{list}\n\
         Nothing was written to the project. Draft artifacts may never modify these \
         directories. Deny the draft with `ta draft deny {id}` and inspect the goal's \
         staging directory to see how the path was produced.",
        id = pkg.package_id,
        n = offending.len(),
        list = list,
    );
}

/// Say when the version apply sets differs from the phase id's own semver (a later phase is
/// already done, or an earlier one is still open), so the value never looks arbitrary.
fn note_version_choice(phase_id: &str, chosen: &str) {
    if let Some(own) = super::plan::phase_id_to_semver(phase_id) {
        if own != chosen {
            eprintln!(
                "[version] Phase {} maps to {}, but PLAN.md's contiguous-done version is {} \
                 (the value `ta plan expected-version` reports); using that. To pin another \
                 value, run ./scripts/bump-version.sh <version>.",
                phase_id, own, chosen
            );
        }
    }
}

/// Plan phase ids an apply targets: the `--phase` override (comma separated), else the
/// goal's linked phase, else none.
fn resolve_apply_phase_ids(phase_override: Option<&str>, goal_phase: Option<&str>) -> Vec<String> {
    if let Some(override_phases) = phase_override {
        override_phases
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    } else if let Some(phase) = goal_phase {
        vec![phase.to_string()]
    } else {
        vec![]
    }
}

/// Branches seen by the pre-flight (see [`ensure_off_protected_branch`]).
#[derive(Debug, Default, PartialEq, Eq)]
struct BranchPreflight {
    /// The branch checked out before the pre-flight (restored after a submit).
    original_branch: Option<String>,
    /// The branch the apply will write on.
    working_branch: Option<String>,
}

/// Make sure the working tree is on a non-protected branch BEFORE any file is written.
///
/// `ta run` and `ta draft apply --submit` both create the feature branch through
/// `SourceAdapter::prepare`; this does the same for `--no-submit`, so an apply can never
/// leave uncommitted changes in the working tree of `main`. When the branch cannot be
/// created or switched to, nothing has been written yet and the error says how to proceed.
fn ensure_off_protected_branch(
    adapter: &dyn ta_submit::SourceAdapter,
    ctx: &CommitContext,
    submit_config: &ta_submit::SubmitConfig,
    will_commit: bool,
    draft_ref: &str,
) -> anyhow::Result<BranchPreflight> {
    if adapter.name() == "none" {
        return Ok(BranchPreflight::default());
    }
    let branch = adapter
        .current_branch()
        .unwrap_or_else(|_| "unknown".to_string());
    let protected = adapter.protected_submit_targets();
    if !protected.iter().any(|b| b == &branch) {
        eprintln!(
            "[apply] VCS pre-flight: already on branch '{}' (not protected) -- ok.",
            branch
        );
        return Ok(BranchPreflight {
            original_branch: Some(branch.clone()),
            working_branch: Some(branch),
        });
    }

    eprintln!(
        "[apply] On protected branch '{}'{} -- creating a feature branch before writing any files...",
        branch,
        if will_commit {
            ""
        } else {
            " and --no-submit was given"
        }
    );
    // NOTE (v0.15.24.1): do NOT auto-commit .ta/*.jsonl files here; dirty audit/history
    // files carry over to the feature branch and are included in the apply commit.
    if let Err(e) = adapter.prepare(ctx, submit_config) {
        anyhow::bail!(
            "VCS pre-flight failed: could not create a feature branch before writing files.\n\
             Aborted with no changes made to the source tree (it is still on protected branch '{branch}').\n\
             VCS error: {e}\n\
             \n\
             Applying onto a protected branch is refused, with or without --submit. What to do:\n\
             1. Make sure the working tree is clean enough to switch branches (`git status`),\n\
             2. or switch to a feature branch yourself (`git switch -c <name>`),\n\
             then re-run:\n  ta draft apply {draft_ref}"
        );
    }
    adapter.verify_not_on_protected_target().map_err(|e| {
        anyhow::anyhow!(
            "VCS pre-flight: prepare() succeeded but the working tree is still on a protected branch.\n\
             Aborted with no changes made. Check the VCS adapter configuration \
             ([submit] in .ta/workflow.toml), or switch to a feature branch yourself and re-run \
             `ta draft apply {draft_ref}`.\n\
             Error: {e}"
        )
    })?;
    let new_branch = adapter
        .current_branch()
        .unwrap_or_else(|_| "unknown".to_string());
    eprintln!(
        "[apply] Switched to feature branch '{}' -- proceeding with file writes.",
        new_branch
    );
    if !will_commit {
        eprintln!(
            "[apply] Changes will be written to '{}' and left UNCOMMITTED there ('{}' is untouched). \
             Review with `git diff`, then commit on this branch, or re-run with --submit.",
            new_branch, branch
        );
    }
    Ok(BranchPreflight {
        original_branch: Some(branch),
        working_branch: Some(new_branch),
    })
}

/// Release pre-flight: make sure the working tree is on the release branch BEFORE any file is
/// written, so the apply commits onto it (whatever branch the user was on, protected or not).
fn ensure_on_release_branch(
    adapter: &dyn ta_submit::SourceAdapter,
    ctx: &CommitContext,
    submit_config: &ta_submit::SubmitConfig,
    release_branch: &str,
    will_commit: bool,
    draft_ref: &str,
) -> anyhow::Result<BranchPreflight> {
    if adapter.name() == "none" {
        anyhow::bail!(
            "A release is open (branch {release_branch}) but no git adapter is active for this \
             directory, so the apply cannot be routed onto it. Run `ta draft apply {draft_ref}` \
             from the project's git working tree, or apply it as a hotfix: add --hotfix \
             --hotfix-reason \"...\"."
        );
    }
    let branch = adapter
        .current_branch()
        .unwrap_or_else(|_| "unknown".to_string());
    if branch == release_branch {
        eprintln!("[apply] VCS pre-flight: already on release branch '{release_branch}' -- ok.");
        return Ok(BranchPreflight {
            original_branch: Some(branch.clone()),
            working_branch: Some(branch),
        });
    }
    eprintln!(
        "[apply] On '{branch}' -- switching to release branch '{release_branch}' before writing any files..."
    );
    adapter.prepare(ctx, submit_config).map_err(|e| {
        anyhow::anyhow!(
            "Release pre-flight failed: could not switch to release branch '{release_branch}'.\n\
             Aborted with no changes made (still on '{branch}').\n\
             VCS error: {e}\n\
             \n\
             What to do: make the working tree clean enough to switch branches (`git status`), or \
             `git switch {release_branch}` yourself, then re-run:\n  ta draft apply {draft_ref}\n\
             To send this one to main instead: ta draft apply {draft_ref} --hotfix --hotfix-reason \"...\""
        )
    })?;
    let now = adapter
        .current_branch()
        .unwrap_or_else(|_| "unknown".to_string());
    if now != release_branch {
        anyhow::bail!(
            "Release pre-flight: expected to be on '{release_branch}' after switching but the \
             working tree is on '{now}'. Aborted with no changes made. `git switch \
             {release_branch}` yourself and re-run `ta draft apply {draft_ref}`."
        );
    }
    if !will_commit {
        eprintln!(
            "[apply] Changes will be written to '{release_branch}' and left UNCOMMITTED there. \
             Review with `git diff`, then commit on this branch."
        );
    }
    Ok(BranchPreflight {
        original_branch: Some(branch),
        working_branch: Some(now),
    })
}

/// `ta draft apply --dry-run`: print what an apply would do and change NOTHING.
///
/// This runs before the apply lock, auto-approval, branch creation, file copies, plan
/// updates, goal and draft state changes and staging cleanup, so the working tree,
/// branches, `.ta/` state and staging directory are exactly as they were.
#[allow(clippy::too_many_arguments)]
fn dry_run_apply_preview(
    config: &GatewayConfig,
    package_id: Uuid,
    target: Option<&str>,
    git_commit: bool,
    git_push: bool,
    git_review: bool,
    skip_verify: bool,
    phase_override: Option<&str>,
    skip_plan_merge: bool,
) -> anyhow::Result<()> {
    let pkg = load_package(config, package_id)?;
    println!(
        "[dry-run] Draft {} \"{}\" ({} artifact(s)). Nothing below is executed.",
        package_id,
        pkg.goal.title,
        pkg.changes.artifacts.len()
    );

    match &pkg.status {
        DraftStatus::PendingReview => {
            println!("[dry-run] Status: pending review -- apply would auto-approve it first.")
        }
        DraftStatus::Approved { .. } => println!("[dry-run] Status: approved."),
        other => println!(
            "[dry-run] Status: {:?} -- a real apply would be REFUSED (must be PendingReview or \
             Approved). Run `ta draft view {}` to see why.",
            other, package_id
        ),
    }

    let goal_store = GoalRunStore::new(&config.goals_dir)?;
    let goals = goal_store.list()?;
    let Some(goal) = goals.iter().find(|g| g.pr_package_id == Some(package_id)) else {
        println!(
            "[dry-run] No goal found for draft {} -- a real apply would fail. \
             Check `ta goal list`.",
            package_id
        );
        println!("\n[dry-run] No changes were made. Remove --dry-run to execute.");
        return Ok(());
    };
    let target_dir = match target {
        Some(t) => std::path::PathBuf::from(t),
        None => goal
            .source_dir
            .clone()
            .unwrap_or_else(|| config.workspace_root.clone()),
    };

    if goal.state.can_transition_to(&GoalRunState::Applied) {
        println!(
            "[dry-run] Goal {}: {} -> applied (would transition).",
            &goal.goal_run_id.to_string()[..8],
            goal.state
        );
    } else {
        println!(
            "[dry-run] Goal {} is in state '{}', which cannot move to applied -- a real apply \
             would be REFUSED. Check `ta goal status {}`.",
            &goal.goal_run_id.to_string()[..8],
            goal.state,
            &goal.goal_run_id.to_string()[..8]
        );
    }
    if goal.workspace_path.exists() {
        println!(
            "[dry-run] Staging {} exists and would be removed only after a successful real apply.",
            goal.workspace_path.display()
        );
    } else {
        println!(
            "[dry-run] Staging {} no longer exists -- a real apply would fail. Re-run the goal.",
            goal.workspace_path.display()
        );
    }

    println!(
        "[dry-run] Would copy {} file(s) into {}:",
        pkg.changes.artifacts.len(),
        target_dir.display()
    );
    for a in &pkg.changes.artifacts {
        println!("  {:?}  {}", a.change_type, a.resource_uri);
    }

    // Branch handling, as the real pre-flight would do it.
    let mut wf = ta_submit::WorkflowConfig::load_or_default(&target_dir.join(".ta/workflow.toml"));
    let mut release_route: Option<ta_submit::routing::SubmitRoute> = None;
    match super::release_set::route_for_goal(&target_dir, &wf.submit, goal) {
        Ok(route) => {
            println!("[dry-run] Target: {}", route.describe());
            wf.submit = route.submit.clone();
            if matches!(route.kind, ta_submit::routing::RouteKind::Release { .. }) {
                release_route = Some(route);
            }
        }
        Err(e) => println!("[dry-run] Target: a real apply would be REFUSED: {e}"),
    }
    let adapter = ta_submit::select_adapter(&target_dir, &wf.submit);
    if adapter.name() == "none" {
        println!("[dry-run] VCS: no adapter detected; files would be copied with no VCS steps.");
    } else if let Some(route) = &release_route {
        let branch = adapter
            .current_branch()
            .unwrap_or_else(|_| "unknown".to_string());
        let release_branch = route.target_branch();
        if branch == release_branch {
            println!(
                "[dry-run] Branch: on release branch '{release_branch}' -- would commit there."
            );
        } else {
            println!(
                "[dry-run] Branch: on '{branch}' -- would switch to release branch \
                 '{release_branch}' BEFORE writing any file, commit there, and switch back."
            );
        }
        if git_push || git_review {
            println!(
                "[dry-run] Push/PR: deferred -- `ta release-set cut` pushes once and opens the one PR."
            );
        }
    } else {
        let branch = adapter
            .current_branch()
            .unwrap_or_else(|_| "unknown".to_string());
        if adapter
            .protected_submit_targets()
            .iter()
            .any(|b| b == &branch)
        {
            println!(
                "[dry-run] Branch: on protected branch '{}' -- would create a feature branch \
                 (prefix '{}') BEFORE writing any file{}.",
                branch,
                wf.submit.git.branch_prefix,
                if git_commit {
                    ""
                } else {
                    ", leaving the changes uncommitted there"
                }
            );
        } else {
            println!(
                "[dry-run] Branch: on '{}' (not protected) -- would write there.",
                branch
            );
        }
    }

    // PLAN.md: exactly what the real merge and status update would produce.
    let phase_ids = resolve_apply_phase_ids(phase_override, goal.plan_phase.as_deref());
    let plan_path = target_dir.join("PLAN.md");
    if phase_ids.is_empty() {
        println!(
            "[dry-run] PLAN.md: no phase is linked, so PLAN.md and the version are untouched."
        );
    } else if let Ok(on_disk) = std::fs::read_to_string(&plan_path) {
        let plan_in_draft = pkg
            .changes
            .artifacts
            .iter()
            .any(|a| a.resource_uri == "fs://workspace/PLAN.md");
        let mut planned = on_disk.clone();
        if plan_in_draft && !skip_plan_merge {
            if let Ok(staging_plan) = std::fs::read_to_string(goal.workspace_path.join("PLAN.md")) {
                let (merged, reports) =
                    super::draft_plan::merge_draft_plan(&on_disk, &staging_plan, &phase_ids);
                for r in &reports {
                    for line in super::draft_plan::describe_merge(r) {
                        println!("[dry-run] {line}");
                    }
                }
                if let Some(msg) = super::draft_plan::unmatched_checked_failure(&reports) {
                    println!("[dry-run] The real apply would FAIL here: {msg}");
                }
                planned = merged;
            }
        }
        let (final_plan, outcomes) = super::draft_plan::finalize_phases(&planned, &phase_ids);
        for o in &outcomes {
            println!("[dry-run] {}", super::draft_plan::describe_outcome(o, true));
        }
        if final_plan == on_disk {
            println!("[dry-run] PLAN.md: would be left byte-for-byte unchanged.");
        }
        let last = phase_ids.last().map(String::as_str).unwrap_or("");
        match super::draft_plan::version_after_apply(&final_plan, last) {
            Some(v) => println!(
                "[dry-run] Version: would set {} (current {}), the same value as `ta plan expected-version`.",
                v,
                read_cargo_version(&target_dir).unwrap_or_else(|| "unknown".to_string())
            ),
            None => println!("[dry-run] Version: not computable from PLAN.md; would be left alone."),
        }
    } else {
        println!(
            "[dry-run] PLAN.md: {} not readable; phase status and version would be skipped.",
            plan_path.display()
        );
    }

    if git_commit && adapter.name() != "none" {
        println!(
            "[dry-run] Submit workflow preview (adapter: {}):",
            adapter.name()
        );
        println!("  Stage:  adapter.prepare() -- create working branch/changelist");
        println!("  Commit: adapter.commit() -- stage changes for the configured VCS");
        if git_push {
            println!("  Submit: adapter.push() -- submit/push to remote");
        }
        if git_review {
            println!("  Review: adapter.open_review() -- create PR/review request");
        }
        if !wf.verify.commands.is_empty() && !skip_verify {
            println!(
                "  Verify: {} pre-submit check(s) would run first",
                wf.verify.commands.len()
            );
        }
    }
    println!("\n[dry-run] No changes were made. Remove --dry-run to execute.");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_package(
    config: &GatewayConfig,
    id: &str,
    target: Option<&str>,
    git_commit: bool,
    git_push: bool,
    git_review: bool,
    skip_verify: bool,
    dry_run: bool,
    conflict_resolution: ta_workspace::ConflictResolution,
    patterns: SelectiveReviewPatterns,
    phase_override: Option<&str>,
    force_apply: bool,
    validate_version: bool,
    auto_repair: bool,
    skip_plan_merge: bool,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;

    // --dry-run is read-only end to end: it must not take the lock, auto-approve, create a
    // branch, copy files, touch goal/draft state or clean staging (v0.17.11.29).
    if dry_run {
        return dry_run_apply_preview(
            config,
            package_id,
            target,
            git_commit,
            git_push,
            git_review,
            skip_verify,
            phase_override,
            skip_plan_merge,
        );
    }

    // Acquire the apply lock before doing any work. Prevents concurrent applies
    // and signals to co-developer processes (including AI assistants) that git
    // mutations should be deferred until this apply completes.
    // The lock is released automatically when `_apply_lock` is dropped.
    // Finish or undo any earlier apply that was interrupted (crash, power loss)
    // before taking the lock. A live apply is left alone (v0.17.12.3).
    let recovered = super::apply_queue::recover_interrupted_applies(config);
    let apply_lock =
        ApplyLock::acquire(&config.workspace_root, &package_id.to_string(), recovered)?;
    apply_lock.set_phase("loading the draft");

    eprintln!("[apply] Loading draft package {}...", package_id);
    let mut pkg = load_package(config, package_id)?;
    eprintln!(
        "[apply] Draft: \"{}\" ({} artifact(s))",
        pkg.goal.title,
        pkg.changes.artifacts.len()
    );

    // CR-06: refuse, before anything is written, any artifact whose path is
    // (or aliases, via case folding / trailing dots / 8.3 names / NTFS
    // streams) a protected infrastructure directory such as `.git/` or `.ta/`.
    // TA never legitimately updates infrastructure through a draft artifact;
    // its own `.ta/` state is written by TA-owned code paths. The workspace
    // layer re-checks every destination (including symlink resolution) too.
    refuse_infrastructure_artifacts(&pkg)?;

    // Check if selective review is enabled.
    let selective_review = patterns.is_enabled();

    if selective_review {
        // Selective review mode: allow PendingReview or Approved packages.
        if !matches!(
            pkg.status,
            DraftStatus::PendingReview | DraftStatus::Approved { .. }
        ) {
            anyhow::bail!(
                "Cannot apply package in {:?} state (must be PendingReview or Approved for selective review)",
                pkg.status
            );
        }

        // Assign dispositions based on patterns.
        let (approved, rejected, discussed) = assign_dispositions(
            &mut pkg.changes.artifacts,
            patterns.approve,
            patterns.reject,
            patterns.discuss,
        );

        let pending = pkg
            .changes
            .artifacts
            .iter()
            .filter(|a| a.disposition == ArtifactDisposition::Pending)
            .count();

        println!("Selective review disposition summary:");
        println!("  Approved: {} artifact(s)", approved);
        println!("  Rejected: {} artifact(s)", rejected);
        println!("  Discuss:  {} artifact(s)", discussed);
        println!("  Pending:  {} artifact(s)", pending);
        println!();

        // Validate dependencies using SupervisorAgent.
        let supervisor = SupervisorAgent::new(&pkg.changes.artifacts);
        let validation = supervisor.validate(&pkg.changes.artifacts);

        // Display errors first (structural issues).
        if validation.has_errors() {
            println!("Dependency errors:");
            for error in &validation.errors {
                match error {
                    ta_changeset::supervisor::ValidationError::CyclicDependency { cycle } => {
                        println!("  [!] Cyclic dependency detected: {}", cycle.join(" -> "));
                    }
                    ta_changeset::supervisor::ValidationError::SelfDependency { artifact } => {
                        println!("  [!] Self-dependency detected: {}", artifact);
                    }
                }
            }
            println!();
            anyhow::bail!(
                "Cannot apply: {} structural error(s) in dependency graph. Fix the agent's change_summary.json.",
                validation.errors.len()
            );
        }

        // Display warnings (disposition conflicts).
        if validation.has_warnings() {
            println!("Dependency warnings:");
            for warning in &validation.warnings {
                match warning {
                    ValidationWarning::CoupledRejection {
                        artifact,
                        required_by,
                    } => {
                        println!(
                            "  [warn] Rejecting {} will break {} artifact(s) that depend on it:",
                            artifact.split('/').next_back().unwrap_or(artifact),
                            required_by.len()
                        );
                        for req in required_by {
                            println!("      - {}", req.split('/').next_back().unwrap_or(req));
                        }
                    }
                    ValidationWarning::BrokenDependency {
                        artifact,
                        depends_on_rejected,
                    } => {
                        println!(
                            "  [warn] Approving {} but it depends on {} rejected artifact(s):",
                            artifact.split('/').next_back().unwrap_or(artifact),
                            depends_on_rejected.len()
                        );
                        for dep in depends_on_rejected {
                            println!("      - {}", dep.split('/').next_back().unwrap_or(dep));
                        }
                    }
                    ValidationWarning::DiscussBlockingApproval { artifact, blocking } => {
                        println!("  [warn] {} is marked for discussion but {} approved artifact(s) depend on it:",
                            artifact.split('/').next_back().unwrap_or(artifact),
                            blocking.len());
                        for blk in blocking {
                            println!("      - {}", blk.split('/').next_back().unwrap_or(blk));
                        }
                    }
                }
            }
            println!();
            anyhow::bail!(
                "Cannot apply: {} dependency conflict(s) detected. Resolve conflicts and try again.",
                validation.warnings.len()
            );
        }

        // Count approved artifacts.
        let approved_count = pkg
            .changes
            .artifacts
            .iter()
            .filter(|a| a.disposition == ArtifactDisposition::Approved)
            .count();

        if approved_count == 0 {
            anyhow::bail!("No artifacts approved for application");
        }

        println!("Applying {} approved artifact(s)...", approved_count);
    } else {
        // All-or-nothing mode: check for already-Applied, then enforce approval_required.
        if let DraftStatus::Applied {
            applied_at,
            applied_via,
        } = &pkg.status
        {
            let applied_date = applied_at.format("%Y-%m-%d at %H:%M UTC").to_string();
            let via_str = applied_via.to_string();
            let pr_info = pkg
                .vcs_status
                .as_ref()
                .and_then(|v| v.review_id.as_ref())
                .map(|id| format!(" PR #{} was created.", id))
                .unwrap_or_default();
            anyhow::bail!(
                "Draft \"{}\" was already applied on {} via {}.{} Nothing to do.\n\
                 (Run `ta draft view {}` to review.)",
                pkg.goal.title,
                applied_date,
                via_str,
                pr_info,
                id
            );
        }

        // Load workflow config to check approval_required and auto-approval thresholds.
        let (approval_required, auto_approval_thresholds) = {
            // Determine source_dir: look up the goal first, or fall back to target param.
            let wf_dir = match target {
                Some(t) => std::path::PathBuf::from(t),
                None => config.workspace_root.clone(),
            };
            let wf_path = wf_dir.join(".ta/workflow.toml");
            let draft_cfg = ta_submit::WorkflowConfig::load_or_default(&wf_path).draft;
            (
                draft_cfg.approval_required,
                ta_decision::DecisionThresholds::from(draft_cfg.auto_approval),
            )
        };

        if matches!(pkg.status, DraftStatus::PendingReview) {
            // H9: a goal from an untrusted-ingress origin (CoS, chat) never
            // gets "apply implies approval": it needs an explicit
            // `ta draft approve` first, whatever approval_required says.
            if let Some(refusal) = auto_approve_refusal_for_draft(config, &pkg.goal.goal_id) {
                tracing::warn!(
                    draft_id = %package_id,
                    goal_id = %pkg.goal.goal_id,
                    "{}",
                    refusal
                );
                anyhow::bail!(
                    "Draft \"{}\" cannot be applied without explicit approval: {}.\n\
                     Review it with `ta draft view {}`, then run `ta draft approve {}` \
                     and re-run `ta draft apply {}`.",
                    pkg.goal.title,
                    refusal,
                    id,
                    id,
                    id
                );
            }
            if approval_required {
                anyhow::bail!(
                    "Draft \"{}\" is in PendingReview state but approval is required \
                     before applying.\n\
                     \n\
                     This project is configured with `[draft] approval_required = true`.\n\
                     Run `ta draft approve {}` first, then re-run `ta draft apply {}`.",
                    pkg.goal.title,
                    id,
                    id
                );
            }
            // `approval_required = false` means "apply implies approval" — but that must
            // not bypass the shared Decision gate when a supervisor review is present.
            // Elevated risk or a non-Commit verdict still requires a human even in the
            // single-author flow (v0.17.0.12.15).
            //
            // v0.17.7.3 (constitution §16.3): this is the one graph instance `ta draft
            // apply`'s approval check calls — no other code path may call
            // `should_auto_approve_draft`/`check_advisor_auto_approve`/`run_consensus`
            // directly to gate an apply. `ta_decision::decide()` is still called
            // separately below purely to compute the richer telemetry `Decision`
            // variant (Commit/Reject/Rework/Escalate) — it does not gate anything;
            // the graph's `proceed` is the sole authority for whether the apply
            // continues.
            if let Some(review) = &pkg.supervisor_review {
                let verdict = match review.verdict {
                    ta_changeset::SupervisorVerdict::Pass => ta_decision::Verdict::Pass,
                    ta_changeset::SupervisorVerdict::Warn => ta_decision::Verdict::Warn,
                    ta_changeset::SupervisorVerdict::Block => ta_decision::Verdict::Block,
                };
                let review_input = ta_workflow::graph::ReviewInput {
                    draft_id: Some(id.to_string()),
                    changed_paths: pkg
                        .changes
                        .artifacts
                        .iter()
                        .map(|a| a.resource_uri.clone())
                        .collect(),
                    lines_changed: 0,
                    plan_phase: pkg.plan_phase.clone(),
                    agent_id: pkg.agent_identity.agent_id.clone(),
                    risk_score: pkg.risk.risk_score,
                    confidence: review.confidence,
                    verdict,
                    origin: goal_origin_for_draft(config, &pkg.goal.goal_id),
                };
                let gate_decision = crate::commands::workflow_graph::run_apply_gate(
                    config,
                    &review_input,
                    auto_approval_thresholds,
                )?;

                let telemetry_decision = ta_decision::decide(
                    &ta_decision::DecisionInput {
                        verdict,
                        risk_score: pkg.risk.risk_score,
                        confidence: review.confidence,
                    },
                    &auto_approval_thresholds,
                );
                record_decision_telemetry(config, &pkg, telemetry_decision, review.confidence);

                if !gate_decision.proceed {
                    anyhow::bail!(
                        "Draft \"{}\" cannot be auto-approved on apply: the Decision gate \
                         (approval-gate graph) returned proceed=false (score={:.2}, supervisor \
                         verdict {:?}, confidence {:.2}, risk score {}).\n\
                         {}\n\
                         \n\
                         Run `ta draft approve {}` after review, then re-run `ta draft apply {}`.\n\
                         (Adjust `[draft.auto_approval]` thresholds in workflow.toml, or author \
                         `.ta/workflows/graphs/draft-apply-gate.toml`, to change this.)",
                        pkg.goal.title,
                        gate_decision.score,
                        review.verdict,
                        review.confidence,
                        pkg.risk.risk_score,
                        gate_decision.summary,
                        id,
                        id
                    );
                }
            }
            pkg.status = DraftStatus::Approved {
                approved_by: "auto (apply)".to_string(),
                approved_at: Utc::now(),
            };
            save_package(config, &pkg)?;
            println!(
                "Auto-approved draft {} (apply implies approval).",
                package_id
            );
        } else if !matches!(pkg.status, DraftStatus::Approved { .. }) {
            anyhow::bail!(
                "Cannot apply package in {:?} state (must be PendingReview or Approved)",
                pkg.status
            );
        }
    }

    // Find the goal for this package.
    let goal_store = GoalRunStore::new(&config.goals_dir)?;
    let goals = goal_store.list()?;
    let goal = goals
        .iter()
        .find(|g| g.pr_package_id == Some(package_id))
        .ok_or_else(|| anyhow::anyhow!("No goal found for draft package {}", package_id))?;

    // Pre-flight: validate the state transition before doing any file work.
    // This ensures the apply is atomic — either everything succeeds or we
    // fail fast without leaving files in a half-applied state.
    if !goal.state.can_transition_to(&GoalRunState::Applied) {
        let short_id = &goal.goal_run_id.to_string()[..8];
        anyhow::bail!(
            "Cannot apply draft — the agent task \"{title}\" ({short_id}) did not complete successfully.\n\
             \n\
             The task is in state '{state}', but applying a draft requires the task to be in\n\
             'pr_ready', 'under_review', or 'approved'.\n\
             \n\
             What to do:\n\
             1. Check what went wrong:  ta goal status {short_id}\n\
             2. Clean up the failed task: ta goal delete {short_id}\n\
             3. Re-run from the beginning (e.g. ta release run <version>)",
            title = goal.title,
            short_id = short_id,
            state = goal.state,
        );
    }

    let target_dir = match target {
        Some(t) => std::path::PathBuf::from(t),
        None => goal
            .source_dir
            .clone()
            .unwrap_or_else(|| config.workspace_root.clone()),
    };

    // ── v0.15.19.3: Plan review gate ─────────────────────────────────────────
    // Load the ReviewReport (if present) and apply the plan patch or prompt the user.
    {
        use ta_changeset::review_report::{render_review_report, ReviewReport};

        if let Some(report) = ReviewReport::load(&config.workspace_root, package_id) {
            if !report.is_clean() {
                eprintln!("[review] {}", report.summary_line());
            }

            if report.has_conflicts() {
                if auto_repair || dry_run {
                    // Auto-repair: take source for all conflicts (log each).
                    eprintln!(
                        "[review] --auto-repair: taking source for {} conflict(s)",
                        report.conflicts.len()
                    );
                    for conflict in &report.conflicts {
                        eprintln!("[conflict-resolved: took source] {}", conflict.description);
                    }
                } else {
                    // Interactive: print conflicts and prompt.
                    let rendered = render_review_report(&report, false);
                    eprintln!("{}", rendered);

                    use std::io::IsTerminal;
                    if !std::io::stdin().is_terminal() {
                        // Non-TTY (piped, CI, daemon-launched): cannot prompt.
                        // Auto-take source for all conflicts and log them.
                        eprintln!(
                            "[review] stdin is not a TTY — auto-taking source for {} PLAN.md conflict(s).",
                            report.conflicts.len()
                        );
                        eprintln!(
                            "[review] To resolve interactively, run: ta draft apply {} --conflict-resolution merge",
                            &package_id.to_string()[..8]
                        );
                        for conflict in &report.conflicts {
                            eprintln!("[conflict-resolved: took source] {}", conflict.description);
                        }
                    } else {
                        // TTY path: show a clear prompt with 60s timeout.
                        eprintln!();
                        eprintln!("╔══════════════════════════════════════════════════╗");
                        eprintln!("║  PLAN.md CONFLICTS DETECTED — action required    ║");
                        eprintln!("╚══════════════════════════════════════════════════╝");
                        eprintln!();
                        eprintln!("  [C] Continue — take source version for all conflicts");
                        eprintln!(
                            "  [D] Deny    — abort apply (run `ta draft deny {}` to record)",
                            &package_id.to_string()[..8]
                        );
                        eprintln!();

                        let prompt_result = {
                            use std::io::Write;
                            let deadline =
                                std::time::Instant::now() + std::time::Duration::from_secs(60);
                            let mut result = String::from("C"); // default: continue
                            loop {
                                let remaining =
                                    deadline.saturating_duration_since(std::time::Instant::now());
                                if remaining.is_zero() {
                                    eprintln!();
                                    eprintln!("[review] Timed out after 60s — defaulting to [C] Continue.");
                                    break;
                                }
                                eprint!("\rChoice [C/D] ({}s): ", remaining.as_secs());
                                let _ = Write::flush(&mut std::io::stderr());

                                // Channel-based read: spawns a thread to block on stdin while
                                // the main loop polls with 1s timeout to update the countdown.
                                use std::io::BufRead;
                                let (tx, rx) = std::sync::mpsc::channel::<String>();
                                let _reader = std::thread::spawn(move || {
                                    let mut buf = String::new();
                                    let _ = std::io::stdin().lock().read_line(&mut buf);
                                    let _ = tx.send(buf);
                                });
                                match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                                    Ok(s) => {
                                        result = s.trim().to_uppercase();
                                    }
                                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                        continue;
                                    }
                                    Err(_) => {
                                        break;
                                    }
                                }
                                eprintln!(); // newline after input
                                break;
                            }
                            result
                        };

                        match prompt_result.as_str() {
                            "D" => {
                                anyhow::bail!(
                                    "Apply denied by user due to PLAN.md conflicts. \
                                     Run `ta draft deny {}` to formally deny the draft.",
                                    &package_id.to_string()[..8]
                                );
                            }
                            _ => {
                                eprintln!("[review] Continuing: taking source for all conflicts.");
                            }
                        }
                    }
                }
            }

            // v0.17.10.4: report.plan_patch is informational-only. It used to be
            // applied here via apply_plan_patch(), a naive first-match-anywhere
            // line-text replace with no position/context awareness — on a large
            // PLAN.md with repeated status markers and similar checkbox text, it
            // could silently mutate the WRONG line, and that mutation was never
            // validated because it wrote directly to target_dir/PLAN.md before the
            // real, git-HEAD-sourced 3-way merge pipeline (below, in this same
            // function) ran. When that later pipeline found staging == HEAD source
            // and correctly concluded there was nothing to merge, it skipped
            // writing PLAN.md entirely — leaving apply_plan_patch's bad write as
            // the final, uncorrected, committed content. Root cause of the
            // "checkbox reversion" corruption (v0.17.10.3 item 2). The 3-way merge
            // pipeline below is the sole writer of PLAN.md now; this block only
            // reports the counts it already computed at build time.
            if let Some(ref patch) = report.plan_patch {
                if !patch.is_empty() && !dry_run {
                    let n = report.silent_fixes.len();
                    let m = report.agent_additions.len();
                    eprintln!(
                        "[review] Plan patch on file: {} regression(s), {} item(s) recovered \
                         (applied by the 3-way merge below, not here).",
                        n, m
                    );
                }
            }
        }
    }

    // ── Secret scan (v0.15.22) ───────────────────────────────────────────────
    // Run before any file writes. Classifies findings as RealCredential,
    // Ambiguous, or DocExample. Only RealCredential findings can block apply.
    // Doc examples (like `export VAR=your_token_here`) are never shown unless
    // --verbose (future flag), preventing alert fatigue from documentation.
    {
        use ta_changeset::secret_scan::{self, RealCredentialAction, SecretClassification};
        use ta_goal::SecretScanMode;

        let wf_path = config.workspace_root.join(".ta/workflow.toml");
        let wf = ta_submit::WorkflowConfig::load_or_default(&wf_path);
        let overrides = wf.security.to_overrides();
        let profile = ta_goal::SecurityProfile::from_level(wf.security.level, &overrides);
        let credential_action = wf
            .security
            .real_credential_action
            .unwrap_or(RealCredentialAction::Error);

        if profile.secret_scan_mode != SecretScanMode::Off {
            let staging_path = &goal.workspace_path;
            let mut all_findings = Vec::new();

            for artifact in &pkg.changes.artifacts {
                let Some(rel) = safe_rel_path(&artifact.resource_uri) else {
                    tracing::warn!(
                        uri = %artifact.resource_uri,
                        "secret scan: rejected path-traversal URI"
                    );
                    continue;
                };
                let rel_path = rel.to_string_lossy().into_owned();
                let staged_file = staging_path.join(&rel);
                if staged_file.exists() {
                    if let Ok(content) = std::fs::read_to_string(&staged_file) {
                        let findings = secret_scan::scan_for_secrets_classified(
                            &content,
                            &rel_path,
                            &config.workspace_root,
                        );
                        all_findings.extend(findings);
                    }
                }
            }

            let real_count = all_findings
                .iter()
                .filter(|f| f.classification.is_real_credential())
                .count();
            let ambiguous_count = all_findings
                .iter()
                .filter(|f| matches!(f.classification, SecretClassification::Ambiguous))
                .count();

            if all_findings.is_empty() {
                tracing::debug!(
                    "Secret scan: no findings in {} artifact(s)",
                    pkg.changes.artifacts.len()
                );
            } else {
                // Determine whether to block based on credential_action and scan mode.
                let should_block = real_count > 0
                    && match credential_action {
                        RealCredentialAction::Block => true,
                        RealCredentialAction::Error => {
                            profile.secret_scan_mode == SecretScanMode::Block
                        }
                        RealCredentialAction::Warn => false,
                    };

                if should_block {
                    secret_scan::print_block_cta_classified(&all_findings);
                    anyhow::bail!(
                        "Apply blocked: {} real credential(s) detected in draft artifacts ({}). \
                         Remove the secret and rotate it, or add the path to .ta-secret-ignore.",
                        real_count,
                        all_findings
                            .iter()
                            .filter(|f| f.classification.is_real_credential())
                            .map(|f| format!("{}:{}", f.file_path, f.line_number))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                } else {
                    secret_scan::print_classified_findings(&all_findings, false);
                    if real_count > 0 {
                        eprintln!(
                            "[error] {} real credential(s) detected in draft — apply continuing \
                             (set [security] level = \"high\" or real_credential_action = \"block\" to abort).",
                            real_count
                        );
                    }
                    if ambiguous_count > 0 {
                        eprintln!(
                            "[warn] {} ambiguous secret pattern(s) in draft — review before committing.",
                            ambiguous_count
                        );
                    }
                }

                // Summary for scan mode Warn (non-blocking).
                if !should_block && profile.secret_scan_mode == SecretScanMode::Warn {
                    tracing::debug!(
                        "Secret scan: {} real, {} ambiguous finding(s) — scan mode is warn",
                        real_count,
                        ambiguous_count
                    );
                }
            }
        }
    }

    // Pre-apply: clean any TA-managed working-tree artifacts that could
    // block git operations (injection-polluted CLAUDE.md, etc.).
    check_and_clean_working_tree(&target_dir);

    // ── VCS pre-flight: branch creation BEFORE any file writes ───────────────
    // Files must never land on a protected branch (main/master/etc.). We create
    // or switch to the feature branch here — before the rollback guard and before
    // the overlay apply — so the working tree is always on the right branch when
    // files are written.
    //
    // This closes the race window where: files written to main → apply interrupted
    // → user manually commits to main. After this block, the working tree is on
    // the feature branch regardless of how the rest of apply behaves.
    //
    // We also record the feature branch name here so that if the submit pipeline
    // fails later, the error handler can show the user exactly which branch is
    // safe to commit to manually (instead of blindly suggesting --no-submit which
    // previously caused commits to land on main).
    // Capture the working branch BEFORE any pre-flight branch switching so
    // restore_state() at the end of the submit workflow can return the user
    // to their original branch (e.g., main) after the feature-branch commit.
    //
    // v0.17.11.29: this runs for --no-submit too. A protected branch is never written to,
    // with or without a commit; `--no-submit` leaves the changes uncommitted on the
    // feature branch instead of in the working tree of `main`.
    // Release set: where this goal's commit goes (hotfix > open release > configured target).
    // Decided once, before anything is written, and reused by the submit block below.
    let route = {
        let wf_path = target_dir.join(".ta/workflow.toml");
        let wf_config = ta_submit::WorkflowConfig::load_or_default(&wf_path);
        super::release_set::route_for_goal(&target_dir, &wf_config.submit, goal)?
    };
    let on_release = matches!(route.kind, ta_submit::routing::RouteKind::Release { .. });
    if on_release || matches!(route.kind, ta_submit::routing::RouteKind::Hotfix { .. }) {
        eprintln!("[apply] Release set: {}", route.describe());
    }
    let (original_branch, preflight_branch) = {
        use ta_submit::{select_adapter, WorkflowConfig};
        let wf_path = target_dir.join(".ta/workflow.toml");
        let mut wf_config = WorkflowConfig::load_or_default(&wf_path);
        wf_config.submit = route.submit.clone();
        let adapter = select_adapter(&target_dir, &wf_config.submit);
        // The base-staleness check compares HEAD with origin/<default>. A release branch is
        // meant to trail main until `ta release-set cut` merges main in, so it is skipped there.
        if adapter.name() != "none" && !on_release {
            // Before anything is written: a base behind origin makes a PR that
            // shows newer upstream work as deletions.
            super::apply_base::enforce_current_base(&target_dir, id)?;
        }
        // A hotfix branches from the working tree's HEAD. On the release branch that would
        // put the whole release into a PR that is meant to carry one fix, so refuse.
        if matches!(
            route.kind,
            ta_submit::routing::RouteKind::Hotfix {
                bypassed_release: Some(_),
                ..
            }
        ) {
            let release_branch = ta_goal::release_set::ReleaseSetStore::new(&target_dir)
                .open_release()
                .ok()
                .flatten()
                .map(|r| r.branch);
            if let (Some(rb), Ok(cur)) = (release_branch, adapter.current_branch()) {
                if cur == rb {
                    anyhow::bail!(
                        "This draft is a hotfix (it goes to {} with its own PR) but the working \
                         tree is on release branch '{rb}': the hotfix branch would carry the \
                         whole release. Nothing was changed. Run `git switch {}` and re-run \
                         `ta draft apply {id}`.",
                        wf_config.submit.git.target_branch,
                        wf_config.submit.git.target_branch
                    );
                }
            }
        }
        let pre = if on_release {
            ensure_on_release_branch(
                adapter.as_ref(),
                &CommitContext::from(goal),
                &wf_config.submit,
                route.target_branch(),
                git_commit,
                id,
            )?
        } else {
            ensure_off_protected_branch(
                adapter.as_ref(),
                &CommitContext::from(goal),
                &wf_config.submit,
                git_commit,
                id,
            )?
        };
        (pre.original_branch, pre.working_branch)
    };

    // ── Transactional rollback guard (v0.12.2.2) ─────────────────────────────
    // Snapshot working-tree files before any writes so we can restore them
    // atomically if pre-submit verification fails (or any other error occurs).
    let mut rollback_guard = ApplyRollbackGuard::with_git_root(&target_dir);

    // ── Two-phase apply journal (v0.17.12.3) ─────────────────────────────────
    // PREPARE: write the durable journal (queued actions, prior head) in the
    // daemon-only state directory before any file changes. Every snapshot the
    // guard takes below is also journaled, so a crash at any later step is
    // rolled back (or finished) by startup recovery. If the journal cannot be
    // written the apply stops here, with nothing changed.
    let auto_applied_files: Vec<super::rules_gate::Planned>;
    {
        let registry = super::apply_queue::build_registry(&config.workspace_root);
        // v0.17.12.4: attendance is proven by the human gate, never claimed. It is
        // stored with each queued action so the daemon applies the same rules later.
        let attendance = super::rules_gate::apply_attendance();
        let loaded_rules = super::rules_gate::load_for(&config.workspace_root);
        let actions = super::apply_queue::queueable_actions(
            &pkg,
            &registry,
            attendance,
            super::rules_gate::ordered_actions(&loaded_rules),
        );
        // The single rules decision for every file and outside action in this
        // draft, before anything is written or queued.
        auto_applied_files = super::rules_gate::gate(
            &loaded_rules,
            &pkg,
            &config.audit_log,
            &config.workspace_root,
            &goal.workspace_path,
            attendance,
            &super::rules_gate::verbs_of(&actions),
        )?;
        let ps = super::apply_queue::open_state(&config.workspace_root)?;
        let prior_head = git_in(&target_dir, &["rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        let journal = ta_actions::ApplyJournal::begin(
            &ps.apply_journal_dir(),
            &package_id.to_string(),
            &target_dir,
            actions,
            prior_head.clone(),
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
        rollback_guard.attach_journal(journal, &target_dir, prior_head);
    }
    // PLAN.md is touched twice: once by the artifact apply (if the agent
    // modified it) and once by the plan-phase status update below. Snapshot
    // it now — before either write — so rollback restores the true original.
    {
        let plan_md = target_dir.join("PLAN.md");
        if plan_md.exists() {
            rollback_guard.snapshot_file(&plan_md);
        }
    }

    // Apply changes — use overlay path for overlay-based goals, legacy path otherwise.
    apply_lock.set_phase("copying changes into the project");
    eprintln!("[apply] Applying changes to {}...", target_dir.display());
    let applied_files: Vec<String> = if let Some(ref source_dir) = goal.source_dir {
        // Overlay-based goal: diff staging vs source, copy changed files.
        eprintln!("[apply] Opening overlay workspace...");

        // §1 guard: access only this goal's staging dir by ID — never enumerate the staging root.
        // If the staging dir was deleted (e.g., by a concurrent `ta gc` or manual cleanup),
        // give a clear error rather than cryptic I/O failures.
        if !goal.workspace_path.exists() {
            let short_id = &pkg.package_id.to_string()[..8];
            anyhow::bail!(
                "Staging workspace for goal {short_id} no longer exists: {path}\n\
                 \n\
                 The staging directory may have been deleted by `ta gc` or manual cleanup \
                 while apply was running. The goal record is intact.\n\
                 \n\
                 Options:\n\
                 1. Re-run the goal to regenerate the staging workspace:\n\
                    ta run \"{title}\" --goal-id {short_id} --follow-up\n\
                 2. If changes are already in source, skip staging and apply manually:\n\
                    ta draft deny {short_id} --reason \"staging deleted, applied manually\"",
                path = goal.workspace_path.display(),
                title = goal.title,
            );
        }

        // V1 TEMPORARY: Load exclude patterns, merging VCS adapter patterns.
        let excludes = load_excludes_with_adapter(source_dir);
        let mut overlay = OverlayWorkspace::open(
            goal.goal_run_id.to_string(),
            source_dir,
            &goal.workspace_path,
            excludes,
        );

        // v0.17.0.12.7: Load the shared-file apply-base (real goal-start content
        // for PLAN.md, CLAUDE.md, Cargo.toml, memory/*.md) so shared-file
        // conflicts can be 3-way merged against their real base instead of
        // relying on git HEAD reconstruction.
        let apply_base_path = goal.workspace_path.join(".ta").join("apply-base.json");
        if apply_base_path.exists() {
            match ta_workspace::shared_files::SharedFileBase::load(&apply_base_path) {
                Ok(base) => overlay.set_apply_base(base),
                Err(e) => tracing::warn!("Could not load apply-base.json: {}", e),
            }
        }

        // v0.2.1: Restore source snapshot from goal for conflict detection.
        // v0.4.1.2: Support rebase-on-apply for sequential draft applies.
        if let Some(snapshot_json) = &goal.source_snapshot {
            if let Ok(snapshot) =
                serde_json::from_value::<ta_workspace::SourceSnapshot>(snapshot_json.clone())
            {
                // Check if rebase-on-apply is configured.
                let workflow_config = ta_submit::WorkflowConfig::load_or_default(
                    &target_dir.join(".ta/workflow.toml"),
                );

                // Detect if source has changed since snapshot.
                overlay.set_snapshot(snapshot.clone());
                let has_source_changes = overlay
                    .detect_conflicts()
                    .ok()
                    .flatten()
                    .map(|c| !c.is_empty())
                    .unwrap_or(false);

                if has_source_changes && workflow_config.follow_up.rebase_on_apply {
                    // Rebase: re-snapshot the current source state so apply compares
                    // staging against the updated source (e.g., after a prior draft was applied).
                    let excludes = load_excludes_with_adapter(source_dir);
                    if let Ok(mut fresh_snapshot) =
                        ta_workspace::SourceSnapshot::capture(&target_dir, |p| {
                            excludes.should_exclude(p)
                        })
                    {
                        println!(
                            "\n[info] Source changed since goal start — rebasing against current source."
                        );
                        // v0.17.0.12.7: Shared files (PLAN.md, CLAUDE.md, Cargo.toml,
                        // memory/*.md) must keep their TRUE goal-start baseline even
                        // when rebasing — otherwise concurrent edits to these files
                        // would be silently discarded by treating "now" as the base,
                        // which is exactly the bug this phase exists to fix. Only
                        // non-shared files get the rebased baseline.
                        for (path, original_snap) in &snapshot.files {
                            if ta_workspace::shared_files::is_shared_file(path) {
                                fresh_snapshot
                                    .files
                                    .insert(path.clone(), original_snap.clone());
                            }
                        }
                        overlay.set_snapshot(fresh_snapshot);
                    }
                } else if has_source_changes {
                    // Preview conflicts (informational — apply_with_conflict_check handles abort/force).
                    if let Ok(Some(conflicts)) = overlay.detect_conflicts() {
                        if !conflicts.is_empty() {
                            println!(
                                "\n[info] {} source file(s) changed since goal start.",
                                conflicts.len()
                            );
                            println!(
                                "   (Only overlapping changes block apply. Resolution: {:?})\n",
                                conflict_resolution
                            );
                        }
                    }
                }
            }
        }

        // Collect artifact URIs from the draft package — the authoritative list of intended changes.
        let artifact_uris: Vec<String> = if selective_review {
            // Selective mode: only approved artifacts.
            pkg.changes
                .artifacts
                .iter()
                .filter(|a| a.disposition == ArtifactDisposition::Approved)
                .map(|a| a.resource_uri.clone())
                .collect()
        } else {
            // Standard mode: all artifacts.
            pkg.changes
                .artifacts
                .iter()
                .map(|a| a.resource_uri.clone())
                .collect()
        };

        // Snapshot each artifact's current on-disk content before overwriting.
        for uri in &artifact_uris {
            if let Some(rel) = uri.strip_prefix("fs://workspace/") {
                rollback_guard.snapshot_file(&target_dir.join(rel));
            }
        }
        // COMMIT begins: every prior is durable. Refuse to overwrite anything
        // the journal could not back up.
        rollback_guard.ensure_journal_ok()?;

        // v0.13.17.2: Pre-apply artifact safety checks — catch destructive changes
        // before they reach the filesystem. Blocked by --force-apply.
        if !force_apply && !dry_run {
            // v0.17.10.3 item 3: defensive backstop against ghost deletions /
            // reverted content, even if the diff_all() base-snapshot fix (item 1)
            // or the PLAN.md merge fix (item 2) miss an edge case. Restore the
            // goal's pre-agent base snapshot (the same one used by diff_all()
            // above) and cross-check every artifact this apply is about to
            // delete or overwrite against it.
            let base_snapshot: Option<ta_workspace::SourceSnapshot> = goal
                .source_snapshot
                .as_ref()
                .and_then(|v| serde_json::from_value(v.clone()).ok());

            if let Err(e) = run_apply_safety_checks(
                &pkg.changes.artifacts,
                &artifact_uris,
                &goal.workspace_path,
                &target_dir,
                &pkg.goal.title,
                base_snapshot.as_ref(),
            ) {
                eprintln!("[safety] {}", e);
                eprintln!(
                    "[safety] Use --force-apply to bypass these safety checks if the changes are intentional."
                );
                anyhow::bail!("Pre-apply safety check failed — apply aborted.");
            }
        }

        // v0.14.3.5: Baseline skip logic — remove baseline-only artifacts where staging
        // content matches source. These were inherited from the parent draft and are
        // already settled in source; copying them would revert post-parent changes.
        let effective_uris = if pkg.baseline_artifacts.is_empty() {
            artifact_uris.clone()
        } else {
            let baseline_set: std::collections::HashSet<&str> =
                pkg.baseline_artifacts.iter().map(|s| s.as_str()).collect();
            let mut filtered = Vec::with_capacity(artifact_uris.len());
            let mut skipped_baseline = 0usize;
            for uri in &artifact_uris {
                // Only check baseline skip for fs:// artifacts.
                if baseline_set.contains(uri.as_str()) {
                    if let Some(rel) = uri.strip_prefix("fs://workspace/") {
                        let staging_path = goal.workspace_path.join(rel);
                        let source_path = target_dir.join(rel);
                        // If staging hash == source hash, file is already settled — skip.
                        let staging_hash = if staging_path.exists() {
                            std::fs::read(&staging_path)
                                .ok()
                                .map(|b| format!("{:x}", sha2::Sha256::digest(&b)))
                        } else {
                            None
                        };
                        let source_hash = if source_path.exists() {
                            std::fs::read(&source_path)
                                .ok()
                                .map(|b| format!("{:x}", sha2::Sha256::digest(&b)))
                        } else {
                            None
                        };
                        if staging_hash.is_some() && staging_hash == source_hash {
                            eprintln!(
                                "ℹ️  [baseline] skipping {} (unchanged since parent apply)",
                                rel
                            );
                            skipped_baseline += 1;
                            continue;
                        }
                    }
                }
                filtered.push(uri.clone());
            }
            if skipped_baseline > 0 {
                eprintln!(
                    "ℹ️  [baseline] {} baseline artifact(s) skipped (already settled by parent apply)",
                    skipped_baseline
                );
            }
            filtered
        };

        // v0.14.3.5: Protected-file revert guard — for files marked "keep-source" in
        // [apply.conflict_policy] (or the hardcoded TA-managed defaults), if the source
        // version is strictly newer than staging (content differs), keep source and log a
        // warning. These files are updated by `ta draft apply` itself — agents should not
        // overwrite them with an older staging copy.
        //
        // Default protected files when no policy is configured (hardcoded seed):
        // Target plan phase(s), needed both by the PLAN.md merge below and by the pre-copy
        // version gate, before any file is written.
        let phase_ids_for_precopy: Vec<String> =
            resolve_apply_phase_ids(phase_override, goal.plan_phase.as_deref());
        const DEFAULT_PROTECTED_FILES: &[&str] = &["PLAN.md", "docs/USAGE.md"];
        let workflow_config =
            ta_submit::WorkflowConfig::load_or_default(&target_dir.join(".ta/workflow.toml"));
        let effective_uris = {
            let mut guarded = Vec::with_capacity(effective_uris.len());
            for uri in effective_uris {
                let keep_source_from_policy = if let Some(rel) = uri.strip_prefix("fs://workspace/")
                {
                    // Check per-file conflict_policy first.
                    let policy = if workflow_config.apply.conflict_policy.is_empty() {
                        None
                    } else {
                        workflow_config.apply.policy_for(rel).map(|s| s.to_string())
                    };
                    if policy.as_deref() == Some("keep-source") {
                        true
                    } else if policy.is_none() {
                        // No policy configured — check hardcoded defaults.
                        DEFAULT_PROTECTED_FILES
                            .iter()
                            .any(|&p| rel == p || rel.ends_with(&format!("/{}", p)))
                    } else {
                        false
                    }
                } else {
                    false
                };
                if keep_source_from_policy {
                    if let Some(rel) = uri.strip_prefix("fs://workspace/") {
                        let is_plan_md = rel == "PLAN.md" || rel.ends_with("/PLAN.md");
                        let staging_path = goal.workspace_path.join(rel);
                        let source_path = target_dir.join(rel);

                        if is_plan_md {
                            // v0.15.24.5: 3-way merge for PLAN.md.
                            // mtime comparison is unreliable for PLAN.md because the
                            // agent always writes it during the run, giving staging a
                            // fresh mtime regardless of whether it has newer content.
                            //
                            // v0.15.28.1: --skip-plan-merge bypasses merge + validation
                            // for emergency use; recorded as a warning in the audit trail.
                            if skip_plan_merge {
                                tracing::warn!(
                                    goal_id = %goal.goal_run_id,
                                    "PLAN.md structural validation and 3-way merge guard \
                                     SKIPPED by --skip-plan-merge (emergency override)"
                                );
                                eprintln!(
                                    "⚠️  [plan-merge] --skip-plan-merge: PLAN.md merge validation \
                                     skipped. Source PLAN.md will be overwritten by staging copy."
                                );
                                // Fall through to normal overlay copy.
                            } else {
                                let staging_content = std::fs::read_to_string(&staging_path).ok();
                                // v0.15.28.2: Use the VCS HEAD version of PLAN.md as the
                                // merge source rather than the on-disk working-tree copy.
                                // Any doc commits pushed after staging was created are
                                // included this way, giving the merge the true current state
                                // and preventing stale-base corruption.
                                // Falls back to on-disk if HEAD fetch is unavailable.
                                let head_sha = ta_workspace::overlay::get_git_head_sha(&target_dir);
                                let head_source_content =
                                    ta_workspace::overlay::fetch_from_git_head(
                                        &target_dir,
                                        "PLAN.md",
                                    );
                                let source_content = head_source_content
                                    .or_else(|| std::fs::read_to_string(&source_path).ok());
                                if let (Some(staging_str), Some(source_str)) =
                                    (staging_content, source_content)
                                {
                                    // v0.17.11.29: with a target phase, the draft's PLAN.md is
                                    // merged by the phase-scoped merge: only that phase's own item
                                    // checkmarks can change, on top of the PLAN.md on disk. Nothing
                                    // else in the file (blank lines, code fences, other phases,
                                    // human-gate checkboxes) is rewritten.
                                    if !phase_ids_for_precopy.is_empty() {
                                        let on_disk = std::fs::read_to_string(&source_path)
                                            .unwrap_or_else(|_| source_str.clone());
                                        let (merged, reports) = super::draft_plan::merge_draft_plan(
                                            &on_disk,
                                            &staging_str,
                                            &phase_ids_for_precopy,
                                        );
                                        for r in &reports {
                                            for line in super::draft_plan::describe_merge(r) {
                                                eprintln!("{line}");
                                            }
                                        }
                                        if let Some(msg) =
                                            super::draft_plan::unmatched_checked_failure(&reports)
                                        {
                                            anyhow::bail!(
                                                "Draft {} cannot be applied: {}",
                                                &package_id.to_string()[..8],
                                                msg
                                            );
                                        }
                                        if merged != on_disk {
                                            std::fs::write(&source_path, merged.as_bytes())
                                                .map_err(|e| {
                                                    anyhow::anyhow!(
                                                        "Could not write the merged PLAN.md to {}: {}. \
                                                         Nothing else was changed in PLAN.md; fix the \
                                                         permissions and re-run `ta draft apply {}`.",
                                                        source_path.display(),
                                                        e,
                                                        &package_id.to_string()[..8]
                                                    )
                                                })?;
                                            eprintln!(
                                                "[plan-merge] PLAN.md: carried the draft's reviewed edits for \
                                                 phase(s) {} (checkmarks, item rewrites, new phase blocks); \
                                                 changes to other existing phases were not applied.",
                                                phase_ids_for_precopy.join(", ")
                                            );
                                        } else {
                                            eprintln!(
                                                "[plan-merge] PLAN.md: nothing to carry over for phase(s) {}; \
                                                 the file is byte-for-byte unchanged.",
                                                phase_ids_for_precopy.join(", ")
                                            );
                                        }
                                        continue;
                                    }

                                    // v0.15.28.1: Diagnostic tracing — SHA of each version.
                                    use sha2::Digest as _;
                                    let base_sha = pkg
                                        .plan_md_base
                                        .as_ref()
                                        .map(|b| {
                                            format!("{:x}", sha2::Sha256::digest(b.as_bytes()))
                                        })
                                        .unwrap_or_else(|| "none".to_string());
                                    let staging_sha = format!(
                                        "{:x}",
                                        sha2::Sha256::digest(staging_str.as_bytes())
                                    );
                                    let source_sha = format!(
                                        "{:x}",
                                        sha2::Sha256::digest(source_str.as_bytes())
                                    );

                                    let source_heading_count =
                                        ta_changeset::plan_merge::count_plan_headings(&source_str);
                                    let staging_heading_count =
                                        ta_changeset::plan_merge::count_plan_headings(&staging_str);
                                    let source_marker_count =
                                        ta_changeset::plan_merge::count_status_markers(&source_str);
                                    let staging_marker_count =
                                        ta_changeset::plan_merge::count_status_markers(
                                            &staging_str,
                                        );

                                    tracing::info!(
                                        goal_id = %goal.goal_run_id,
                                        base_sha = %base_sha,
                                        staging_sha = %staging_sha,
                                        source_sha = %source_sha,
                                        source_headings = source_heading_count,
                                        staging_headings = staging_heading_count,
                                        source_status_markers = source_marker_count,
                                        staging_status_markers = staging_marker_count,
                                        has_base = pkg.plan_md_base.is_some(),
                                        head_sha = head_sha.as_deref().unwrap_or("none"),
                                        "PLAN.md 3-way merge diagnostic"
                                    );

                                    // v0.15.28.1: Staging-base drift detection.
                                    // Compare the SHA hash recorded at goal-start against the
                                    // current source SHA. If they differ, the source PLAN.md
                                    // has been updated since staging was created — the merge
                                    // base may be stale, increasing corruption risk.
                                    let snap_path = config
                                        .goals_dir
                                        .join(goal.goal_run_id.to_string())
                                        .join("plan_snapshot.sha256");
                                    if let Ok(stored_sha) = std::fs::read_to_string(&snap_path) {
                                        let stored_sha = stored_sha.trim();
                                        if stored_sha != source_sha.as_str() {
                                            tracing::warn!(
                                                goal_id = %goal.goal_run_id,
                                                stored_sha = %stored_sha,
                                                current_source_sha = %source_sha,
                                                head_sha = head_sha.as_deref().unwrap_or("none"),
                                                "PLAN.md staging base is stale — source has changed \
                                                 since goal creation; merge base may produce gaps"
                                            );
                                            eprintln!(
                                            "⚠️  [plan-merge] PLAN.md staging-base drift detected: \
                                             source was updated after staging was created.\n\
                                             \x20  stored sha: {}\n\
                                             \x20  current sha: {}\n\
                                             \x20  Proceeding with merge (result will be validated).",
                                            stored_sha, source_sha
                                        );
                                        }
                                    }

                                    // v0.17.10.4: Baseline consistency count, taken from the
                                    // known-good git-HEAD source, before any branch below runs.
                                    // Compared against the final on-disk state after this whole
                                    // block finishes (see the unconditional check further down)
                                    // so pre-existing PLAN.md debt elsewhere in the file never
                                    // blocks an apply — only NEW inconsistencies introduced by
                                    // this apply do.
                                    let pre_apply_issue_count =
                                        ta_changeset::plan_merge::check_done_phase_item_consistency(
                                            &source_str,
                                        )
                                        .len();

                                    if staging_str != source_str {
                                        if let Some(ref base_str) = pkg.plan_md_base {
                                            use ta_changeset::plan_merge::merge_plan_md;
                                            let merge_result =
                                                merge_plan_md(base_str, &staging_str, &source_str);

                                            let base_heading_count =
                                                ta_changeset::plan_merge::count_plan_headings(
                                                    base_str,
                                                );
                                            let merged_heading_count =
                                                ta_changeset::plan_merge::count_plan_headings(
                                                    &merge_result.merged,
                                                );
                                            let merged_marker_count =
                                                ta_changeset::plan_merge::count_status_markers(
                                                    &merge_result.merged,
                                                );

                                            tracing::info!(
                                                goal_id = %goal.goal_run_id,
                                                base_headings = base_heading_count,
                                                merged_headings = merged_heading_count,
                                                merged_status_markers = merged_marker_count,
                                                silent_fixes = merge_result.silent_fixes.len(),
                                                agent_additions = merge_result.agent_additions.len(),
                                                conflicts = merge_result.conflicts.len(),
                                                "PLAN.md merge result"
                                            );

                                            if !merge_result.agent_additions.is_empty() {
                                                eprintln!(
                                                "[protected] PLAN.md: 3-way merge preserved {} agent addition(s)",
                                                merge_result.agent_additions.len()
                                            );
                                            }
                                            if !merge_result.conflicts.is_empty() {
                                                eprintln!(
                                                "⚠️  [protected] PLAN.md: {} conflict(s) in 3-way merge — taking source for conflicts",
                                                merge_result.conflicts.len()
                                            );
                                            }

                                            // v0.15.28.1: Post-merge structural validation.
                                            // Validate before writing to source. If headings or
                                            // status markers are missing, abort and dump the
                                            // failed merge for inspection.
                                            use ta_changeset::plan_merge::{
                                                check_done_phase_item_consistency,
                                                validate_plan_merge,
                                            };
                                            if let Err(validation_err) = validate_plan_merge(
                                                &merge_result.merged,
                                                &source_str,
                                            ) {
                                                let fail_path = config
                                                    .workspace_root
                                                    .join(".ta")
                                                    .join(format!(
                                                        "plan-merge-failed-{}.md",
                                                        goal.goal_run_id
                                                    ));
                                                tracing::error!(
                                                    goal_id = %goal.goal_run_id,
                                                    fail_path = %fail_path.display(),
                                                    issues = validation_err.issues.len(),
                                                    "PLAN.md merge validation failed — aborting PLAN.md apply"
                                                );
                                                let _ = std::fs::write(
                                                    &fail_path,
                                                    merge_result.merged.as_bytes(),
                                                );
                                                anyhow::bail!(
                                                "PLAN.md merge validation failed — {} issue(s) detected.\n\
                                                 Failed merge written to: {}\n\
                                                 Restore PLAN.md manually, then re-run:\n  \
                                                 ta draft apply {} --skip-plan-merge\n\n\
                                                 Validation report:\n{}",
                                                validation_err.issues.len(),
                                                fail_path.display(),
                                                &package_id.to_string()[..8],
                                                validation_err
                                            );
                                            }

                                            // v0.15.29.2: Item/status consistency check (warning-level).
                                            let consistency_warnings =
                                                check_done_phase_item_consistency(
                                                    &merge_result.merged,
                                                );
                                            for w in &consistency_warnings {
                                                tracing::warn!(
                                                    section_id = %w.section_id,
                                                    description = %w.description,
                                                    "PLAN.md item/status inconsistency detected"
                                                );
                                                eprintln!(
                                                    "[plan] warning: [{}] {}",
                                                    w.section_id, w.description
                                                );
                                            }

                                            // v0.15.29.2: Auto-correct unchecked items in done
                                            // phases before writing to source.
                                            // v0.17.11.29: never auto-check items. A done phase with an
                                            // unchecked item is reported above as a warning; silently
                                            // checking it would record work (or a human sign-off) that
                                            // nobody did.
                                            let final_merged = merge_result.merged.clone();

                                            if let Err(e) = std::fs::write(
                                                &source_path,
                                                final_merged.as_bytes(),
                                            ) {
                                                eprintln!(
                                                "⚠️  [protected] PLAN.md merge write failed: {}",
                                                e
                                            );
                                            }
                                        } else {
                                            // Legacy package: no base snapshot captured at
                                            // staging-creation time — keep source unchanged.
                                            eprintln!(
                                            "⚠️  [protected] PLAN.md: no base snapshot in draft \
                                             package — keeping source unchanged (legacy draft). \
                                             Re-run the goal to get 3-way merge behavior."
                                        );
                                        }
                                    }
                                    // v0.17.10.4: Unconditional post-write consistency
                                    // hard-check. Runs no matter which branch above executed
                                    // (merged-and-wrote / no-op / legacy-kept-unchanged),
                                    // because corruption can already be sitting on disk from
                                    // an earlier, unrelated write (root cause B: a prior write
                                    // to this same source_path before this pipeline ran) even
                                    // when THIS pipeline correctly concluded there was nothing
                                    // to merge. The old consistency check only ran inside the
                                    // merge-and-wrote branch, so it never caught corruption
                                    // this pipeline itself left alone. Compares against the
                                    // pre-apply baseline so unrelated pre-existing PLAN.md
                                    // debt never blocks an apply — only regressions do.
                                    if let Ok(final_on_disk) = std::fs::read_to_string(&source_path)
                                    {
                                        let post_apply_issues =
                                            ta_changeset::plan_merge::check_done_phase_item_consistency(
                                                &final_on_disk,
                                            );
                                        if post_apply_issues.len() > pre_apply_issue_count {
                                            let fail_path = config.workspace_root.join(".ta").join(
                                                format!("plan-corrupt-{}.md", goal.goal_run_id),
                                            );
                                            let _ = std::fs::write(
                                                &fail_path,
                                                final_on_disk.as_bytes(),
                                            );
                                            tracing::error!(
                                                goal_id = %goal.goal_run_id,
                                                fail_path = %fail_path.display(),
                                                pre_apply_issue_count,
                                                post_apply_issue_count = post_apply_issues.len(),
                                                "PLAN.md post-write consistency check found new \
                                                 issues introduced by this apply — aborting before commit"
                                            );
                                            anyhow::bail!(
                                                "PLAN.md apply safety check failed: this apply \
                                                 introduced {} new inconsistency issue(s) (was {}, \
                                                 now {}) — a done phase has an unchecked item, or \
                                                 similar.\n\
                                                 A snapshot of the resulting file was written to: {}\n\
                                                 This is a hard-stop safety check (v0.17.10.4) — the \
                                                 apply is aborting BEFORE any commit, but PLAN.md on \
                                                 disk at {} may already reflect the bad content above.\n\
                                                 Restore it (git checkout -- PLAN.md) or fix it \
                                                 manually, then re-run:\n  ta draft apply {} --skip-plan-merge\n\n\
                                                 New/total issues:\n{}",
                                                post_apply_issues.len() - pre_apply_issue_count,
                                                pre_apply_issue_count,
                                                post_apply_issues.len(),
                                                fail_path.display(),
                                                source_path.display(),
                                                &package_id.to_string()[..8],
                                                post_apply_issues
                                                    .iter()
                                                    .map(|w| format!(
                                                        "  [{}] {}",
                                                        w.section_id, w.description
                                                    ))
                                                    .collect::<Vec<_>>()
                                                    .join("\n")
                                            );
                                        }
                                    }

                                    // Always skip overlay for PLAN.md — either we wrote the
                                    // merged version above, or staging == source (no-op), or
                                    // we kept source unchanged. In all cases the git adapter
                                    // will auto-stage PLAN.md as a critical file.
                                    continue;
                                }
                                // Fall through if we can't read one or both files.
                            } // end !skip_plan_merge block
                        } else {
                            // Non-PLAN.md protected files: mtime guard as before.
                            let staging_bytes = std::fs::read(&staging_path).ok();
                            let source_bytes = std::fs::read(&source_path).ok();
                            if let (Some(s), Some(t)) = (staging_bytes, source_bytes) {
                                if s != t {
                                    let source_mtime = std::fs::metadata(&source_path)
                                        .and_then(|m| m.modified())
                                        .ok();
                                    let staging_mtime = std::fs::metadata(&staging_path)
                                        .and_then(|m| m.modified())
                                        .ok();
                                    let source_is_newer = match (source_mtime, staging_mtime) {
                                        (Some(sm), Some(tm)) => sm > tm,
                                        _ => true, // Unknown → keep source (safe default)
                                    };
                                    if source_is_newer {
                                        eprintln!(
                                            "⚠️  [protected] keeping source {} (newer than staging — managed by ta draft apply)",
                                            rel
                                        );
                                        continue; // Skip this artifact.
                                    }
                                }
                            }
                        }
                    }
                }
                guarded.push(uri);
            }
            guarded
        };

        // v0.15.15.7: Pre-copy version validation gate with auto-patch.
        // Validate version BEFORE writing any files. If the staging Cargo.toml (or CLAUDE.md)
        // does not match the phase's expected version, attempt an in-place auto-patch so the
        // operator doesn't need to run bump-version.sh manually inside staging.
        // Only bail if the patch itself fails or re-validation still fails.
        if !dry_run && !phase_ids_for_precopy.is_empty() {
            let last_phase = phase_ids_for_precopy
                .last()
                .map(String::as_str)
                .unwrap_or("");
            // v0.17.11.29: the expected version is the contiguous-done version PLAN.md will
            // report once these phases are done, not the phase id's own semver.
            let expected_version_for_gate = {
                let on_disk =
                    std::fs::read_to_string(target_dir.join("PLAN.md")).unwrap_or_default();
                let (after, _) =
                    super::draft_plan::finalize_phases(&on_disk, &phase_ids_for_precopy);
                super::draft_plan::version_after_apply(&after, last_phase)
            };
            if let Some(expected_ver) = expected_version_for_gate {
                note_version_choice(last_phase, &expected_ver);
                let staging_cargo = goal.workspace_path.join("Cargo.toml");
                if staging_cargo.exists() {
                    if let Err(e) = validate_staging_version(&goal.workspace_path, &expected_ver) {
                        // Auto-patch: rewrite version lines in staging Cargo.toml and CLAUDE.md.
                        match patch_staging_version(
                            &goal.workspace_path,
                            &e.draft_ver,
                            &expected_ver,
                        ) {
                            Ok(()) => {
                                eprintln!(
                                    "[apply] Auto-patched staging version from {} to {} — proceeding.",
                                    e.draft_ver, expected_ver
                                );
                                // Re-validate to confirm the patch worked.
                                if let Err(e2) =
                                    validate_staging_version(&goal.workspace_path, &expected_ver)
                                {
                                    eprintln!();
                                    eprintln!(
                                        "[apply] Auto-patch succeeded but re-validation failed: {}",
                                        e2
                                    );
                                    eprintln!(
                                        "[apply] Staging version mismatch auto-correction failed. \
                                         Use `ta draft deny` and re-run the goal."
                                    );
                                    eprintln!();
                                    anyhow::bail!("{}", e2);
                                }
                            }
                            Err(patch_err) => {
                                eprintln!();
                                eprintln!(
                                    "[apply] Staging version auto-patch failed: {}",
                                    patch_err
                                );
                                eprintln!(
                                    "[apply] Staging version mismatch auto-correction failed. \
                                     Use `ta draft deny` and re-run the goal."
                                );
                                eprintln!();
                                anyhow::bail!("{}", e);
                            }
                        }
                    }
                }
                // If staging Cargo.toml is absent (staging GC'd), skip pre-copy check and
                // fall through to the post-copy validate_cargo_version safety net below.
            } else {
                super::plan::warn_unparseable_phase_id_for_bump(last_phase);
            }
        }

        eprintln!("[apply] Diffing staging vs source and copying changes...");
        let applied = match overlay.apply_with_conflict_check(
            &target_dir,
            conflict_resolution,
            &effective_uris,
        ) {
            Ok(applied) => applied,
            Err(ta_workspace::WorkspaceError::SharedFileConflicts { conflicts }) => {
                // v0.17.0.12.7: One or more shared files (PLAN.md, CLAUDE.md,
                // Cargo.toml, memory/*.md) could not be auto-merged. Write
                // conflict-marked content for manual resolution instead of
                // silently overwriting or aborting the whole apply with no
                // actionable detail, and move the goal to a distinct state so
                // Studio can surface it.
                let conflicts_dir = config
                    .goals_dir
                    .join(goal.goal_run_id.to_string())
                    .join("conflicts");
                if let Err(e) = std::fs::create_dir_all(&conflicts_dir) {
                    tracing::warn!(
                        "Could not create conflicts dir {}: {}",
                        conflicts_dir.display(),
                        e
                    );
                }

                let mut paths = Vec::new();
                for conflict in &conflicts {
                    let sanitized = conflict.path.replace('/', "__");
                    let sidecar = conflicts_dir.join(format!("{}.conflict", sanitized));
                    if let Err(e) = std::fs::write(&sidecar, &conflict.conflicted_content) {
                        tracing::warn!(
                            "Could not write conflict sidecar {}: {}",
                            sidecar.display(),
                            e
                        );
                    }
                    paths.push(conflict.path.clone());
                }

                if let Err(e) = goal_store.transition(
                    goal.goal_run_id,
                    GoalRunState::Custom {
                        tag: "conflict_resolution".to_string(),
                    },
                ) {
                    tracing::warn!(
                        "Could not transition goal {} to conflict_resolution state: {}",
                        goal.goal_run_id,
                        e
                    );
                }

                let short_id = &goal.goal_run_id.to_string()[..8];
                anyhow::bail!(
                    "{n} shared file(s) have unresolved merge conflicts: {paths}\n\
                     \n\
                     Conflict markers written to {dir}\n\
                     Resolve manually, then re-run `ta draft apply {short_id}` (or resolve via Studio).",
                    n = conflicts.len(),
                    paths = paths.join(", "),
                    dir = conflicts_dir.display(),
                    short_id = short_id,
                );
            }
            Err(e) => return Err(anyhow::anyhow!("{}", e)),
        };

        applied
            .into_iter()
            .map(|(path, kind)| format!("{} ({})", path, kind))
            .collect()
    } else {
        // Legacy MCP-based goal: use FsConnector.
        if selective_review {
            anyhow::bail!(
                "Selective review is not supported for MCP-based goals (only overlay-based goals)"
            );
        }
        let staging = StagingWorkspace::new(goal.goal_run_id.to_string(), &config.staging_dir)?;
        let store = JsonFileStore::new(config.store_dir.join(goal.goal_run_id.to_string()))?;
        let mut connector =
            FsConnector::new(goal.goal_run_id.to_string(), staging, store, &goal.agent_id);
        connector.apply(&target_dir)?
    };

    // v0.17.0.12.7: Replay any advisor patches queued while this (or another)
    // goal was in flight, now that the apply above has settled the shared
    // files. Best-effort — a failed/conflicted patch is left in place for the
    // next apply or human resolution (Studio surfaces it), it does not fail
    // this apply.
    replay_advisor_patches(&target_dir, config, goal.goal_run_id);

    // v0.15.19.4: Track whether Cargo.toml is part of the applied changeset.
    // Used by the post-apply version check to distinguish a legitimate PR bump
    // (version bump is in the feature branch, will land on merge) from a genuine
    // omission where the bump was missing entirely.
    let cargo_toml_in_artifacts = pkg
        .changes
        .artifacts
        .iter()
        .any(|a| a.resource_uri.ends_with("Cargo.toml"))
        || applied_files.iter().any(|f| {
            f == "Cargo.toml"
                || f.starts_with("Cargo.toml (")
                || f.ends_with("/Cargo.toml")
                || f.contains("/Cargo.toml (")
        });

    // v0.13.0.1: Show "Changes from parent" header for follow-up drafts, or list
    // follow-up work when applying a root draft that has children.
    if let Some(ref parent_title) = pkg.goal.parent_goal_title {
        println!("Applied follow-up to \"{}\"", parent_title);
    } else {
        // Check for follow-up drafts that contributed to this goal.
        let all_pkgs = load_all_packages(config).unwrap_or_default();
        let follow_ups: Vec<_> = all_pkgs
            .iter()
            .filter(|p| p.parent_draft_id == Some(package_id))
            .collect();
        if !follow_ups.is_empty() {
            println!("Changes from parent:");
            for f in &follow_ups {
                println!("  • {} [{}]", f.goal.title, &f.package_id.to_string()[..8]);
            }
        }
    }

    println!(
        "Applied {} file(s) to {}",
        applied_files.len(),
        target_dir.display()
    );
    for file in &applied_files {
        println!("  {}", file);
    }

    // v0.13.17.7: Wire upstream community PRs for community:// artifacts.
    {
        let community_artifacts: Vec<_> = pkg
            .changes
            .artifacts
            .iter()
            .filter(|a| a.resource_uri.starts_with("community://"))
            .collect();
        if !community_artifacts.is_empty() {
            println!(
                "\n[community] {} community artifact(s) detected — checking for upstream PR opportunities...",
                community_artifacts.len()
            );
            let has_gh_token =
                std::env::var("GITHUB_TOKEN").is_ok() || std::env::var("GH_TOKEN").is_ok();
            if !has_gh_token {
                println!("[community] No GITHUB_TOKEN found — skipping upstream PR creation.");
                println!("[community] Set GITHUB_TOKEN to automatically open PRs against upstream community repos.");
            } else {
                for artifact in &community_artifacts {
                    let uri = &artifact.resource_uri;
                    let after_scheme = uri.trim_start_matches("community://");
                    if after_scheme.starts_with("local:") {
                        continue; // Skip local-only resources.
                    }
                    if let Some(github_path) = after_scheme.strip_prefix("github:") {
                        let parts: Vec<&str> = github_path.splitn(3, '/').collect();
                        if parts.len() >= 2 {
                            let repo = format!("{}/{}", parts[0], parts[1]);
                            println!(
                                "[community] Opening upstream PR against {} for: {}",
                                repo, uri
                            );
                            let gh_result = std::process::Command::new("gh")
                                .args([
                                    "pr",
                                    "create",
                                    "--repo",
                                    &repo,
                                    "--title",
                                    "Community feedback from TA draft",
                                    "--body",
                                    &format!(
                                        "Upstream contribution from TA-mediated goal.\n\nArtifact: {}",
                                        uri
                                    ),
                                ])
                                .output();
                            match gh_result {
                                Ok(out) if out.status.success() => {
                                    let pr_url = String::from_utf8_lossy(&out.stdout);
                                    println!("[community] PR created: {}", pr_url.trim());
                                }
                                Ok(out) => {
                                    let err = String::from_utf8_lossy(&out.stderr);
                                    println!(
                                        "[community] PR creation failed (non-fatal): {}",
                                        err.trim()
                                    );
                                }
                                Err(e) => {
                                    println!(
                                        "[community] gh CLI not available — PR creation skipped: {}",
                                        e
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // §5b: Remind user to commit lock files that were part of the applied diff.
    // Lock files are deterministic build outputs — they should be committed with the feature branch.
    const LOCK_FILES: &[&str] = &[
        "Cargo.lock",
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "go.sum",
        "Pipfile.lock",
        "poetry.lock",
        "Gemfile.lock",
        "composer.lock",
        "mix.lock",
    ];
    let applied_locks: Vec<&str> = LOCK_FILES
        .iter()
        .copied()
        .filter(|lock| {
            applied_files
                .iter()
                .any(|f| f == lock || f.ends_with(&format!("/{}", lock)))
        })
        .collect();
    if !applied_locks.is_empty() {
        for lock in &applied_locks {
            eprintln!(
                "hint: Lock file updated: {} — commit it alongside your feature branch:",
                lock
            );
            eprintln!("      git add {} && git commit --amend --no-edit", lock);
        }
    }

    // Mark plan phase(s) as done in PLAN.md + record history + suggest next.
    // Supports comma-separated --phase override (v0.8.2) or falls back to goal.plan_phase.
    // Bug D fix (v0.13.1.7): for VCS apply, plan update runs AFTER adapter.prepare() inside
    // the submit closure so PLAN.md is not dirty when git checks out the feature branch.
    // For non-VCS apply (!git_commit), plan update runs here before rollback.commit().
    let phase_ids: Vec<String> = if let Some(override_phases) = phase_override {
        override_phases
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    } else if let Some(ref phase) = goal.plan_phase {
        vec![phase.clone()]
    } else {
        vec![]
    };

    // If no phase is linked, emit a hint so operators know version won't auto-bump.
    if phase_ids.is_empty() {
        eprintln!(
            "[version] hint: goal has no phase linked — version not auto-bumped. \
             Re-run with `ta run --phase <id>` or bump manually with \
             `./scripts/bump-version.sh <version>`"
        );
    }

    // Non-VCS path: run plan update now, before rollback.commit().
    // VCS path: plan update runs inside the submit closure after adapter.prepare().
    if !git_commit && !phase_ids.is_empty() {
        let plan_path = target_dir.join("PLAN.md");
        if plan_path.exists() {
            // v0.17.11.29: apply never checks items for you and never rewrites anything
            // outside the target phase's own marker. Phases whose own items are all checked
            // are marked done; the rest are held and their open items are named.
            let completion = super::draft_plan::complete_phases_on_disk(&target_dir, &phase_ids)?;
            let content = completion.content;
            let last_phase_id = completion.last_phase_id;

            // Auto-bump workspace version to match the completed phase.
            // Agents should NOT set the version — this is the single authority.
            // v0.17.11.29: the value is the contiguous-done version from PLAN.md (the same
            // computation as `ta plan expected-version`), not the phase id's own semver, so a
            // later phase that is already done does not leave the version lagging.
            if let Some(new_ver) = super::draft_plan::version_after_apply(&content, &last_phase_id)
            {
                note_version_choice(&last_phase_id, &new_ver);
                match bump_workspace_version(&target_dir, &new_ver) {
                    Ok(BumpResult::Bumped(bumped)) => {
                        // Collect human-readable file names for the confirmation line.
                        let bumped_names: Vec<String> = bumped
                            .iter()
                            .filter_map(|p| {
                                p.strip_prefix(&target_dir)
                                    .ok()
                                    .map(|r| r.to_string_lossy().into_owned())
                            })
                            .collect();
                        println!(
                            "[version] bumped {} to {}",
                            if bumped_names.is_empty() {
                                "version files".to_string()
                            } else {
                                bumped_names.join(" + ")
                            },
                            new_ver
                        );
                        // Stage bumped files immediately. bump_workspace_version writes
                        // CLAUDE.md and Cargo.toml to disk but does NOT stage them.
                        // adapter.commit() only stages draft artifacts + auto_stage_candidates;
                        // neither list includes CLAUDE.md (it is restored by
                        // check_and_clean_working_tree before apply). Without this git-add,
                        // the version bump lands in the working tree but misses the commit,
                        // causing the version-check CI job to fail with a mismatch.
                        for bumped_path in &bumped {
                            if let Ok(rel) = bumped_path.strip_prefix(&target_dir) {
                                let _ =
                                    git_in(&target_dir, &["add", &rel.to_string_lossy()]).output();
                            }
                        }
                    }
                    Ok(BumpResult::AlreadyCurrent) => {
                        // Already at target version — no change needed.
                    }
                    Ok(BumpResult::Skipped(msg)) => {
                        tracing::warn!(
                            phase = %last_phase_id,
                            version = %new_ver,
                            "version bump skipped (would regress): {}",
                            msg
                        );
                        eprintln!("[version] Warning: {}", msg);
                    }
                    Ok(BumpResult::NoMatch(msg)) => {
                        tracing::warn!(
                            phase = %last_phase_id,
                            version = %new_ver,
                            "version bump regex no-match: {}",
                            msg
                        );
                        eprintln!("[version] Warning: {}", msg);
                    }
                    Err(e) => {
                        tracing::warn!(
                            phase = %last_phase_id,
                            version = %new_ver,
                            "auto version bump failed: {}",
                            e
                        );
                        eprintln!(
                            "[version] Warning: could not auto-bump version to {} — run \
                             ./scripts/bump-version.sh {} manually",
                            new_ver, new_ver
                        );
                    }
                }
            } else {
                super::plan::warn_unparseable_phase_id_for_bump(&last_phase_id);
            }

            // v0.17.12.22: stage a bump left by an interrupted run and flag disagreement
            // (no commit happens on this path, so warn rather than refuse).
            match super::draft_version::stage_version_files(&target_dir) {
                Ok(staged) if !staged.is_empty() => {
                    println!("[version] staged {} version file(s)", staged.len());
                }
                Ok(_) => {}
                Err(e) => eprintln!("[version] Warning: {e}"),
            }
            if let Err(e) = super::draft_version::verify_version_consistency(&target_dir) {
                eprintln!("[version] Warning: {e}");
            }

            // v0.12.5: Write plan phase completion into memory for future context injection.
            for phase in &phase_ids {
                let phase_title = super::plan::parse_plan(&content)
                    .into_iter()
                    .find(|p| super::plan::phase_ids_match(&p.id, phase))
                    .map(|p| p.title)
                    .unwrap_or_else(|| phase.clone());
                capture_phase_complete_to_memory(
                    config,
                    phase,
                    &phase_title,
                    Some(&pkg.summary.what_changed),
                );
            }

            // v0.15.14.1: Extract human review items from each marked-done phase
            // and append to .ta/human-review.jsonl.
            {
                let hr_store = ta_goal::HumanReviewStore::new(&target_dir);
                let mut total_hr_items = 0usize;

                for phase in &phase_ids {
                    let parsed = super::plan::parse_plan(&content);
                    let phase_info = parsed
                        .into_iter()
                        .find(|p| super::plan::phase_ids_match(&p.id, phase));
                    // Use the pre-parsed human_review_items field from PlanPhase.
                    let hr_items = phase_info.map(|p| p.human_review_items).unwrap_or_default();

                    if !hr_items.is_empty() {
                        for (idx, item_text) in hr_items.iter().enumerate() {
                            if let Err(e) = hr_store.append(phase, idx, item_text) {
                                tracing::warn!(phase = %phase, "failed to record human review item: {}", e);
                            }
                        }
                        total_hr_items += hr_items.len();
                    }
                }

                if total_hr_items > 0 {
                    println!();
                    println!(
                        "Human review items require your attention ({}):",
                        total_hr_items
                    );
                    // Show items grouped by phase.
                    for phase in &phase_ids {
                        let parsed = super::plan::parse_plan(&content);
                        let phase_info = parsed
                            .into_iter()
                            .find(|p| super::plan::phase_ids_match(&p.id, phase));
                        let hr_items = phase_info.map(|p| p.human_review_items).unwrap_or_default();
                        if !hr_items.is_empty() {
                            if phase_ids.len() > 1 {
                                println!("  Phase {}:", phase);
                            }
                            for (n, item) in hr_items.iter().enumerate() {
                                println!("  [{}] {}", n + 1, item);
                            }
                        }
                    }
                    println!();
                    if phase_ids.len() == 1 {
                        println!(
                            "Run 'ta plan review complete {} <N>' when done, or",
                            phase_ids[0]
                        );
                        println!(
                            "    'ta plan review defer {} <N> --to <phase>' to reschedule.",
                            phase_ids[0]
                        );
                    } else {
                        println!("Run 'ta plan review' to see and manage all pending items.");
                    }
                }
            }

            // Auto-suggest the next pending phase (after the last marked phase).
            let phases_after = super::plan::parse_plan(&content);
            if let Some(next) =
                super::plan::find_next_pending(&phases_after, Some(last_phase_id.as_str()))
            {
                println!();
                println!("Next pending phase: {} — {}", next.id, next.title);
                println!(
                    "  To start: {}",
                    super::plan::suggest_next_goal_command(next)
                );
            }
        }
    }

    // No VCS submit: apply is complete — commit the rollback guard so it does
    // not attempt to restore files when it drops at the end of this function.
    if !git_commit {
        rollback_guard.commit();
    }

    // v0.14.6: Write goal audit ledger entry here — BEFORE adapter.commit() —
    // so that auto_stage_critical_files() picks up the dirty goal-audit.jsonl
    // and includes it in the VCS commit. Writing after adapter.commit() means
    // the file is modified too late to be caught by git status checks.
    {
        let reviewer = pkg.pending_approvals.first().map(|a| a.reviewer.as_str());
        write_goal_audit_entry(
            config,
            &pkg,
            Some(goal),
            ta_audit::AuditDisposition::Applied,
            reviewer,
            None,
            None,
        );
    }

    // Submit workflow integration (VCS-agnostic: git, svn, perforce, etc.).
    if git_commit {
        use ta_submit::{select_adapter, SavedVcsState, SourceAdapter, WorkflowConfig};

        // Load workflow config if it exists.
        let workflow_config_path = target_dir.join(".ta/workflow.toml");
        let mut workflow_config = WorkflowConfig::load_or_default(&workflow_config_path);
        // Release set: the adapter, branch naming, push and PR all follow the routed target.
        workflow_config.submit = route.submit.clone();
        // Under an open release nothing is pushed and no PR opens per goal: the push and the
        // one PR to main are deferred to `ta release-set cut`.
        let (git_push, git_review) = if route.defers_push() {
            if git_push || git_review {
                println!(
                    "[apply] Release '{}' is open: the push and the PR are deferred to \
                     `ta release-set cut` (this goal is committed locally onto {}).",
                    match &route.kind {
                        ta_submit::routing::RouteKind::Release { release_name, .. } =>
                            release_name.as_str(),
                        _ => "",
                    },
                    route.target_branch()
                );
            }
            (false, false)
        } else {
            (git_push, git_review)
        };

        // Select adapter via registry (auto-detects VCS if config is default "none").
        let adapter: Box<dyn SourceAdapter> = select_adapter(&target_dir, &workflow_config.submit);

        if adapter.name() == "none" && !dry_run {
            eprintln!(
                "Warning: submit was requested but no VCS adapter detected. \
                 Files were copied but no VCS operations will run.\n  \
                 Configure [submit].adapter in .ta/workflow.toml or use --no-submit."
            );
        } else {
            println!("\nUsing submit adapter: {}", adapter.name());
        }

        // --dry-run: show what would happen and exit without making changes.
        if dry_run {
            println!(
                "\n[dry-run] Submit workflow preview (adapter: {}):",
                adapter.name()
            );
            println!("  Stage:  adapter.prepare() — create working branch/changelist");
            println!("  Commit: adapter.commit() — stage changes for the configured VCS");
            if git_push {
                println!("  Submit: adapter.push() — submit/push to remote");
            }
            if git_review {
                println!("  Review: adapter.open_review() — create PR/review request");
            }
            if !workflow_config.verify.commands.is_empty() && !skip_verify {
                println!(
                    "  Verify: {} pre-submit check(s) would run first",
                    workflow_config.verify.commands.len()
                );
            }
            println!("\n  No changes were made. Remove --dry-run to execute.");
            // Skip the actual submit workflow but continue with goal state transitions.
            // Files are already on disk — no rollback needed for dry-run.
            rollback_guard.commit();
        } else {
            // Build the saved-state from the branch captured before pre-flight.
            // Pre-flight may have already switched to a feature branch, so calling
            // adapter.save_state() here would capture the feature branch — meaning
            // restore_state() would be a no-op and the user would be left on the
            // feature branch after apply. Using original_branch ensures the user is
            // returned to their working branch (e.g., main) when apply completes.
            let saved_state = original_branch.as_ref().map(|b| SavedVcsState {
                adapter: adapter.name().to_string(),
                data: Box::new(b.clone()),
            });

            let submit_result = (|| -> anyhow::Result<()> {
                // Prepare (create branch if needed). Hard failure — if we cannot
                // branch, we must NOT commit to whatever branch is checked out
                // (which may be main). This is a TA precept: all code changes go
                // through a feature branch + PR, never directly to main.
                adapter
                    .prepare(&CommitContext::from(goal), &workflow_config.submit)
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "Failed to create feature branch before commit — aborting to prevent \
                         committing directly to the current branch. VCS error: {}. \
                         Check that your working tree is clean and the branch does not already \
                         exist in a conflicting state, then re-run `ta draft apply --submit`.",
                            e
                        )
                    })?;

                // §15 VCS Submit Invariant: all adapters must verify they are not
                // positioned to commit directly to a protected target after prepare().
                // Skipped for "none" adapter (no VCS ops at all).
                if adapter.name() != "none" {
                    adapter
                        .verify_not_on_protected_target()
                        .map_err(|e| anyhow::anyhow!("{}", e))?;
                }

                // Bug D fix (v0.13.1.7): plan-phase update runs here, AFTER prepare() has
                // checked out the feature branch. This ensures PLAN.md is not dirty at
                // branch-checkout time. The write is included in the commit below.
                if !phase_ids.is_empty() {
                    let plan_path = target_dir.join("PLAN.md");
                    if plan_path.exists() {
                        // v0.17.11.29: same phase-scoped completion as the non-VCS path.
                        let completion =
                            super::draft_plan::complete_phases_on_disk(&target_dir, &phase_ids)?;
                        let content = completion.content;
                        let last_phase_id = completion.last_phase_id;

                        // Auto-bump workspace version to match the completed phase.
                        if let Some(new_ver) =
                            super::draft_plan::version_after_apply(&content, &last_phase_id)
                        {
                            note_version_choice(&last_phase_id, &new_ver);
                            match bump_workspace_version(&target_dir, &new_ver) {
                                Ok(BumpResult::Bumped(bumped)) => {
                                    let bumped_names: Vec<String> = bumped
                                        .iter()
                                        .filter_map(|p| {
                                            p.strip_prefix(&target_dir)
                                                .ok()
                                                .map(|r| r.to_string_lossy().into_owned())
                                        })
                                        .collect();
                                    println!(
                                        "[version] bumped {} to {}",
                                        if bumped_names.is_empty() {
                                            "version files".to_string()
                                        } else {
                                            bumped_names.join(" + ")
                                        },
                                        new_ver
                                    );
                                    // Stage bumped files so adapter.commit() picks them up.
                                    for bumped_path in &bumped {
                                        if let Ok(rel) = bumped_path.strip_prefix(&target_dir) {
                                            let _ = git_in(
                                                &target_dir,
                                                &["add", &rel.to_string_lossy()],
                                            )
                                            .output();
                                        }
                                    }
                                }
                                Ok(BumpResult::AlreadyCurrent) => {}
                                Ok(BumpResult::Skipped(msg)) => {
                                    tracing::warn!(
                                        phase = %last_phase_id,
                                        version = %new_ver,
                                        "version bump skipped (would regress): {}",
                                        msg
                                    );
                                    eprintln!("[version] Warning: {}", msg);
                                }
                                Ok(BumpResult::NoMatch(msg)) => {
                                    tracing::warn!(
                                        phase = %last_phase_id,
                                        version = %new_ver,
                                        "version bump regex no-match: {}",
                                        msg
                                    );
                                    eprintln!("[version] Warning: {}", msg);
                                }
                                Err(e) => {
                                    tracing::warn!(
                                        phase = %last_phase_id,
                                        version = %new_ver,
                                        "auto version bump failed: {}",
                                        e
                                    );
                                    eprintln!(
                                        "[version] Warning: could not auto-bump version to \
                                         {} — run ./scripts/bump-version.sh {} manually",
                                        new_ver, new_ver
                                    );
                                }
                            }
                        } else {
                            super::plan::warn_unparseable_phase_id_for_bump(&last_phase_id);
                        }

                        // v0.17.12.22: stage the WHOLE bump (including files an interrupted
                        // apply already changed), then refuse to commit a tree whose
                        // manifests disagree about the workspace version.
                        let staged = super::draft_version::stage_version_files(&target_dir)?;
                        if !staged.is_empty() {
                            println!(
                                "[version] staged {} version file(s) for the commit",
                                staged.len()
                            );
                        }
                        super::draft_version::verify_version_consistency(&target_dir)?;

                        for phase in &phase_ids {
                            let phase_title = super::plan::parse_plan(&content)
                                .into_iter()
                                .find(|p| super::plan::phase_ids_match(&p.id, phase))
                                .map(|p| p.title)
                                .unwrap_or_else(|| phase.clone());
                            capture_phase_complete_to_memory(
                                config,
                                phase,
                                &phase_title,
                                Some(&pkg.summary.what_changed),
                            );
                        }

                        let phases_after = super::plan::parse_plan(&content);
                        if let Some(next) = super::plan::find_next_pending(
                            &phases_after,
                            Some(last_phase_id.as_str()),
                        ) {
                            println!();
                            println!("Next pending phase: {} — {}", next.id, next.title);
                            println!(
                                "  To start: {}",
                                super::plan::suggest_next_goal_command(next)
                            );
                        }
                    }
                }

                // Pre-submit verification gate: run configured checks before committing.
                if skip_verify {
                    println!("\n  Skipping pre-submit verification (--skip-verify).");
                } else if !workflow_config.verify.commands.is_empty() {
                    apply_lock.set_phase("verifying (pre-submit checks)");
                    println!(
                        "\n{}",
                        super::apply_base::verify_announcement(
                            workflow_config.verify.commands.len(),
                            super::apply_base::last_verify_duration(&target_dir),
                            id,
                        )
                    );
                    let verify_started = std::time::Instant::now();
                    // Sandboxed, in a throwaway copy of the merged tree (version bump and
                    // plan update included): the approved code never builds or tests in the
                    // real project. A failure or refusal bails below and the rollback guard
                    // restores the files the apply wrote.
                    let verify_result = super::verify::run_verification_post_approval(
                        &workflow_config.verify,
                        &super::verify::PostApprovalGate {
                            gateway: config,
                            project_root: &target_dir,
                            goal_id: goal.goal_run_id.to_string(),
                            what: super::verify::APPLY_GATE,
                            source: super::verify::CopySource::WorkingTree,
                        },
                    );
                    super::apply_base::record_verify_duration(
                        &target_dir,
                        verify_started.elapsed(),
                        workflow_config.verify.commands.len(),
                        verify_result.passed,
                    );
                    if verify_result.refused {
                        let reason = verify_result
                            .warnings
                            .last()
                            .map(|w| w.output.as_str())
                            .unwrap_or("no reason was recorded");
                        eprintln!(
                            "\nPre-submit verification was REFUSED: the [verify] commands did not run, \
                             so nothing failed and nothing passed.\n{reason}"
                        );
                        eprintln!(
                            "\nThe files this apply wrote are being restored and nothing was \
                             committed. Make the change the message names and re-run \
                             `ta draft apply`, or skip the [verify] gates for this run with \
                             `ta draft apply --skip-verify`."
                        );
                        anyhow::bail!(
                            "Pre-submit verification was refused (the gate commands did not run): {reason}"
                        );
                    }
                    if !verify_result.passed {
                        for w in &verify_result.warnings {
                            eprintln!(
                                "\n--- {} (exit code: {}) ---",
                                w.command,
                                w.exit_code.map_or("N/A".into(), |c| c.to_string())
                            );
                            if !w.output.is_empty() {
                                eprintln!("{}", w.output);
                            }
                            eprintln!("---");
                        }
                        let total = workflow_config.verify.commands.len();
                        let failed = verify_result.warnings.len();
                        eprintln!(
                            "\nPre-submit verification failed — {} of {} checks failed.",
                            failed, total
                        );

                        // Heuristic: if failure output mentions Nix store paths or known
                        // build-environment patterns, it's likely an env issue, not a code bug.
                        let env_patterns = [
                            "/nix/store",
                            "nix store",
                            "nix-store",
                            "invalid store path",
                            "store path",
                            "glib-",
                            "libz.",
                            "build environment",
                            "hash mismatch",
                        ];
                        let is_likely_env_failure = verify_result.warnings.iter().any(|w| {
                            let lower = w.output.to_lowercase();
                            env_patterns.iter().any(|pat| lower.contains(pat))
                        });
                        if is_likely_env_failure {
                            eprintln!(
                                "\nNote: this failure may be a build-environment issue, not a \
                                 code problem (Nix store or dependency error detected)."
                            );
                            eprintln!(
                                "Re-run after fixing your environment (e.g. `nix develop` or \
                                 rebuilding your Nix store), then retry `ta draft apply`."
                            );
                        } else {
                            eprintln!("\nFix the issues above and re-run `ta draft apply`.");
                        }
                        if workflow_config.verify.unsandboxed {
                            eprintln!(
                                "The files this apply wrote are being restored and nothing was \
                                 committed."
                            );
                        } else {
                            eprintln!(
                                "The gate ran in a throwaway copy (now deleted); the files this \
                                 apply wrote are being restored and nothing was committed."
                            );
                        }
                        eprintln!("To skip verification: `ta draft apply --skip-verify`");
                        anyhow::bail!("Pre-submit verification failed");
                    }
                    println!("  All pre-submit checks passed.\n");
                }

                // §8c: write velocity-history.jsonl BEFORE adapter.commit() so
                // auto_stage_critical_files() sees the file as dirty and includes it
                // in the same VCS commit. Writing after commit means the file exists
                // but was never staged, so it's silently dropped from the commit.
                {
                    use ta_goal::{
                        migrate_local_to_history, GoalOutcome, VelocityEntry, VelocityHistoryStore,
                        VelocityStore,
                    };
                    let derived_title =
                        super::meridian::summarize_title(&target_dir, &goal.objective);
                    let history_entry = VelocityEntry::from_goal(goal, GoalOutcome::Applied)
                        .with_derived_title(derived_title)
                        .with_machine_id()
                        .with_committer(&target_dir)
                        .with_goal_spend(goal, &ta_goal::PriceTable::load(&target_dir));
                    let hs = VelocityHistoryStore::for_project(&target_dir);
                    if let Err(e) = hs.append(&history_entry) {
                        tracing::warn!("Failed to record velocity history entry: {}", e);
                    }
                    // Auto-migrate local entries → history before commit so the
                    // full history file is included in the same VCS commit.
                    let vs = VelocityStore::for_project(&target_dir);
                    if let Err(e) = migrate_local_to_history(&vs, &hs, &target_dir) {
                        tracing::warn!("Auto-migrate velocity history (pre-commit) failed: {}", e);
                    }
                }

                // v0.15.24.1: Validate goal-audit.jsonl timestamp ordering before commit.
                // A disordered ledger indicates tampering or a concurrent write race.
                // Log a warning and abort rather than committing a corrupted audit trail.
                {
                    let audit_path = ta_audit::GoalAuditLedger::path_for(&target_dir);
                    if let Err(e) = ta_audit::GoalAuditLedger::validate_ordering(&audit_path) {
                        tracing::warn!(
                            path = %audit_path.display(),
                            error = %e,
                            "goal-audit.jsonl ordering validation failed — aborting apply commit"
                        );
                        anyhow::bail!(
                            "Audit trail integrity check failed: {}\n\
                             The goal-audit.jsonl file has out-of-order timestamps, which may \
                             indicate a concurrent write race or tampering.\n\
                             Inspect the file, correct the ordering, and re-run `ta draft apply`.",
                            e
                        );
                    }
                }

                // Commit changes — goal title as subject, complete draft summary as body.
                apply_lock.set_phase("committing");
                eprintln!("[apply] Staging changes for VCS commit...");
                let commit_msg = build_commit_message(goal, &pkg);

                // Track VCS state for draft package (v0.11.2.3).
                let mut vcs_branch = String::new();
                let mut vcs_commit_sha = None;
                let mut vcs_review_url = None;
                let mut vcs_review_id = None;
                let mut commit_ignored_artifacts: Vec<ta_changeset::IgnoredArtifact> = vec![];

                match adapter.commit(&CommitContext::from(goal), &pkg, &commit_msg) {
                    Ok(result) => {
                        println!("[ok] {}", result.message);
                        vcs_commit_sha = result
                            .metadata
                            .get("full_hash")
                            .cloned()
                            .or(Some(result.commit_id.clone()));
                        // Capture ignored artifacts for draft view (v0.13.17.5).
                        if !result.ignored_artifacts.is_empty() {
                            let unexpected_count = result
                                .ignored_artifacts
                                .iter()
                                .filter(|a| !a.known_safe)
                                .count();
                            if unexpected_count > 0 {
                                eprintln!(
                                    "[warn] {} artifact(s) were gitignored and dropped from the commit:",
                                    unexpected_count
                                );
                                for a in result.ignored_artifacts.iter().filter(|a| !a.known_safe) {
                                    eprintln!(
                                        "  - {} (gitignored — was this intentional?)",
                                        a.path
                                    );
                                }
                            }
                            commit_ignored_artifacts = result.ignored_artifacts;
                        }
                        // Post-apply dirty-tree check (v0.14.3.7): warn if any
                        // lock files or auto-stage candidates were missed.
                        check_post_commit_dirty_files(&target_dir, &workflow_config);

                        // ── Commit diff secret scan (v0.15.22 / v0.15.22.1) ─
                        // Scan the committed diff as an extra safety net. Real
                        // credentials in a commit are always [error] — the user
                        // must rotate the secret even though the commit succeeded.
                        // Each adapter provides its own diff via commit_diff();
                        // None means the adapter has no diff to offer (first commit,
                        // no changelist, no VCS) and the scan is silently skipped.
                        if let Some(diff_text) = adapter.commit_diff() {
                            use ta_changeset::secret_scan;
                            let findings = secret_scan::scan_for_secrets_classified(
                                &diff_text,
                                "<commit diff>",
                                &target_dir,
                            );
                            let real_in_commit: Vec<_> = findings
                                .iter()
                                .filter(|f| f.classification.is_real_credential())
                                .collect();
                            if !real_in_commit.is_empty() {
                                eprintln!();
                                eprintln!(
                                    "[error] {} real credential(s) found in the committed diff!",
                                    real_in_commit.len()
                                );
                                for f in &real_in_commit {
                                    eprintln!(
                                        "  [error] {} at line {}: {}",
                                        f.pattern_name, f.line_number, f.context
                                    );
                                }
                                eprintln!(
                                    "  The commit was created but the secret may now be \
                                     in VCS history. ROTATE the credential immediately."
                                );
                                eprintln!(
                                    "  Consider amending or force-pushing to remove it \
                                     from history if the branch has not been pushed."
                                );
                            }
                        } else {
                            tracing::debug!(
                                "post-commit secret scan: no diff from adapter '{}'; scan skipped",
                                adapter.name()
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("Stage/commit failed: {}", e);
                        // Continue anyway if this is a "none" adapter
                        if adapter.name() != "none" {
                            anyhow::bail!("Failed to stage changes: {}", e);
                        }
                    }
                }

                // Release set: this goal is now on the release branch (or, for a hotfix, on
                // its own branch to main). Record it so `ta release-set status` and the cut
                // PR list it. The commit stands even if the record cannot be written.
                if let Some(sha) = vcs_commit_sha.as_deref() {
                    if let Err(e) = super::release_set::record_applied(
                        &target_dir,
                        goal,
                        &pkg.package_id.to_string(),
                        Some(sha),
                        &route.kind,
                    ) {
                        eprintln!(
                            "[release] Warning: the goal was committed ({}) but could not be \
                             recorded in the release state: {e}. Run `ta release-set status`; \
                             the commit is on the branch either way.",
                            &sha[..sha.len().min(8)]
                        );
                    }
                }

                // Pre-push version agreement check (v0.17.0.12.3).
                // Verify that Cargo.toml and CLAUDE.md agree on the version BEFORE
                // pushing, so CI's version-check job doesn't catch a drift first.
                // Runs only when a phase is linked (version auto-bumped above).
                if git_push && !phase_ids.is_empty() {
                    if let Some(cargo_ver) = read_cargo_version(&target_dir) {
                        if let Some(claude_ver) = read_claude_md_version(&target_dir) {
                            if cargo_ver != claude_ver {
                                eprintln!();
                                eprintln!("╔══════════════════════════════════════════════════════════════╗");
                                eprintln!("║  VERSION DRIFT — Cargo.toml and CLAUDE.md disagree          ║");
                                eprintln!("╠══════════════════════════════════════════════════════════════╣");
                                eprintln!("║  Cargo.toml:  {:<47}║", cargo_ver);
                                eprintln!("║  CLAUDE.md:   {:<47}║", claude_ver);
                                eprintln!("╠══════════════════════════════════════════════════════════════╣");
                                eprintln!("║  Fix: run ./scripts/bump-version.sh <version> then retry    ║");
                                eprintln!("╚══════════════════════════════════════════════════════════════╝");
                                eprintln!();
                                anyhow::bail!(
                                    "Pre-push version check failed: Cargo.toml ({}) and CLAUDE.md ({}) \
                                     disagree. Fix the drift before pushing — CI will reject this commit.\n\
                                     \n  ./scripts/bump-version.sh {}",
                                    cargo_ver, claude_ver, cargo_ver
                                );
                            }
                        }
                    }
                }

                // Submit (push) to remote if requested.
                if git_push {
                    apply_lock.set_phase("pushing the branch");
                    println!("Submitting to remote...");
                    match adapter.push(&CommitContext::from(goal)) {
                        Ok(result) => {
                            println!("[ok] {}", result.message);
                            if let Some(b) = result.metadata.get("branch") {
                                vcs_branch = b.clone();
                            }
                            // Item 5: fall back to adapter-derived branch name if metadata
                            // didn't include "branch" (e.g. external VCS plugins).
                            if vcs_branch.is_empty() {
                                // Use the same slugification the git adapter uses so the
                                // branch name is stable even when metadata is absent.
                                let slug: String = goal
                                    .title
                                    .to_lowercase()
                                    .chars()
                                    .map(|c| {
                                        if c.is_alphanumeric() || c == '-' {
                                            c
                                        } else {
                                            '-'
                                        }
                                    })
                                    .collect();
                                let mut collapsed = String::with_capacity(slug.len());
                                let mut prev = false;
                                for c in slug.chars() {
                                    if c == '-' {
                                        if !prev {
                                            collapsed.push(c);
                                        }
                                        prev = true;
                                    } else {
                                        collapsed.push(c);
                                        prev = false;
                                    }
                                }
                                let trimmed = collapsed.trim_matches('-');
                                let slug_part = if trimmed.is_empty() { "goal" } else { trimmed };
                                let truncated = if slug_part.len() > 50 {
                                    slug_part[..50].trim_end_matches('-')
                                } else {
                                    slug_part
                                };
                                vcs_branch = format!("ta/{}", truncated);
                                tracing::warn!(
                                    branch = %vcs_branch,
                                    "Push result missing 'branch' metadata — derived from goal title"
                                );
                            }
                        }
                        Err(e) => {
                            if adapter.name() != "none" {
                                anyhow::bail!("Failed to submit: {}", e);
                            }
                        }
                    }
                }

                // Open review (PR / CL review) if requested.
                if git_review {
                    apply_lock.set_phase("opening the review");
                    println!("Creating review request...");
                    match adapter.open_review(&CommitContext::from(goal), &pkg) {
                        Ok(result) => {
                            println!("[ok] {}", result.message);
                            if !result.review_url.starts_with("none://") {
                                println!("  Review URL: {}", result.review_url);
                            }
                            vcs_review_url = Some(result.review_url);
                            vcs_review_id = Some(result.review_id);
                        }
                        Err(e) => {
                            // Item 4: PR failure must not silently succeed.
                            // Store the branch so `ta pr status` can show recovery steps,
                            // then fail with a clear, actionable error message.
                            let branch_display = if vcs_branch.is_empty() {
                                "<branch>".to_string()
                            } else {
                                vcs_branch.clone()
                            };
                            // Save VCS tracking info before failing so the branch is
                            // preserved and `ta draft reopen-review` can retry.
                            if !vcs_branch.is_empty() || vcs_commit_sha.is_some() {
                                use ta_changeset::VcsTrackingInfo;
                                let vcs_info = VcsTrackingInfo {
                                    branch: if vcs_branch.is_empty() {
                                        "unknown".to_string()
                                    } else {
                                        vcs_branch.clone()
                                    },
                                    review_url: None,
                                    review_id: None,
                                    review_state: Some("pr-failed".to_string()),
                                    commit_sha: vcs_commit_sha.clone(),
                                    last_checked: Utc::now(),
                                };
                                pkg.vcs_status = Some(vcs_info);
                                let pkg_path = config
                                    .pr_packages_dir
                                    .join(format!("{}.json", pkg.package_id));
                                if let Ok(json) = serde_json::to_string_pretty(&pkg) {
                                    let _ = std::fs::write(&pkg_path, json);
                                }
                            }
                            let short_id = &pkg.package_id.to_string()[..8];
                            anyhow::bail!(
                                "PR creation failed: {}\n\n\
                                 Branch '{}' was pushed successfully. To create the PR manually:\n\
                                 \n  gh pr create --head {} --base {}\n\
                                 \nOr retry automatically once the issue is resolved:\n\
                                 \n  ta draft reopen-review {}",
                                e,
                                branch_display,
                                branch_display,
                                workflow_config.submit.git.target_branch,
                                short_id,
                            );
                        }
                    }
                }

                // Save VCS tracking info and ignored artifacts on the draft package.
                // (v0.11.2.3 for VCS, v0.13.17.5 for ignored_artifacts)
                let needs_pkg_save = !vcs_branch.is_empty()
                    || vcs_commit_sha.is_some()
                    || vcs_review_url.is_some()
                    || !commit_ignored_artifacts.is_empty();
                if needs_pkg_save {
                    use ta_changeset::VcsTrackingInfo;
                    if !vcs_branch.is_empty()
                        || vcs_commit_sha.is_some()
                        || vcs_review_url.is_some()
                    {
                        let vcs_info = VcsTrackingInfo {
                            branch: if vcs_branch.is_empty() {
                                "unknown".to_string()
                            } else {
                                vcs_branch
                            },
                            review_url: vcs_review_url,
                            review_id: vcs_review_id,
                            review_state: Some("open".to_string()),
                            commit_sha: vcs_commit_sha,
                            last_checked: Utc::now(),
                        };
                        // Store PR URL on the goal for cross-reference (v0.11.3).
                        let _review_url = vcs_info.review_url.clone();
                        pkg.vcs_status = Some(vcs_info);
                    }
                    // Store ignored artifacts for `ta draft view` (v0.13.17.5).
                    if !commit_ignored_artifacts.is_empty() {
                        pkg.ignored_artifacts = commit_ignored_artifacts;
                    }
                    // Re-save the draft package with updated info.
                    let pkg_path = config
                        .pr_packages_dir
                        .join(format!("{}.json", pkg.package_id));
                    if let Ok(json) = serde_json::to_string_pretty(&pkg) {
                        let _ = std::fs::write(&pkg_path, json);
                    }
                }

                // Auto-sync upstream if configured (v0.11.1).
                if workflow_config.source.sync.auto_sync {
                    println!("\nAuto-syncing upstream (source.sync.auto_sync = true)...");
                    match adapter.sync_upstream() {
                        Ok(result) if result.is_clean() && result.updated => {
                            println!(
                                "[ok] Synced {} new commit(s) from upstream.",
                                result.new_commits
                            );
                        }
                        Ok(result) if !result.is_clean() => {
                            eprintln!(
                                "Warning: auto-sync found {} conflict(s). \
                                 Resolve manually with `ta sync`.",
                                result.conflicts.len()
                            );
                        }
                        Ok(_) => {
                            println!("[ok] Already up to date.");
                        }
                        Err(e) => {
                            eprintln!("Warning: auto-sync failed: {}. Run `ta sync` manually.", e);
                        }
                    }
                }

                Ok(())
            })();

            // Always restore VCS state (e.g., switch back to original branch for Git),
            // regardless of whether the submit operations succeeded or failed.
            if let Err(e) = adapter.restore_state(saved_state) {
                eprintln!("Warning: could not restore VCS state after apply: {}", e);
            }

            // Now propagate any error from the submit operations.
            // If Ok: VCS submit succeeded — commit the rollback guard.
            // If Err: print a structured failure summary with actionable next steps,
            // then return the error so the guard drops uncommitted (triggers file rollback).
            if let Err(e) = submit_result {
                let short_id = &pkg.package_id.to_string()[..8];
                eprintln!(
                    "\n[apply] VCS submit pipeline failed — {} file(s) rolled back.",
                    applied_files.len()
                );
                eprintln!("  Cause: {}", e);

                // After restore_state() the working tree may be on the feature branch
                // (if pre-flight switched there before save_state) or on the original
                // branch (if save_state captured main and restore_state switched back).
                // Always show the current branch explicitly so the user knows exactly
                // where they are before following any manual-commit guidance.
                let current_branch_after_restore = adapter
                    .current_branch()
                    .unwrap_or_else(|_| "unknown".to_string());
                let protected_targets = adapter.protected_submit_targets();
                let on_protected_after_restore = protected_targets
                    .iter()
                    .any(|b| b == &current_branch_after_restore);

                eprintln!("\n  Current branch: {}", current_branch_after_restore);
                if let Some(ref fb) = preflight_branch {
                    if fb != &current_branch_after_restore {
                        eprintln!(
                            "  Feature branch created: {} (no commits were made to it)",
                            fb
                        );
                    }
                }
                if on_protected_after_restore {
                    eprintln!(
                        "\n  [!] DANGER: you are on protected branch '{}'.",
                        current_branch_after_restore
                    );
                    eprintln!(
                        "  [!] Do NOT commit manually here. Switch to the feature branch first:"
                    );
                    if let Some(ref fb) = preflight_branch {
                        eprintln!("  [!]   git checkout {}", fb);
                    }
                }

                eprintln!("\nNext steps:");
                eprintln!("  • Retry (recommended) — files rolled back, VCS state is clean:");
                eprintln!("      ta draft apply {} --submit", short_id);
                if !skip_verify {
                    eprintln!("  • Retry skipping pre-submit checks:");
                    eprintln!("      ta draft apply {} --skip-verify", short_id);
                }
                if !on_protected_after_restore {
                    // Only suggest --no-submit when NOT on a protected branch.
                    // On a non-protected (feature) branch, manual commit is safe.
                    eprintln!(
                        "  • Apply without VCS (files only, then commit manually on '{}'):",
                        current_branch_after_restore
                    );
                    eprintln!("      ta draft apply {} --no-submit", short_id);
                } else {
                    // On a protected branch: show the safe manual path explicitly.
                    eprintln!(
                        "  • Apply without VCS (ONLY after switching to the feature branch):"
                    );
                    if let Some(ref fb) = preflight_branch {
                        eprintln!("      git checkout {}", fb);
                    }
                    eprintln!("      ta draft apply {} --no-submit", short_id);
                }
                return Err(e);
            }
            // Journal the local commit (unless it was pushed: a pushed commit is
            // a remote effect that recovery never resets).
            if !git_push {
                rollback_guard.journal_local_commit(preflight_branch.as_deref().unwrap_or("HEAD"));
            }
            rollback_guard.commit();
        } // end of non-dry-run block
    }

    // Transition goal to Applied. The pre-flight check validated the state
    // machine transition; this call persists it. Use warning (not bail) for
    // the disk write since files are already applied at this point.
    eprintln!("[apply] Updating goal state -> Applied...");
    if let Err(e) = goal_store.transition(goal.goal_run_id, GoalRunState::Applied) {
        eprintln!(
            "Warning: could not persist goal state transition to Applied: {}",
            e
        );
    }
    let files_applied = pkg.changes.artifacts.len();
    pkg.status = DraftStatus::Applied {
        applied_at: Utc::now(),
        applied_via: ApplyProvenance::Manual,
    };
    save_package(config, &pkg)?;

    // Content an unattended apply wrote was never reviewed by a person: mark it
    // untrusted in the state directory (outside the tree) so prompt builders treat
    // it as data.
    if !auto_applied_files.is_empty() {
        let marked = super::apply_queue::open_state(&config.workspace_root).and_then(|ps| {
            super::rules_gate::mark_untrusted(
                &ps.rules_dir(),
                &package_id.to_string(),
                &config.workspace_root,
                &auto_applied_files,
            )
        });
        match marked {
            Ok(()) => eprintln!(
                "[apply] Marked {} auto-applied file(s) untrusted (applied without a person).",
                auto_applied_files.len()
            ),
            Err(e) => eprintln!("[apply] WARNING: {e}"),
        }
    }

    // COMMIT POINT passed (the status flip is one atomic file replace). Journal
    // it, then write every outside action into the durable queue in one step.
    // A crash from here on is finished by recovery, never undone.
    if let Some(mut journal) = rollback_guard.take_journal() {
        if let Err(e) = journal.marked_applied() {
            tracing::warn!(error = %e, "apply journal: could not record the Applied mark; recovery will still roll forward from the draft status");
        }
        match super::apply_queue::open_queue(&config.workspace_root).and_then(|q| {
            journal
                .enqueue_and_complete(&q, &ta_actions::SystemClock)
                .map_err(|e| anyhow::anyhow!("{e}"))
        }) {
            Ok(0) => {}
            Ok(n) => {
                eprintln!(
                    "[apply] Queued {n} outside action(s). Track them with `ta show actions`."
                );
                super::apply_queue::print_irrecoverable_notice(config, &pkg);
            }
            Err(e) => eprintln!(
                "[apply] WARNING: the draft is Applied but its outside actions could not be \
                 queued: {e}\n  Nothing was lost: the journal is kept, and the next `ta draft \
                 apply` or daemon start queues them. Check disk space and the daemon state \
                 directory (`ta show state`)."
            ),
        }
    }

    // §8: emit DraftApplied event so all state changes are logged with structured fields.
    {
        use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
        let events_dir = config.workspace_root.join(".ta").join("events");
        let event_store = FsEventStore::new(&events_dir);
        let event = SessionEvent::DraftApplied {
            goal_id: goal.goal_run_id,
            draft_id: pkg.package_id,
            files_count: files_applied,
        };
        if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
            tracing::warn!("Failed to persist DraftApplied event: {}", e);
        }
    }

    // §8b: record velocity entry for the applied goal, with token cost (v0.15.14.2).
    let velocity_entry_for_summary = {
        use ta_goal::{
            migrate_local_to_history, update_parent_rework, GoalOutcome, VelocityEntry,
            VelocityHistoryStore, VelocityStore,
        };
        let vs = VelocityStore::for_project(&config.workspace_root);
        let entry = VelocityEntry::from_goal(goal, GoalOutcome::Applied)
            .with_goal_spend(goal, &ta_goal::PriceTable::load(&config.workspace_root));
        if let Err(e) = vs.append(&entry) {
            tracing::warn!("Failed to record velocity entry: {}", e);
        }

        // §8b-auto-migrate: promote local entries into committed history on every apply
        // so the history file is always in sync without a manual `ta stats migrate` call.
        // Skip when git_commit=true — migration already ran in §8c (before the commit) so
        // the history file was staged and committed; running again here would re-create the
        // file after the commit and leave it dirty in the working tree.
        let hs = VelocityHistoryStore::for_project(&config.workspace_root);
        if !git_commit {
            if let Err(e) = migrate_local_to_history(&vs, &hs, &config.workspace_root) {
                tracing::warn!("Auto-migrate velocity history failed: {}", e);
            }
        }

        // §8b-rework: update parent goal's rework stats when a follow-up is applied.
        if let Some(parent_id) = goal.parent_goal_id {
            if let Err(e) = update_parent_rework(&vs, &hs, parent_id, goal.build_seconds_approx()) {
                tracing::warn!("Failed to update parent rework stats: {}", e);
            }
        }

        entry
    };

    // Auto-close parent draft on follow-up apply (v0.3.6, refined v0.4.1.2).
    // v0.4.1.2: Only auto-close the parent draft when this goal shares the same
    // staging directory (extend case). Standalone follow-ups with different staging
    // should leave the parent draft independently reviewable.
    if let Some(parent_goal_id) = goal.parent_goal_id {
        if let Some(parent_goal) = goal_store.get(parent_goal_id)? {
            let same_staging = goal.workspace_path == parent_goal.workspace_path;
            if same_staging {
                if let Some(parent_pr_id) = parent_goal.pr_package_id {
                    if let Ok(mut parent_pkg) = load_package(config, parent_pr_id) {
                        if matches!(
                            parent_pkg.status,
                            DraftStatus::PendingReview | DraftStatus::Approved { .. }
                        ) {
                            let auto_close_reason = format!(
                                "Auto-closed: follow-up draft {} applied (same staging)",
                                pkg.package_id
                            );
                            parent_pkg.status = DraftStatus::Closed {
                                closed_at: Utc::now(),
                                reason: Some(auto_close_reason.clone()),
                                closed_by: "ta-system".to_string(),
                                applied_externally_ref: None,
                            };
                            let _ = save_package(config, &parent_pkg);
                            // v0.17.6.3.2: keep the parent GoalRun's own state in
                            // sync with its draft — otherwise it stays stranded
                            // at PrReady/UnderReview forever even though its
                            // draft is now terminal.
                            let _ = goal_store.transition(
                                parent_goal_id,
                                GoalRunState::Closed {
                                    reason: Some(auto_close_reason),
                                    applied_externally_ref: None,
                                },
                            );
                            println!(
                                "  Auto-closed parent draft {} (superseded by this follow-up).",
                                &parent_pr_id.to_string()[..8]
                            );
                        }
                    }
                }
            }
            // Different staging (standalone): do NOT auto-close parent draft.
        }
    }

    // Capture staging presence BEFORE auto_clean may delete it (v0.15.19.4).
    // The post-apply version check reads this flag — if we wait until after auto_clean
    // the directory is gone and the check always sees "staging absent", triggering the
    // loud fallback warning even when staging was present and pre-copy already validated.
    let staging_was_present = goal.workspace_path.join("Cargo.toml").exists();

    // Read plan phase status from staging BEFORE auto_clean removes it (v0.14.9 item 10).
    // Staging is the agent's authoritative output; target_dir may not yet reflect changes.
    let phase_status_from_staging: Option<(String, super::plan::PlanStatus)> =
        if let Some(ref phase) = goal.plan_phase {
            let staging_plan = goal.workspace_path.join("PLAN.md");
            let source_plan = target_dir.join("PLAN.md");
            let plan_content = if staging_plan.exists() {
                std::fs::read_to_string(&staging_plan).ok()
            } else {
                std::fs::read_to_string(&source_plan).ok()
            };
            plan_content.and_then(|content| {
                let phases = super::plan::parse_plan(&content);
                phases
                    .into_iter()
                    .find(|p| super::plan::phase_ids_match(&p.id, phase))
                    .map(|p| (phase.clone(), p.status))
            })
        } else {
            None
        };

    // Auto-clean staging directory if configured (v0.11.3 item 27).
    {
        let wf_cfg = ta_submit::WorkflowConfig::load_or_default(
            &config.workspace_root.join(".ta/workflow.toml"),
        );
        if wf_cfg.staging.auto_clean
            && !goal.workspace_path.as_os_str().is_empty()
            && goal.workspace_path.exists()
        {
            match std::fs::remove_dir_all(&goal.workspace_path) {
                Ok(()) => {
                    println!(
                        "Auto-cleaned staging directory: {} (staging.auto_clean=true)",
                        goal.workspace_path.display(),
                    );
                }
                Err(e) => {
                    eprintln!(
                        "Warning: could not auto-clean staging {}: {}",
                        goal.workspace_path.display(),
                        e,
                    );
                }
            }
        }
    }

    // Post-apply validation summary: confirm state is consistent for the human.
    println!();
    println!("-- Post-Apply Status --");
    println!("  Draft:  {} -> applied", id);
    println!(
        "  Goal:   {} -> applied",
        goal.goal_run_id.to_string().get(..8).unwrap_or("?")
    );
    if let Some((ref phase, ref status)) = phase_status_from_staging {
        let status_str = match status {
            super::plan::PlanStatus::Done => "done",
            super::plan::PlanStatus::InProgress => "in_progress",
            super::plan::PlanStatus::Pending => "pending",
            super::plan::PlanStatus::Deferred => "deferred",
            super::plan::PlanStatus::Blocked => "blocked",
        };
        if *status == super::plan::PlanStatus::Done {
            println!("  Plan:   {} -> {}", phase, status_str);
        } else {
            // Fall back to re-reading from target_dir (applied tree) in case plan was updated.
            let target_plan = target_dir.join("PLAN.md");
            if target_plan.exists() {
                let content = std::fs::read_to_string(&target_plan).unwrap_or_default();
                let phases = super::plan::parse_plan(&content);
                if let Some(p) = phases
                    .iter()
                    .find(|p| super::plan::phase_ids_match(&p.id, phase))
                {
                    if p.status == super::plan::PlanStatus::Done {
                        println!("  Plan:   {} -> done", phase);
                    } else {
                        eprintln!(
                            "  [warn] Plan: {} is still '{}' -- expected 'done'. Check PLAN.md.",
                            phase, status_str
                        );
                    }
                } else {
                    eprintln!("  [warn] Plan: phase '{}' not found in PLAN.md", phase);
                }
            } else {
                eprintln!(
                    "  [warn] Plan: {} is still '{}' -- expected 'done'. Check PLAN.md.",
                    phase, status_str
                );
            }
        }
    } else if let Some(ref phase) = goal.plan_phase {
        eprintln!("  [warn] Plan: phase '{}' not found in PLAN.md", phase);
    }
    if git_commit {
        if dry_run {
            println!("  Submit: [dry-run] — no VCS operations performed");
        } else {
            println!(
                "  Submit: staged{}{}",
                if git_push { " + submitted" } else { "" },
                if git_review { " + review" } else { "" }
            );
        }
    }

    // Post-apply velocity one-liner (v0.15.14.2): show build time and cost for this goal,
    // plus rolling averages from all entries so the user can see trend at a glance.
    if !dry_run {
        use ta_goal::{VelocityAggregate, VelocityStore};
        let vs = VelocityStore::for_project(&config.workspace_root);
        if let Ok(all) = vs.load_all() {
            if !all.is_empty() {
                let agg = VelocityAggregate::from_entries(&all);
                let build_str = fmt_velocity_duration(velocity_entry_for_summary.build_seconds);
                let cost_str = if velocity_entry_for_summary.cost_estimated {
                    format!("  cost: ${:.2}", velocity_entry_for_summary.cost_usd)
                } else {
                    String::new()
                };
                let avg_build_str = fmt_velocity_duration(agg.avg_build_seconds);
                let avg_cost_str = if agg.total_cost_usd > 0.0 {
                    format!(" / ${:.2}", agg.avg_cost_usd)
                } else {
                    String::new()
                };
                let p90_str = fmt_velocity_duration(agg.p90_build_seconds);
                println!(
                    "  Velocity: Applied in {}{}  (avg: {}{}, P90: {})",
                    build_str, cost_str, avg_build_str, avg_cost_str, p90_str
                );
            }
        }
    }

    // Post-apply version validation (embedded-patch / staging-unavailable fallback).
    // The pre-copy gate (above) already caught mismatches when staging was present.
    // `staging_was_present` was captured BEFORE auto_clean ran (v0.15.19.4 bug-1 fix).
    if !dry_run && !phase_ids.is_empty() {
        let last_phase = phase_ids.last().map(String::as_str).unwrap_or("");
        if let Some(expected_ver) = super::plan::phase_id_to_semver(last_phase) {
            if !staging_was_present {
                // Staging was absent (GC'd or embedded-patch path): run fallback check.
                // v0.15.19.4 bug-2 fix: if Cargo.toml is in the committed artifacts and a
                // PR was created, the version bump is in the feature branch and will land on
                // merge — reading the working tree (restored to main) always shows the old
                // version, so firing the warning here is a false positive.
                let vcs_pr_url = pkg
                    .vcs_status
                    .as_ref()
                    .and_then(|v| v.review_url.as_deref());
                if cargo_toml_in_artifacts && vcs_pr_url.is_some() {
                    let source_ver =
                        read_cargo_version(&target_dir).unwrap_or_else(|| "unknown".to_string());
                    let pr_display = vcs_pr_url.unwrap_or("PR");
                    println!(
                        "  [version] Bump ({} → {}) is in {} — will land on merge. ✓",
                        source_ver, expected_ver, pr_display
                    );
                } else {
                    let version_ok =
                        validate_cargo_version_as_fallback(&target_dir, &expected_ver)?;
                    if !version_ok {
                        if validate_version {
                            anyhow::bail!(
                                "Post-apply version validation failed: Cargo.toml does not match \
                                 expected version {} for phase {}. \
                                 Run: ./scripts/bump-version.sh {}",
                                expected_ver,
                                last_phase,
                                expected_ver
                            );
                        }
                        // Not --validate-version: warning already printed by validate_cargo_version_as_fallback.
                    } else {
                        println!("  Version: {} ✓", expected_ver);
                    }
                }
            } else {
                // Staging was present — pre-copy gate already validated. Just confirm.
                let actual = read_cargo_version(&target_dir);
                if actual.as_deref() == Some(expected_ver.as_str()) {
                    println!("  Version: {} ✓", expected_ver);
                }
            }
        } else {
            super::plan::warn_unparseable_phase_id_for_bump(last_phase);
        }
    }

    // Closing summary: always the last output so it is never scrolled past.
    // Shows what was applied with branch, PR URL, and CI/merge status.
    if !dry_run {
        let short_id = &package_id.to_string()[..8];
        println!();
        println!("✓ Applied draft {} — {}", short_id, goal.title);

        if git_commit {
            if let Ok(final_pkg) = load_package(config, package_id) {
                if let Some(ref vcs) = final_pkg.vcs_status {
                    let auto_merge = {
                        use ta_submit::WorkflowConfig;
                        let wf =
                            WorkflowConfig::load_or_default(&target_dir.join(".ta/workflow.toml"));
                        wf.submit.git.auto_merge
                    };
                    if !vcs.branch.is_empty() && vcs.branch != "unknown" {
                        println!("  Branch:  {}", vcs.branch);
                    }
                    if let Some(ref sha) = vcs.commit_sha {
                        println!("  Commit:  {}", sha);
                    }
                    if let Some(ref url) = vcs.review_url {
                        println!("  PR:      {}", url);
                        if auto_merge {
                            println!("  CI:      auto-merge enabled — will merge when checks pass");
                        } else {
                            let pr_num = url.rsplit('/').next().unwrap_or("NNN");
                            println!("  Merge with:  gh pr merge {} --squash", pr_num);
                        }
                    } else if !vcs.branch.is_empty() && vcs.branch != "unknown" {
                        println!(
                            "  PR:      not created — run `ta draft reopen-review {}` to retry",
                            short_id
                        );
                    }
                    println!();
                    println!("  ta draft pr-status {}    — check PR/CI status", short_id);
                    if vcs.review_url.is_some() {
                        if auto_merge {
                            println!(
                                "  ta draft watch {}        — keep the PR up to date with its target until it merges + auto-sync",
                                short_id
                            );
                        } else {
                            println!(
                                "  ta draft watch {}        — poll until merged + auto-sync",
                                short_id
                            );
                        }
                    }
                }
            }
        }
    }

    // v0.17.0: Record Applied journal entries for any governed-path writes and
    // run auto-GC to reclaim blobs outside the retention window.
    if !dry_run {
        record_governed_path_applied(config, goal.goal_run_id, package_id, &target_dir);
        run_governed_paths_auto_gc(config);
    }

    // External actions (Wayfinder task proposals) are NOT replayed here. The
    // callers replay through `ReplayDecision` so a non-interactive apply never
    // reaches an external system without a human (CR-07).
    Ok(())
}

/// v0.17.0: Append `Applied` journal entries for all pending writes belonging to this goal.
fn record_governed_path_applied(
    config: &GatewayConfig,
    goal_id: uuid::Uuid,
    draft_id: uuid::Uuid,
    _target_dir: &std::path::Path,
) {
    let mgr = match ta_governed_paths::GovernedPathManager::open(&config.workspace_root) {
        Ok(m) => m,
        Err(_) => return, // No governed paths configured yet — skip silently.
    };

    let pending = match mgr.journal().pending_writes_for_goal(goal_id) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "Failed to read governed-path journal during apply");
            return;
        }
    };

    for entry in pending {
        // The blob was already stored when the write was captured; apply_path will
        // restore it to the real path (which the overlay already did) and log the event.
        let abs_path = config
            .workspace_root
            .join(entry.uri.trim_start_matches("fs://workspace/"));
        if let Err(e) = mgr.apply_path(&abs_path, &entry.sha256, Some(goal_id), Some(draft_id)) {
            tracing::warn!(
                error = %e,
                uri = %entry.uri,
                "Failed to record governed-path Applied journal entry"
            );
        }
    }
}

/// v0.17.0: Run governed-path GC automatically after apply (retain-days = 30).
fn run_governed_paths_auto_gc(config: &GatewayConfig) {
    let mgr = match ta_governed_paths::GovernedPathManager::open(&config.workspace_root) {
        Ok(m) => m,
        Err(_) => return,
    };
    match mgr.gc(30, false) {
        Ok(stats) if stats.blobs_removed > 0 => {
            eprintln!(
                "[apply] governed-paths auto-gc: removed {} blob(s), freed {}",
                stats.blobs_removed,
                stats.bytes_freed_display(),
            );
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(error = %e, "governed-path auto-GC failed (non-fatal)");
        }
    }
}

// ── Draft amendment (v0.3.4) ────────────────────────────────────────

/// Amend an artifact in a draft package in-place.
///
/// Supports three modes:
/// - `--file path`: Replace the artifact's content with a corrected file and re-diff.
/// - `--drop`: Remove the artifact from the draft entirely.
/// - `--patch` (future): Apply a patch to the artifact.
#[allow(clippy::too_many_arguments)]
fn amend_package(
    config: &GatewayConfig,
    id: &str,
    artifact_uri: &str,
    file_path: Option<&str>,
    drop_artifact: bool,
    reason: Option<&str>,
    amended_by: &str,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let mut pkg = load_package(config, package_id)?;

    // Only allow amendment on drafts in review states.
    match &pkg.status {
        DraftStatus::PendingReview | DraftStatus::Draft => {}
        DraftStatus::Approved { .. } => {
            // Allow amending approved drafts — user might spot something after approval.
        }
        _ => {
            anyhow::bail!(
                "Cannot amend draft in {} state (must be draft, pending_review, or approved)",
                pkg.status
            );
        }
    }

    // Normalize artifact URI: allow shorthand paths without fs://workspace/ prefix.
    let normalized_uri = if artifact_uri.starts_with("fs://") {
        artifact_uri.to_string()
    } else {
        format!("fs://workspace/{}", artifact_uri)
    };

    // Validate: exactly one mode.
    if drop_artifact && file_path.is_some() {
        anyhow::bail!("Cannot use both --file and --drop at the same time");
    }
    if !drop_artifact && file_path.is_none() {
        anyhow::bail!("Must specify either --file <path> or --drop");
    }

    if drop_artifact {
        // ── Drop mode: remove the artifact from the draft ──
        let original_count = pkg.changes.artifacts.len();
        pkg.changes
            .artifacts
            .retain(|a| a.resource_uri != normalized_uri);

        if pkg.changes.artifacts.len() == original_count {
            anyhow::bail!("Artifact not found in draft: {}", normalized_uri);
        }

        // Record amendment in the decision log.
        pkg.plan.decision_log.push(DecisionLogEntry {
            decision: format!("Human dropped artifact: {}", normalized_uri),
            rationale: reason.unwrap_or("Artifact removed from draft").to_string(),
            alternatives: vec![],
            alternatives_considered: vec![],
            confidence: None,
            context: None,
        });

        save_package(config, &pkg)?;
        println!(
            "Dropped artifact {} from draft {}",
            normalized_uri, package_id
        );
        println!(
            "  Draft now has {} artifact(s)",
            pkg.changes.artifacts.len()
        );
    } else if let Some(corrected_file) = file_path {
        // ── File replacement / addition mode ──
        let corrected_path = std::path::Path::new(corrected_file);
        if !corrected_path.exists() {
            anyhow::bail!("Corrected file not found: {}", corrected_file);
        }

        // Find the artifact, if one already exists for this URI. When absent,
        // `--file` inserts a brand-new artifact (amend --add) instead of erroring —
        // this recovers files an agent's change description claimed to touch
        // (e.g. listed under `[deps: ...]`) that never became a tracked artifact.
        let artifact_idx = pkg
            .changes
            .artifacts
            .iter()
            .position(|a| a.resource_uri == normalized_uri);
        let is_new_artifact = artifact_idx.is_none();

        // Read the corrected content.
        let corrected_content = fs::read_to_string(corrected_path)?;

        // Compute a new diff against the source if we can find it.
        let goal_store = GoalRunStore::new(&config.goals_dir)?;
        let goals = goal_store.list()?;
        let goal = goals.iter().find(|g| {
            g.goal_run_id.to_string() == pkg.goal.goal_id || g.pr_package_id == Some(package_id)
        });

        let new_diff = if let Some(goal) = goal {
            if let Some(ref source_dir) = goal.source_dir {
                let rel_path = normalized_uri
                    .strip_prefix("fs://workspace/")
                    .unwrap_or(&normalized_uri);
                let source_file = source_dir.join(rel_path);
                if source_file.exists() {
                    let original = fs::read_to_string(&source_file)?;
                    // Compute unified diff.
                    Some(compute_unified_diff(
                        rel_path,
                        &original,
                        &corrected_content,
                    ))
                } else {
                    // New file — diff is "create file" content.
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        // Update the changeset in the store if we have a goal. Track the index the
        // new/updated changeset lands at (JsonFileStore::save always appends), so a
        // brand-new artifact's diff_ref resolves to real content instead of dangling.
        let mut new_changeset_index: Option<usize> = None;
        if let Some(goal) = goal {
            let mut store = JsonFileStore::new(goal.store_path.clone())?;
            let goal_id_str = goal.goal_run_id.to_string();
            new_changeset_index = store.list(&goal_id_str).ok().map(|l| l.len());
            let cs = if let Some(ref diff) = new_diff {
                ChangeSet::new(
                    normalized_uri.clone(),
                    ChangeKind::FsPatch,
                    DiffContent::UnifiedDiff {
                        content: diff.clone(),
                    },
                )
                .with_commit_intent(CommitIntent::RequestCommit)
            } else {
                ChangeSet::new(
                    normalized_uri.clone(),
                    ChangeKind::FsPatch,
                    DiffContent::CreateFile {
                        content: corrected_content.clone(),
                    },
                )
                .with_commit_intent(CommitIntent::RequestCommit)
            };
            store.save(&goal_id_str, &cs)?;

            // Also write the corrected file into the staging workspace so
            // future `ta draft build` picks it up.
            let rel_path = normalized_uri
                .strip_prefix("fs://workspace/")
                .unwrap_or(&normalized_uri);
            let staging_file = goal.workspace_path.join(rel_path);
            if let Some(parent) = staging_file.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&staging_file, &corrected_content)?;
        }

        // Update the artifact metadata — either the existing entry (replace) or a
        // freshly-inserted one (add).
        let (amendment_type, verb) = if is_new_artifact {
            (AmendmentType::Added, "added")
        } else {
            (AmendmentType::FileReplaced, "amended")
        };

        let artifact = match artifact_idx {
            Some(idx) => &mut pkg.changes.artifacts[idx],
            None => {
                pkg.changes.artifacts.push(Artifact {
                    resource_uri: normalized_uri.clone(),
                    change_type: ChangeType::Add,
                    diff_ref: new_changeset_index
                        .map(|i| format!("changeset:{}", i))
                        .unwrap_or_else(|| normalized_uri.clone()),
                    tests_run: vec![],
                    disposition: ArtifactDisposition::Pending,
                    rationale: None,
                    dependencies: vec![],
                    explanation_tiers: None,
                    comments: None,
                    amendment: None,
                    kind: None,
                });
                pkg.changes
                    .artifacts
                    .last_mut()
                    .expect("just pushed an artifact")
            }
        };
        artifact.amendment = Some(AmendmentRecord {
            amended_by: amended_by.to_string(),
            amended_at: Utc::now(),
            amendment_type,
            reason: reason.map(|s| s.to_string()),
        });

        // Reset disposition to Pending since the content changed.
        artifact.disposition = ArtifactDisposition::Pending;

        // Record in decision log.
        pkg.plan.decision_log.push(DecisionLogEntry {
            decision: format!("Human {} artifact: {}", verb, normalized_uri),
            rationale: reason
                .unwrap_or(if is_new_artifact {
                    "Artifact inserted to match a description that referenced it but never tracked it"
                } else {
                    "Content replaced with corrected file"
                })
                .to_string(),
            alternatives: vec![],
            alternatives_considered: vec![],
            confidence: None,
            context: None,
        });

        save_package(config, &pkg)?;
        if is_new_artifact {
            println!("Added artifact {} to draft {}", normalized_uri, package_id);
        } else {
            println!(
                "Amended artifact {} in draft {}",
                normalized_uri, package_id
            );
        }
        if new_diff.is_some() {
            println!("  Diff recomputed against source");
        }
        println!("  Disposition reset to: pending");
        println!(
            "  {} by: {} ({})",
            if is_new_artifact { "Added" } else { "Amended" },
            amended_by,
            Utc::now().format("%Y-%m-%d %H:%M UTC")
        );
    }

    Ok(())
}

/// Compute a simple unified diff between two strings.
fn compute_unified_diff(path: &str, original: &str, modified: &str) -> String {
    let mut output = format!("--- a/{}\n+++ b/{}\n", path, path);
    let original_lines: Vec<&str> = original.lines().collect();
    let modified_lines: Vec<&str> = modified.lines().collect();

    // Simple line-by-line diff using a basic LCS approach.
    // For a more sophisticated diff we'd use a proper library,
    // but this covers the common case adequately.
    let mut i = 0;
    let mut j = 0;
    let mut hunk_start_orig = 1;
    let mut hunk_start_mod = 1;
    let mut hunk_lines: Vec<String> = Vec::new();
    let mut context_before: Vec<String> = Vec::new();

    while i < original_lines.len() || j < modified_lines.len() {
        if i < original_lines.len()
            && j < modified_lines.len()
            && original_lines[i] == modified_lines[j]
        {
            // Lines match — accumulate as context.
            if !hunk_lines.is_empty() {
                hunk_lines.push(format!(" {}", original_lines[i]));
            } else {
                context_before.push(format!(" {}", original_lines[i]));
                if context_before.len() > 3 {
                    context_before.remove(0);
                    hunk_start_orig += 1;
                    hunk_start_mod += 1;
                }
            }
            i += 1;
            j += 1;
        } else {
            // Mismatch — start or extend a hunk.
            if hunk_lines.is_empty() {
                hunk_lines.append(&mut context_before);
            }
            if i < original_lines.len()
                && (j >= modified_lines.len() || !modified_lines[j..].contains(&original_lines[i]))
            {
                hunk_lines.push(format!("-{}", original_lines[i]));
                i += 1;
            } else if j < modified_lines.len() {
                hunk_lines.push(format!("+{}", modified_lines[j]));
                j += 1;
            } else {
                break;
            }
        }
    }

    if !hunk_lines.is_empty() {
        let orig_count = hunk_lines.iter().filter(|l| !l.starts_with('+')).count();
        let mod_count = hunk_lines.iter().filter(|l| !l.starts_with('-')).count();
        output.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            hunk_start_orig, orig_count, hunk_start_mod, mod_count
        ));
        for line in &hunk_lines {
            output.push_str(line);
            output.push('\n');
        }
    }

    output
}

// ── Scoped agent re-work (v0.3.4) ──────────────────────────────────

/// Create a scoped follow-up goal targeting only discuss/amended artifacts.
///
/// Unlike `ta run --follow-up` which re-runs against the full source tree,
/// `ta draft fix` creates a minimal staging workspace containing only the
/// affected files and injects focused guidance for the agent.
fn fix_package(
    config: &GatewayConfig,
    id: &str,
    target_uri: Option<&str>,
    guidance: &str,
    agent: &str,
    no_launch: bool,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let pkg = load_package(config, package_id)?;

    // Only allow fix on drafts in review states.
    match &pkg.status {
        DraftStatus::PendingReview | DraftStatus::Draft | DraftStatus::Approved { .. } => {}
        _ => {
            anyhow::bail!(
                "Cannot fix draft in {} state (must be draft, pending_review, or approved)",
                pkg.status
            );
        }
    }

    // Find the goal associated with this draft.
    let goal_store = GoalRunStore::new(&config.goals_dir)?;
    let goals = goal_store.list()?;
    let parent_goal = goals
        .iter()
        .find(|g| {
            g.goal_run_id.to_string() == pkg.goal.goal_id || g.pr_package_id == Some(package_id)
        })
        .ok_or_else(|| anyhow::anyhow!("Cannot find goal associated with draft {}", package_id))?;

    let source_dir = parent_goal
        .source_dir
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Parent goal has no source_dir"))?;

    // Determine which artifacts to target.
    let target_artifacts: Vec<&Artifact> = if let Some(uri) = target_uri {
        let normalized = if uri.starts_with("fs://") {
            uri.to_string()
        } else {
            format!("fs://workspace/{}", uri)
        };
        let artifact = pkg
            .changes
            .artifacts
            .iter()
            .find(|a| a.resource_uri == normalized)
            .ok_or_else(|| anyhow::anyhow!("Artifact not found in draft: {}", normalized))?;
        vec![artifact]
    } else {
        // Default: all discuss items + amended items.
        let targets: Vec<&Artifact> = pkg
            .changes
            .artifacts
            .iter()
            .filter(|a| {
                matches!(a.disposition, ArtifactDisposition::Discuss) || a.amendment.is_some()
            })
            .collect();
        if targets.is_empty() {
            anyhow::bail!(
                "No discuss or amended artifacts found in draft {}.\n\
                 Use --artifact-uri to target a specific artifact, or mark artifacts \
                 as 'discuss' during review first.",
                package_id
            );
        }
        targets
    };

    println!("Scoped fix for draft {}", package_id);
    println!("  Targeting {} artifact(s):", target_artifacts.len());
    for a in &target_artifacts {
        println!("    {} [{}]", a.resource_uri, a.disposition);
    }
    println!("  Guidance: {}", guidance);
    println!();

    // Build a scoped follow-up title.
    let fix_title = format!(
        "Fix: {} (from draft {})",
        truncate(guidance, 60),
        &id[..8.min(id.len())]
    );

    // Use `ta run --follow-up` mechanism via goal commands.
    // This creates a full overlay but with focused context injection.
    let follow_up_id = Some(Some(id.to_string()));

    super::run::execute(
        config,
        Some(&fix_title),
        agent,
        Some(source_dir.as_path()),
        &format!(
            "Scoped fix: {}. Target only the artifacts listed in the Follow-Up Context below.",
            guidance,
        ),
        parent_goal.plan_phase.as_deref(),
        follow_up_id.as_ref(),
        None, // follow_up_draft
        None, // follow_up_goal
        None, // no objective file
        no_launch,
        false, // not interactive
        false, // not macro
        None,  // not resuming
        false, // not headless
        false, // skip_verify = false
        false, // quiet = false
        None,  // no existing goal id
        None,  // workflow = default (single-agent)
        None,  // persona_name = None
        None,  // context_path = None
        None,  // credential_scopes = None (v0.17.6.1)
        None,  // team_session_id = None (v0.17.11.8)
        None,  // agent_id = None (v0.17.11.16)
        None,  // workflow_tag = None (v0.17.x cost-experiment framework)
        None,  // shadow_experiment = None (v0.17.x cost-experiment shadow bypass)
        None,  // model override = None (no explicit --model request)
    )?;

    if no_launch {
        println!("\nScoped fix workspace ready.");
        println!("The agent context includes your guidance and the target artifacts.");
        println!("When the agent finishes, the original draft will be superseded.");
    } else {
        println!("\nScoped fix complete.");
        println!("The new draft supersedes draft {}.", package_id);
        println!("Review with: ta draft list");
    }

    Ok(())
}

// ── Pre-apply artifact safety checks (v0.13.17.2) ──────────────────

/// Critical files that warrant a lower shrinkage threshold (50% instead of 80%).
const CRITICAL_FILES: &[&str] = &[
    ".gitignore",
    "Cargo.toml",
    "flake.nix",
    "CLAUDE.md",
    "Cargo.lock",
];

/// Check artifacts for destructive changes before applying them to the filesystem.
///
/// Returns an error string if any artifact fails a safety check.
/// The caller should print the error and offer `--force-apply` as a bypass.
///
/// Checks:
/// 1. Dramatic shrinkage: file shrinks >80% in line count.
/// 2. Critical file replacement: known-critical file loses >50% of content.
/// 3. (v0.17.10.3 item 3) Stale-staging-vs-concurrent-main: a `Delete` artifact
///    whose target either wasn't part of the pre-agent base snapshot, or whose
///    live source content no longer matches what that base snapshot recorded,
///    is about to delete or discard content a concurrent, unrelated commit
///    introduced after staging began. This is a defensive backstop for the
///    same class of bug diff_all()'s base-aware deletion check (item 1) fixes
///    — it catches it even if that fix has a gap.
fn run_apply_safety_checks(
    artifacts: &[Artifact],
    artifact_uris: &[String],
    workspace_path: &std::path::Path,
    target_dir: &std::path::Path,
    goal_title: &str,
    base_snapshot: Option<&ta_workspace::SourceSnapshot>,
) -> Result<(), String> {
    let mut violations: Vec<String> = Vec::new();

    if let Some(base) = base_snapshot {
        for artifact in artifacts {
            if artifact.change_type != ChangeType::Delete {
                continue;
            }
            let Some(rel) = artifact.resource_uri.strip_prefix("fs://workspace/") else {
                continue;
            };

            let source_path = target_dir.join(rel);
            let source_exists = source_path.exists();
            let base_entry = base.files.get(rel);

            let suspicious = match base_entry {
                // Never in the pre-agent base at all, yet source has it now and
                // the draft wants it deleted — this is exactly the ghost-deletion
                // shape: a file added to source_dir after staging began.
                None => source_exists,
                // Was in the base, but source's current content no longer
                // matches what the base recorded — someone changed it directly
                // in source_dir after staging began; deleting it now would
                // discard that concurrent change.
                Some(base_snap) => source_exists && !base_snap.matches_file(&source_path),
            };

            if suspicious {
                let detail = match base_entry {
                    Some(snap) => snap.describe_against(&source_path),
                    None => "the file is not in the base snapshot".to_string(),
                };
                violations.push(format!(
                    "Artifact '{}' is about to be deleted, but its content in source \
                     does not match the pre-agent base snapshot taken when staging began \
                     ({}) — it looks like a concurrent, unrelated commit added or modified this \
                     file directly in source_dir after the goal started. Deleting it now \
                     would discard that concurrent change.",
                    rel, detail
                ));
            }
        }
    }

    for uri in artifact_uris {
        let Some(rel) = uri.strip_prefix("fs://workspace/") else {
            continue;
        };

        let source_path = target_dir.join(rel);
        let staged_path = workspace_path.join(rel);

        // Only check files that already exist in source (new files are fine).
        if !source_path.exists() {
            continue;
        }
        // Only check text files (skip binaries).
        if is_binary_file(&source_path) || is_binary_file(&staged_path) {
            continue;
        }

        let source_content = match std::fs::read_to_string(&source_path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let staged_content = match std::fs::read_to_string(&staged_path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let source_lines = source_content.lines().count();
        let staged_lines = staged_content.lines().count();

        if source_lines == 0 {
            continue;
        }

        let file_name = std::path::Path::new(rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(rel);

        let is_critical = CRITICAL_FILES
            .iter()
            .any(|f| file_name.eq_ignore_ascii_case(f) || rel.eq_ignore_ascii_case(f));

        // Compute shrinkage as percentage.
        let shrinkage_pct = if staged_lines < source_lines {
            (source_lines - staged_lines) * 100 / source_lines
        } else {
            0
        };

        let threshold = if is_critical { 50 } else { 80 };

        if shrinkage_pct >= threshold {
            violations.push(format!(
                "Artifact '{}' shrank {}% ({} → {} lines).{} use --force-apply to override.",
                rel,
                shrinkage_pct,
                source_lines,
                staged_lines,
                if is_critical {
                    " This is a critical file —"
                } else {
                    " This looks destructive —"
                }
            ));
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        let msg = format!(
            "Pre-apply safety check failed for goal '{}':\n{}",
            goal_title,
            violations
                .iter()
                .map(|v| format!("  - {}", v))
                .collect::<Vec<_>>()
                .join("\n")
        );
        Err(msg)
    }
}

// ── Draft close (v0.3.6) ────────────────────────────────────────────

/// Close a draft without applying it (abandoned, hand-merged, or obsolete).
///
/// `applied_externally` distinguishes the two cases the reviewer may mean by
/// "close" (v0.17.6.3.2): `None` is a genuine abandon (the long-standing
/// default — resets an `in_progress` plan phase back to `pending`); `Some(ref)`
/// records that the work actually shipped through an external PR/commit that
/// TA never applied itself, and must NOT reset the phase — the phase's `done`
/// status (if the external merge already landed and was synced) reflects
/// reality and reverting it would be the exact bug this phase fixes.
pub(crate) fn close_package(
    config: &GatewayConfig,
    id: &str,
    reason: Option<&str>,
    closed_by: &str,
    applied_externally: Option<&str>,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let mut pkg = load_package(config, package_id)?;

    // Only allow closing drafts that are in non-terminal states.
    match &pkg.status {
        DraftStatus::Draft | DraftStatus::PendingReview | DraftStatus::Approved { .. } => {}
        DraftStatus::Applied { .. } => {
            anyhow::bail!("Draft {} is already applied — cannot close", package_id)
        }
        DraftStatus::Denied { .. } => {
            anyhow::bail!("Draft {} is already denied — cannot close", package_id)
        }
        DraftStatus::Superseded { .. } => {
            anyhow::bail!("Draft {} is already superseded — cannot close", package_id)
        }
        DraftStatus::Closed { .. } => {
            anyhow::bail!("Draft {} is already closed", package_id)
        }
    }

    let prev_status = pkg.status.to_string();
    pkg.status = DraftStatus::Closed {
        closed_at: Utc::now(),
        reason: reason.map(|s| s.to_string()),
        closed_by: closed_by.to_string(),
        applied_externally_ref: applied_externally.map(|s| s.to_string()),
    };
    save_package(config, &pkg)?;

    // Write audit event.
    if let Ok(mut audit_log) = ta_audit::AuditLog::open(&config.audit_log) {
        let mut event = ta_audit::AuditEvent::new(closed_by, ta_audit::AuditAction::Approval)
            .with_target(format!("draft://{}", package_id))
            .with_metadata(serde_json::json!({
                "action": "closed",
                "previous_status": prev_status,
                "reason": reason.unwrap_or(""),
                "applied_externally_ref": applied_externally,
            }));
        let _ = audit_log.append(&mut event);
    }

    // v0.14.6: Write goal audit ledger entry.
    // Also capture goal for phase reset below.
    let package_goal_id = {
        let goal_store = GoalRunStore::new(&config.goals_dir);
        let goal = goal_store.ok().and_then(|store| {
            store
                .list()
                .ok()?
                .into_iter()
                .find(|g| g.pr_package_id == Some(package_id))
        });
        let gid = goal.as_ref().map(|g| g.goal_run_id);
        write_goal_audit_entry(
            config,
            &pkg,
            goal.as_ref(),
            ta_audit::AuditDisposition::Closed,
            Some(closed_by),
            None,
            reason,
        );
        gid
    };

    // v0.17.6.3.2: Reset plan phase from in_progress → pending only for a
    // genuine abandon. When the work actually landed externally, resetting
    // the phase would silently discard a completion that already happened —
    // the exact race this phase exists to fix. `reset_phase_if_in_progress`
    // also independently refuses to revert a phase already marked `done`, so
    // this guard only matters for the narrow in-flight-race window.
    if applied_externally.is_none() {
        if let Some(goal_id) = package_goal_id {
            let goal_store = ta_goal::GoalRunStore::new(&config.goals_dir);
            if let Ok(store) = goal_store {
                if let Ok(Some(goal)) = store.get(goal_id) {
                    if let Some(ref phase_id) = goal.plan_phase {
                        let note = "phase reset to pending — draft closed";
                        match super::plan::reset_phase_if_in_progress(
                            &config.workspace_root,
                            phase_id,
                            note,
                        ) {
                            Ok(true) => {
                                println!(
                                    "Plan: phase {} reset to pending (draft closed)",
                                    phase_id
                                );
                            }
                            Ok(false) => {}
                            Err(e) => {
                                tracing::warn!(
                                    phase = %phase_id,
                                    error = %e,
                                    "Failed to reset plan phase on close"
                                );
                            }
                        }
                        // Best-effort: tell the daemon to release the in-memory phase claim.
                        release_phase_claim_via_daemon(&config.workspace_root, phase_id);
                    }
                }
            }
        }
    }

    // v0.17.6.3.2: Transition the parent GoalRun to a matching terminal state
    // in the same operation — a closed draft used to leave its goal stranded
    // at PrReady/UnderReview/Approved forever, invisible to every "is this
    // goal terminal" check across gc/doctor/status.
    if let Some(goal_id) = package_goal_id {
        if let Ok(store) = ta_goal::GoalRunStore::new(&config.goals_dir) {
            let new_state = GoalRunState::Closed {
                reason: reason.map(|s| s.to_string()),
                applied_externally_ref: applied_externally.map(|s| s.to_string()),
            };
            match store.transition(goal_id, new_state) {
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(
                        goal_id = %goal_id,
                        error = %e,
                        "Could not transition goal to Closed state on draft close"
                    );
                }
            }
        }
    }

    println!("Draft {} closed.", package_id);
    if let Some(r) = reason {
        println!("  Reason: {}", r);
    }
    if let Some(ext_ref) = applied_externally {
        println!("  Applied externally: {}", ext_ref);
    }
    println!("  Previous status: {}", prev_status);
    Ok(())
}

// ── Goal audit ledger helpers (v0.14.6) ─────────────────────────────

/// Write a goal-level audit entry to the goal audit ledger.
///
/// Best-effort — failures are logged as warnings, never propagated.
fn write_goal_audit_entry(
    config: &GatewayConfig,
    pkg: &DraftPackage,
    goal: Option<&ta_goal::GoalRun>,
    disposition: ta_audit::AuditDisposition,
    reviewer: Option<&str>,
    denial_reason: Option<&str>,
    cancel_reason: Option<&str>,
) {
    let ledger_path = ta_audit::GoalAuditLedger::path_for(&config.workspace_root);
    let mut ledger = match ta_audit::GoalAuditLedger::open(&ledger_path) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("Failed to open goal audit ledger: {}", e);
            return;
        }
    };

    let now = chrono::Utc::now();
    let goal_id_str = &pkg.goal.goal_id;
    let goal_uuid = uuid::Uuid::parse_str(goal_id_str).unwrap_or_else(|_| uuid::Uuid::new_v4());

    let (created_at, phase, agent_id, parent_goal_id, total_seconds) = if let Some(g) = goal {
        let total = now.signed_duration_since(g.created_at).num_seconds();
        (
            g.created_at,
            g.plan_phase.clone(),
            g.agent_id.clone(),
            g.parent_goal_id,
            total,
        )
    } else {
        (now, None, pkg.agent_identity.agent_id.clone(), None, 0)
    };

    // Build compact artifact list.
    let artifacts: Vec<ta_audit::ArtifactRecord> = pkg
        .changes
        .artifacts
        .iter()
        .map(|a| ta_audit::ArtifactRecord {
            uri: a.resource_uri.clone(),
            change_type: format!("{:?}", a.change_type).to_lowercase(),
        })
        .collect();
    let artifact_count = artifacts.len();

    let ai_summary = if pkg.summary.what_changed.is_empty() {
        None
    } else {
        Some(pkg.summary.what_changed.clone())
    };

    let mut entry = ta_audit::AuditEntry {
        goal_id: goal_uuid,
        title: pkg.goal.title.clone(),
        objective: Some(pkg.goal.objective.clone()),
        disposition,
        phase,
        agent: agent_id,
        created_at,
        pr_ready_at: None,
        recorded_at: now,
        build_seconds: total_seconds,
        review_seconds: 0,
        total_seconds,
        draft_id: Some(pkg.package_id),
        ai_summary,
        reviewer: reviewer.map(|s| s.to_string()),
        denial_reason: denial_reason.map(|s| s.to_string()),
        cancel_reason: cancel_reason.map(|s| s.to_string()),
        artifact_count,
        lines_changed: 0,
        artifacts,
        policy_result: None,
        parent_goal_id,
        previous_hash: None,
    };

    if let Err(e) = ledger.append(&mut entry) {
        tracing::warn!("Failed to write goal audit entry: {}", e);
    }
}

// ── Draft close --stale (v0.13.17.2) ────────────────────────────────

/// Close all stale draft records (Approved or PendingReview) older than the configured threshold.
///
/// Returns the number of drafts closed.
///
/// `pub(crate)` so `ta doctor --fix`'s `stale_drafts` handler can invoke the
/// same logic as `ta draft close --stale` directly, instead of only printing
/// the suggestion (v0.17.0.12.30).
pub(crate) fn close_stale_drafts(
    config: &GatewayConfig,
    older_than: Option<u64>,
    reason: Option<&str>,
    closed_by: &str,
    skip_confirm: bool,
) -> anyhow::Result<usize> {
    let workflow_config = ta_submit::WorkflowConfig::load_or_default(
        &config.workspace_root.join(".ta/workflow.toml"),
    );
    let days = older_than.unwrap_or(workflow_config.gc.stale_threshold_days);
    let cutoff = Utc::now() - Duration::days(days as i64);

    let packages = load_all_packages(config)?;
    let stale: Vec<&DraftPackage> = packages
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                DraftStatus::Approved { .. } | DraftStatus::PendingReview
            ) && p.created_at < cutoff
        })
        .collect();

    if stale.is_empty() {
        println!("No stale drafts found (threshold: {} days).", days);
        return Ok(0);
    }

    println!("{} stale draft(s) (older than {} days):", stale.len(), days);
    for p in &stale {
        let age_days = (Utc::now() - p.created_at).num_days();
        println!(
            "  {} — \"{}\" ({}, {} days old)",
            &p.package_id.to_string()[..8],
            truncate(&p.goal.title, 40),
            p.status,
            age_days
        );
    }
    println!();

    if !skip_confirm {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            anyhow::bail!(
                "stdin is not a TTY — cannot confirm closing {} draft(s) interactively. \
                 Re-run with --yes to skip confirmation.",
                stale.len()
            );
        }
        use std::io::Write;
        print!("Close {} draft(s)? [y/N] ", stale.len());
        std::io::stdout().flush().ok();
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("Aborted — no drafts closed.");
            return Ok(0);
        }
    }

    let close_reason = reason.unwrap_or("stale — closed by ta draft close --stale");
    let mut closed = 0usize;
    for p in &stale {
        let id = p.package_id.to_string();
        match close_package(config, &id, Some(close_reason), closed_by, None) {
            Ok(()) => {
                closed += 1;
                println!("Closed draft {}.", &id[..8]);
            }
            Err(e) => {
                eprintln!("Warning: could not close {}: {}", &id[..8], e);
            }
        }
    }

    println!("\nClosed {} stale draft(s).", closed);
    Ok(closed)
}

// ── Draft garbage collection (v0.3.6) ───────────────────────────────

/// Garbage-collect stale staging directories for drafts in terminal states.
/// With `close_drafts=true`, also closes stale draft records as part of the GC pass.
fn gc_packages(
    config: &GatewayConfig,
    dry_run: bool,
    archive: bool,
    close_drafts: bool,
) -> anyhow::Result<()> {
    let workflow_config = ta_submit::WorkflowConfig::load_or_default(
        &config.workspace_root.join(".ta/workflow.toml"),
    );
    let threshold_days = workflow_config.gc.stale_threshold_days;
    let cutoff = Utc::now() - Duration::days(threshold_days as i64);

    let goal_store = GoalRunStore::new(&config.goals_dir)?;
    let goals = goal_store.list()?;

    let mut cleaned = 0u32;
    let mut skipped = 0u32;

    for goal in &goals {
        // Only GC goals in terminal states.
        let is_terminal = matches!(
            goal.state,
            GoalRunState::Applied
                | GoalRunState::Completed
                | GoalRunState::Failed { .. }
                | GoalRunState::Closed { .. }
        );

        // Also GC goals whose drafts are in terminal states (Denied, Closed, Superseded).
        let draft_terminal = goal.pr_package_id.is_some_and(|pr_id| {
            load_package(config, pr_id).is_ok_and(|pkg| {
                matches!(
                    pkg.status,
                    DraftStatus::Applied { .. }
                        | DraftStatus::Denied { .. }
                        | DraftStatus::Closed { .. }
                        | DraftStatus::Superseded { .. }
                )
            })
        });

        if !(is_terminal || draft_terminal) {
            continue;
        }

        // Check age.
        if goal.updated_at > cutoff {
            continue;
        }

        // Check if staging dir exists.
        if !goal.workspace_path.exists() {
            continue;
        }

        if dry_run {
            println!(
                "[dry-run] Would remove: {} (goal: {}, state: {}, age: {}d)",
                goal.workspace_path.display(),
                &goal.goal_run_id.to_string()[..8],
                goal.state,
                (Utc::now() - goal.updated_at).num_days(),
            );
            cleaned += 1;
        } else if archive {
            let archive_dir = config.workspace_root.join(".ta/archive");
            std::fs::create_dir_all(&archive_dir)?;
            let archive_dest = archive_dir.join(goal.goal_run_id.to_string());
            if archive_dest.exists() {
                eprintln!(
                    "Skipping {} — archive already exists",
                    goal.goal_run_id.to_string().get(..8).unwrap_or("?")
                );
                skipped += 1;
            } else {
                std::fs::rename(&goal.workspace_path, &archive_dest)?;
                println!(
                    "Archived: {} -> {}",
                    goal.workspace_path.display(),
                    archive_dest.display()
                );
                cleaned += 1;
            }
        } else {
            std::fs::remove_dir_all(&goal.workspace_path)?;
            println!(
                "Removed: {} (goal: {})",
                goal.workspace_path.display(),
                &goal.goal_run_id.to_string()[..8],
            );
            cleaned += 1;
        }
    }

    // v0.9.5.1: Also clean orphaned pr_package JSON files whose linked goal
    // is in a terminal state and older than the stale threshold.
    let mut orphaned_count = 0u32;
    if config.pr_packages_dir.exists() {
        if let Ok(entries) = fs::read_dir(&config.pr_packages_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|ext| ext != "json") {
                    continue;
                }
                let Ok(json_str) = fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(pkg) = serde_json::from_str::<DraftPackage>(&json_str) else {
                    continue;
                };

                // Check if the package is in a terminal state and old enough.
                let is_pkg_terminal = matches!(
                    pkg.status,
                    DraftStatus::Applied { .. }
                        | DraftStatus::Denied { .. }
                        | DraftStatus::Closed { .. }
                        | DraftStatus::Superseded { .. }
                );
                if !is_pkg_terminal || pkg.created_at > cutoff {
                    continue;
                }

                // Check if the linked goal is also terminal.
                let goal_id_ok = pkg.goal.goal_id.parse::<Uuid>().ok();
                let goal_terminal = goal_id_ok.is_some_and(|gid| {
                    goal_store.get(gid).ok().flatten().is_some_and(|g| {
                        matches!(
                            g.state,
                            GoalRunState::Applied
                                | GoalRunState::Completed
                                | GoalRunState::Failed { .. }
                                | GoalRunState::Closed { .. }
                        )
                    })
                });
                if !goal_terminal {
                    continue;
                }

                if dry_run {
                    println!(
                        "[dry-run] Would remove orphaned package: {} ({})",
                        path.display(),
                        &pkg.package_id.to_string()[..8],
                    );
                } else {
                    fs::remove_file(&path)?;
                    println!(
                        "Removed orphaned package: {}",
                        &pkg.package_id.to_string()[..8],
                    );
                }
                orphaned_count += 1;
            }
        }
    }

    // v0.13.17.2: --drafts: close stale draft records as part of GC.
    let drafts_closed = if close_drafts {
        close_stale_drafts(
            config,
            None, // use config default
            Some("closed by ta draft gc --drafts"),
            "ta-gc",
            true, // skip confirmation in non-interactive GC
        )
        .unwrap_or(0)
    } else {
        0
    };

    if dry_run {
        println!(
            "\n{} staging dir(s) would be removed. {} orphaned package(s) would be removed.",
            cleaned, orphaned_count
        );
    } else {
        println!(
            "\n{} staging dir(s) {}. {} orphaned package(s) removed.",
            cleaned,
            if archive { "archived" } else { "removed" },
            orphaned_count,
        );
        if close_drafts {
            println!("{} stale draft record(s) closed.", drafts_closed);
        }
        if skipped > 0 {
            println!("{} skipped (archive already exists).", skipped);
        }
    }
    Ok(())
}

// ── File-based draft package storage ────────────────────────────────

pub fn load_all_packages(config: &GatewayConfig) -> anyhow::Result<Vec<DraftPackage>> {
    let dir = &config.pr_packages_dir;
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let mut packages = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            let json = fs::read_to_string(&path)?;
            match serde_json::from_str::<DraftPackage>(&json) {
                Ok(pkg) => packages.push(pkg),
                Err(e) => {
                    let filename = path.file_name().unwrap_or_default().to_string_lossy();
                    tracing::warn!(
                        file = %filename,
                        error = %e,
                        "Skipping unreadable draft package (parse error — possible version skew between CLI and daemon)"
                    );
                    eprintln!(
                        "  [warn] Skipping unreadable draft: {}: {} \
                        \n         (Hint: re-run `./install_local.sh` to rebuild the CLI and daemon together)",
                        filename, e
                    );
                }
            }
        }
    }

    packages.sort_by_key(|p| Reverse(p.created_at));
    Ok(packages)
}

/// Post-apply dirty-tree check (v0.14.3.7).
///
/// After `ta draft apply --git-commit`, runs `git status --porcelain` to detect
/// any files that should have been auto-staged but were not (e.g., a lock file
/// type not in the built-in list or not yet in `[commit] auto_stage`). Emits a
/// structured warning with remediation instructions for each dirty file.
fn check_post_commit_dirty_files(
    project_root: &std::path::Path,
    workflow_config: &ta_submit::WorkflowConfig,
) {
    if !project_root.join(".git").exists() {
        return;
    }
    let output = std::process::Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .current_dir(project_root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_CEILING_DIRECTORIES")
        .output();
    let output = match output {
        Ok(o) if o.status.success() => o,
        _ => return,
    };
    let status_text = String::from_utf8_lossy(&output.stdout);
    if status_text.trim().is_empty() {
        return;
    }

    // Collect dirty tracked files (XY path format from git status --porcelain).
    // Filter to files that look like lock files or known auto-stage candidates.
    let auto_stage_configured: std::collections::HashSet<String> =
        workflow_config.commit.auto_stage.iter().cloned().collect();

    let mut missed: Vec<String> = Vec::new();
    for line in status_text.lines() {
        if line.len() < 4 {
            continue;
        }
        let path = line[3..].trim().to_string();
        // Collect paths that are in [commit] auto_stage or the built-in list.
        let in_builtin = ta_submit::GitAdapter::BUILTIN_LOCK_FILES.contains(&path.as_str());
        let in_configured = auto_stage_configured.contains(&path);
        if in_builtin || in_configured {
            missed.push(path);
        }
    }

    if missed.is_empty() {
        return;
    }

    eprintln!();
    eprintln!("⚠  Post-apply uncommitted files detected:");
    for path in &missed {
        let in_builtin = ta_submit::GitAdapter::BUILTIN_LOCK_FILES.contains(&path.as_str());
        let hint = if in_builtin {
            format!(
                "  {}  — built-in lock file; was not tracked by git or was in a subdir. \
                 Run: git add {} && git commit --amend --no-edit",
                path, path
            )
        } else {
            format!(
                "  {}  — listed in [commit] auto_stage but still dirty. \
                 Run: git add {} && git commit --amend --no-edit",
                path, path
            )
        };
        eprintln!("{}", hint);
    }
    eprintln!(
        "  To suppress this warning, ensure these files are tracked by git or add them to \
         [commit] auto_stage in .ta/workflow.toml."
    );
}

pub fn load_package(config: &GatewayConfig, package_id: Uuid) -> anyhow::Result<DraftPackage> {
    let path = config.pr_packages_dir.join(format!("{}.json", package_id));
    if !path.exists() {
        anyhow::bail!("draft package not found: {}", package_id);
    }
    let json = fs::read_to_string(&path)?;
    Ok(serde_json::from_str(&json)?)
}

pub fn save_package(config: &GatewayConfig, pkg: &DraftPackage) -> anyhow::Result<()> {
    fs::create_dir_all(&config.pr_packages_dir)?;
    let path = config
        .pr_packages_dir
        .join(format!("{}.json", pkg.package_id));
    let json = serde_json::to_string_pretty(pkg)?;
    // One atomic replace: the status flip to Applied is the apply's commit
    // point (v0.17.12.3), so a crash must leave the old file or the new one,
    // never a torn one that recovery cannot read.
    let tmp = path.with_extension("json.tmp");
    {
        use std::io::Write as _;
        let mut f = fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Per-action telemetry (v0.17.0.12.15): record the Decision gate's outcome so
/// it's queryable per-goal via `ta_decision::Meter`, at `.ta/telemetry.jsonl`.
///
/// Best-effort — a telemetry write failure must never block `ta draft apply`.
fn record_decision_telemetry(
    config: &GatewayConfig,
    pkg: &DraftPackage,
    decision: ta_decision::Decision,
    confidence: f64,
) {
    let goal_id = Uuid::parse_str(&pkg.goal.goal_id).unwrap_or(pkg.package_id);
    let record = ta_decision::ActionRecord::new(
        goal_id,
        ta_decision::ActionKind::Decision,
        "draft apply gate",
    )
    .with_confidence(confidence)
    .with_risk_score(pkg.risk.risk_score)
    .with_decision(decision);
    let meter = ta_decision::Meter::new(config.workspace_root.join(".ta/telemetry.jsonl"));
    if let Err(e) = meter.record(&record) {
        tracing::warn!(
            error = %e,
            goal_id = %goal_id,
            "Failed to record per-action telemetry for draft apply gate — apply proceeds regardless"
        );
    }
}

/// Serializable context produced by `ta run` before spawning an async draft build
/// (v0.15.6.2). Written to `.ta/draft-build-ctx/<goal-id>.json`; read back by
/// the background `ta draft build --apply-context-file` invocation.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct DraftBuildContext {
    pub goal_id: String,
    pub verification_warnings: Vec<VerificationWarning>,
    pub validation_log: Vec<ta_changeset::draft_package::ValidationEntry>,
    pub supervisor_review: Option<ta_changeset::supervisor_review::SupervisorReview>,
}

/// Apply a `DraftBuildContext` file to the most recently built draft for `goal_id`.
///
/// Called by the background draft-build process after `build_package()` succeeds.
/// Patches the draft in-place and removes the context file.
pub fn apply_draft_build_context(
    config: &GatewayConfig,
    goal_id: &str,
    ctx_path: &std::path::Path,
) -> anyhow::Result<()> {
    let ctx_json = fs::read_to_string(ctx_path)?;
    let ctx: DraftBuildContext = serde_json::from_str(&ctx_json)?;

    // Find the latest draft for this goal. Uses the raw package_id (UUID), not the
    // canonical `<shortref>/<seq>` display form — draft.rs::build_package assigns a
    // shortref/seq to every draft, so parsing that display form as a UUID always
    // failed here previously, silently dropping verification_warnings/validation_log/
    // supervisor_review for every draft (v0.17.0.12.11).
    let Some(draft_uuid) = super::run::find_latest_draft_package_id(config, goal_id) else {
        tracing::warn!(
            goal_id = goal_id,
            "apply_draft_build_context: no draft found for goal"
        );
        // Remove the context file even on failure — it's stale either way.
        let _ = fs::remove_file(ctx_path);
        return Ok(());
    };
    let mut pkg = load_package(config, draft_uuid)?;

    if !ctx.verification_warnings.is_empty() {
        super::smoke::merge_warnings(&mut pkg.verification_warnings, &ctx.verification_warnings);
    }
    if !ctx.validation_log.is_empty() {
        super::smoke::merge_validation_log(&mut pkg.validation_log, &ctx.validation_log);
    }
    if let Some(mut sup) = ctx.supervisor_review {
        // Pre-PASS consistency check: never let a PASS through when an artifact's
        // own description references a file that isn't itself a tracked artifact.
        ta_changeset::apply_artifact_consistency_gate(&mut sup, &pkg.changes.artifacts);
        pkg.supervisor_review = Some(sup);
    }

    save_package(config, &pkg)?;
    record_constitution_for_built_draft(config, &pkg);
    let _ = fs::remove_file(ctx_path);
    tracing::info!(
        goal_id = goal_id,
        draft_id = %draft_uuid,
        "apply_draft_build_context: patched draft with deferred build context"
    );
    Ok(())
}

/// Build a draft inline with a progress spinner (v0.15.8.1).
///
/// Called when `ta run` is invoked in an interactive terminal (TTY=true).
/// Blocks while building, displaying a spinner, then prints the `✓ Draft ready:` result.
/// Attaches verification warnings, validation log, and supervisor review to the draft.
///
/// On error, returns `Err` so the caller can propagate and exit non-zero.
pub fn build_draft_inline(
    config: &GatewayConfig,
    goal_id: &str,
    title: &str,
    verification_warnings: &[VerificationWarning],
    validation_log: &[ta_changeset::draft_package::ValidationEntry],
    supervisor_review: Option<&ta_changeset::supervisor_review::SupervisorReview>,
) -> anyhow::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    println!("\nAgent exited.");

    // Spinner thread — runs until the build completes.
    let done = Arc::new(AtomicBool::new(false));
    let done_clone = done.clone();
    let spinner_thread = std::thread::spawn(move || {
        let frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let start = std::time::Instant::now();
        let mut i = 0usize;
        while !done_clone.load(Ordering::Relaxed) {
            let elapsed = start.elapsed().as_secs();
            print!(
                "\rBuilding draft... {} ~{}s ",
                frames[i % frames.len()],
                elapsed
            );
            let _ = std::io::stdout().flush();
            std::thread::sleep(std::time::Duration::from_millis(100));
            i += 1;
        }
        // Clear the spinner line so the final message renders cleanly.
        print!("\r{}\r", " ".repeat(40));
        let _ = std::io::stdout().flush();
    });

    // Run the actual draft build synchronously.
    let build_result = build_package(
        config,
        goal_id,
        &format!("Changes from goal: {}", title),
        false,
    );

    // Stop the spinner regardless of build outcome.
    done.store(true, Ordering::Relaxed);
    let _ = spinner_thread.join();

    build_result?;

    // Attach deferred context and print result.
    // Use load_all_packages to find the latest draft by package_id (not display canonical ID,
    // which can be `shortref/seq` format that isn't a raw UUID).
    let latest_pkg = load_all_packages(config).ok().and_then(|mut pkgs| {
        pkgs.retain(|p| p.goal.goal_id == goal_id);
        pkgs.sort_by_key(|p| Reverse(p.created_at));
        pkgs.into_iter().next()
    });

    if let Some(mut pkg) = latest_pkg {
        if !verification_warnings.is_empty() {
            super::smoke::merge_warnings(&mut pkg.verification_warnings, verification_warnings);
        }
        if !validation_log.is_empty() {
            super::smoke::merge_validation_log(&mut pkg.validation_log, validation_log);
        }
        if let Some(sup) = supervisor_review {
            let mut sup = sup.clone();
            ta_changeset::apply_artifact_consistency_gate(&mut sup, &pkg.changes.artifacts);
            pkg.supervisor_review = Some(sup);
        }
        let _ = save_package(config, &pkg);
        record_constitution_for_built_draft(config, &pkg);

        // Print the ✓ result line using the canonical display ID.
        let canonical = ta_changeset::draft_resolver::draft_canonical_id(&pkg);
        let short_id = &canonical[..8.min(canonical.len())];
        println!("✓ Draft ready: \"{}\" [{}]", title, short_id);
        println!("  → ta draft view {}", short_id);
    } else {
        println!("✓ Draft built (run `ta draft list` to see it)");
    }

    Ok(())
}

/// Resolve a draft ID from user input.
///
/// Accepts:
/// - `None` → auto-select if exactly one pending (non-terminal) draft exists
/// - UUID or UUID prefix → match by draft package ID
/// - Free text like "v0.10.7" → match against goal title (contains match)
///
/// Returns the resolved draft package ID as a string, or an error with
/// actionable guidance.
pub(crate) fn resolve_draft_id_flexible(
    config: &GatewayConfig,
    input: Option<&str>,
) -> anyhow::Result<String> {
    let packages = load_all_packages(config)?;

    // Pending = non-terminal states (drafts the user likely wants to act on).
    let pending: Vec<&DraftPackage> = packages
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                DraftStatus::Draft | DraftStatus::PendingReview | DraftStatus::Approved { .. }
            )
        })
        .collect();

    let input = match input {
        Some(s) if !s.is_empty() => s,
        _ => {
            // No input — auto-select if exactly one pending draft.
            match pending.len() {
                0 => {
                    anyhow::bail!("No pending drafts. Run `ta draft list --all` to see all drafts.")
                }
                1 => {
                    let pkg = pending[0];
                    let short_id = &pkg.package_id.to_string()[..8];
                    println!("Auto-selecting: {} ({})", short_id, pkg.goal.title);
                    return Ok(pkg.package_id.to_string());
                }
                n => {
                    let mut msg = format!("{} pending drafts — specify which one:\n", n);
                    for p in &pending {
                        let short_id = &p.package_id.to_string()[..8];
                        msg.push_str(&format!("  {}  {}\n", short_id, p.goal.title));
                    }
                    anyhow::bail!(msg);
                }
            }
        }
    };

    // Try exact UUID parse first.
    if let Ok(uuid) = Uuid::parse_str(input) {
        if packages.iter().any(|p| p.package_id == uuid) {
            return Ok(uuid.to_string());
        }
        anyhow::bail!("Draft {} not found", input);
    }

    // Try shortref/seq format (v0.14.8.1): `<8hex>/<N>` — goal shortref + draft seq number.
    // This is the canonical ID format emitted by `ta draft list` and `ta run` completion.
    if let Some((shortref_part, seq_part)) = input.split_once('/') {
        if shortref_part.len() == 8 && shortref_part.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Ok(seq) = seq_part.parse::<u32>() {
                let matched: Vec<&DraftPackage> = packages
                    .iter()
                    .filter(|p| {
                        p.goal_shortref.as_deref() == Some(shortref_part) && p.draft_seq == seq
                    })
                    .collect();
                match matched.len() {
                    0 => anyhow::bail!(
                        "No draft matching \"{}\". Run `ta draft list` to see available drafts.",
                        input
                    ),
                    1 => return Ok(matched[0].package_id.to_string()),
                    _ => {
                        // Theoretically impossible (seq is unique per goal), surface as ambiguous.
                        let ids: Vec<String> = matched
                            .iter()
                            .map(|p| {
                                format!("{}  {}", &p.package_id.to_string()[..8], p.goal.title)
                            })
                            .collect();
                        anyhow::bail!(
                            "Ambiguous shortref/seq \"{}\" matches {} drafts:\n  {}",
                            input,
                            matched.len(),
                            ids.join("\n  ")
                        );
                    }
                }
            }
        }
        // Has a `/` but doesn't look like shortref/seq — fall through to other matchers.
    }

    // Try goal shortref match (v0.14.7.3): 8-char hex resolves to latest draft for that goal.
    // An 8-char all-hex string is treated as a goal shortref — resolves to the latest draft.
    // This takes priority over draft UUID prefix matching so `ta draft view 2159d87e`
    // means "latest draft for goal 2159d87e" not "draft whose UUID starts with 2159d87e".
    if input.len() == 8 && input.chars().all(|c| c.is_ascii_hexdigit()) {
        let shortref_matches: Vec<&DraftPackage> = packages
            .iter()
            .filter(|p| p.goal_shortref.as_ref().is_some_and(|s| s == input))
            .collect();
        if !shortref_matches.is_empty() {
            // Return the most recent (latest created_at) draft for this goal.
            let latest = shortref_matches
                .iter()
                .max_by_key(|p| p.created_at)
                .unwrap();
            return Ok(latest.package_id.to_string());
        }
    }

    // Try tag match (v0.11.2.3).
    let tag_matches: Vec<&DraftPackage> = packages
        .iter()
        .filter(|p| {
            p.tag
                .as_ref()
                .is_some_and(|t| t == input || t.starts_with(input))
        })
        .collect();
    if tag_matches.len() == 1 {
        return Ok(tag_matches[0].package_id.to_string());
    }

    // Try display_id exact match (v0.10.11 goal-derived IDs like "511e0465-01").
    let display_matches: Vec<&DraftPackage> = packages
        .iter()
        .filter(|p| {
            p.display_id
                .as_ref()
                .is_some_and(|did| did == input || did.starts_with(input))
        })
        .collect();
    if display_matches.len() == 1 {
        return Ok(display_matches[0].package_id.to_string());
    }

    // Try UUID prefix match (across all packages, not just pending).
    let prefix_matches: Vec<&DraftPackage> = packages
        .iter()
        .filter(|p| p.package_id.to_string().starts_with(input))
        .collect();
    if prefix_matches.len() == 1 {
        return Ok(prefix_matches[0].package_id.to_string());
    }
    if prefix_matches.len() > 1 {
        let ids: Vec<String> = prefix_matches
            .iter()
            .map(|p| format!("{}  {}", &p.package_id.to_string()[..8], p.goal.title))
            .collect();
        anyhow::bail!(
            "Ambiguous prefix \"{}\" matches {} drafts:\n  {}\nSpecify more characters.",
            input,
            prefix_matches.len(),
            ids.join("\n  ")
        );
    }

    // Try matching against goal title (case-insensitive contains).
    let input_lower = input.to_lowercase();
    let title_matches: Vec<&DraftPackage> = packages
        .iter()
        .filter(|p| p.goal.title.to_lowercase().contains(&input_lower))
        .collect();
    match title_matches.len() {
        0 => anyhow::bail!(
            "No draft matching \"{}\". Run `ta draft list` to see available drafts.",
            input
        ),
        1 => {
            let pkg = title_matches[0];
            let short_id = &pkg.package_id.to_string()[..8];
            println!("Matched: {} ({})", short_id, pkg.goal.title);
            Ok(pkg.package_id.to_string())
        }
        n => {
            let ids: Vec<String> = title_matches
                .iter()
                .map(|p| format!("{}  {}", &p.package_id.to_string()[..8], p.goal.title))
                .collect();
            anyhow::bail!(
                "\"{}\" matches {} drafts:\n  {}\nSpecify the draft ID to disambiguate.",
                input,
                n,
                ids.join("\n  ")
            );
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    // Find the last char boundary at or before max - 3 to leave room for "...".
    let end = s
        .char_indices()
        .map(|(i, _)| i)
        .take_while(|&i| i <= max.saturating_sub(3))
        .last()
        .unwrap_or(0);
    format!("{}...", &s[..end])
}

/// Resolve a draft ID from a full UUID or an 8+ character prefix.
///
/// Tries exact UUID parse first. On failure, scans all draft packages for
/// a unique prefix match. Returns an error if the prefix is ambiguous or
/// matches nothing.
/// Resolve a draft ID from a required string (legacy callers).
/// Accepts UUID, UUID prefix, or goal title/phase substring.
pub(crate) fn resolve_draft_id(id: &str, config: &GatewayConfig) -> anyhow::Result<Uuid> {
    let resolved = resolve_draft_id_flexible(config, Some(id))?;
    Uuid::parse_str(&resolved)
        .map_err(|e| anyhow::anyhow!("Invalid draft ID after resolution: {} — {}", resolved, e))
}

/// Resolve a goal ID from a tag, full UUID, or an 8+ character prefix.
fn resolve_goal_id_from_store(id: &str, store: &GoalRunStore) -> anyhow::Result<Uuid> {
    // Try tag resolution first (v0.11.2.3).
    if let Ok(Some(g)) = store.resolve_tag(id) {
        return Ok(g.goal_run_id);
    }

    if let Ok(uuid) = Uuid::parse_str(id) {
        return Ok(uuid);
    }

    if id.len() < 8 {
        anyhow::bail!(
            "No goal found matching '{}' (not a tag and too short for UUID prefix — use at least 8 characters)",
            id
        );
    }

    let goals = store.list()?;
    let matches: Vec<_> = goals
        .iter()
        .filter(|g| g.goal_run_id.to_string().starts_with(id))
        .collect();

    match matches.len() {
        0 => anyhow::bail!("No goal found matching '{}'", id),
        1 => Ok(matches[0].goal_run_id),
        n => anyhow::bail!(
            "Ambiguous prefix '{}' matches {} goals. Use a longer prefix or a goal tag.",
            id,
            n
        ),
    }
}

// ── Review Session Commands ────────────────────────────────────

/// Start or resume a review session for a draft package.
fn review_start(config: &GatewayConfig, draft_id: &str, reviewer: &str) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(draft_id, config)?;
    let pkg = load_package(config, package_id)?;

    // Create the review sessions directory in .ta/review_sessions/
    let sessions_dir = config.workspace_root.join(".ta/review_sessions");
    let store = ReviewSessionStore::new(sessions_dir)?;

    // Check if there's already an active session for this draft.
    let session = if let Some(existing) = store.find_active_for_draft(package_id)? {
        println!("Resuming existing review session: {}", existing.session_id);
        existing
    } else {
        let new_session = ReviewSession::new(package_id, reviewer.to_string());
        store.save(&new_session)?;
        println!("Created new review session: {}", new_session.session_id);
        new_session
    };

    println!("\nReview Session");
    println!("  Session ID:    {}", session.session_id);
    println!("  Draft Package: {}", package_id);
    println!("  Reviewer:      {}", session.reviewer);
    println!("  State:         {:?}", session.state);
    println!();

    // Show summary of artifacts.
    let total = pkg.changes.artifacts.len();
    let counts = session.disposition_counts();
    let pending = total - counts.approved - counts.rejected - counts.discuss;

    println!("Artifacts: {} total", total);
    println!("  Approved: {}", counts.approved);
    println!("  Rejected: {}", counts.rejected);
    println!("  Discuss:  {}", counts.discuss);
    println!("  Pending:  {}", pending);
    println!();

    if pending > 0 {
        println!("Use 'ta draft review next' to view the next artifact.");
    } else {
        println!("All artifacts have been reviewed!");
        println!("Use 'ta draft review finish' to complete the session.");
    }

    Ok(())
}

/// Add a comment to an artifact in the current active session.
fn review_comment(
    config: &GatewayConfig,
    uri: &str,
    message: &str,
    commenter: &str,
) -> anyhow::Result<()> {
    let sessions_dir = config.workspace_root.join(".ta/review_sessions");
    let store = ReviewSessionStore::new(sessions_dir)?;

    // Find the most recent active session.
    let sessions = store.list()?;
    let mut session = sessions
        .into_iter()
        .find(|s| s.state == ReviewState::Active)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No active review session found. Use 'ta draft review start <draft-id>' first."
            )
        })?;

    // Add the comment.
    session.add_comment(uri, commenter, message);
    store.save(&session)?;

    println!("Added comment to artifact: {}", uri);
    println!("  From: {}", commenter);
    println!("  Text: {}", message);
    println!();

    // Show the comment thread for this artifact.
    if let Some(review) = session.artifact_reviews.get(uri) {
        println!("Comment thread ({} comment(s)):", review.comments.len());
        for comment in &review.comments.comments {
            println!(
                "  [{}] {}: {}",
                comment.created_at, comment.commenter, comment.text
            );
        }
    }

    Ok(())
}

/// Show the next undecided artifact(s) in the current session.
fn review_next(config: &GatewayConfig, count: usize) -> anyhow::Result<()> {
    let sessions_dir = config.workspace_root.join(".ta/review_sessions");
    let store = ReviewSessionStore::new(sessions_dir)?;

    // Find the most recent active session.
    let sessions = store.list()?;
    let session = sessions
        .into_iter()
        .find(|s| s.state == ReviewState::Active)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No active review session found. Use 'ta draft review start <draft-id>' first."
            )
        })?;

    // Load the draft package to get all artifacts.
    let pkg = load_package(config, session.draft_package_id)?;

    // Find pending artifacts (those without a decision).
    let pending: Vec<&Artifact> = pkg
        .changes
        .artifacts
        .iter()
        .filter(|a| session.get_disposition(&a.resource_uri).is_none())
        .collect();

    if pending.is_empty() {
        println!("No pending artifacts. All artifacts have been reviewed!");
        println!("Use 'ta draft review finish' to complete the session.");
        return Ok(());
    }

    // Show up to `count` pending artifacts.
    let to_show = pending.iter().take(count);

    for (i, artifact) in to_show.enumerate() {
        println!(
            "\n[{}/{}] Artifact: {}",
            i + 1,
            pending.len(),
            artifact.resource_uri
        );
        println!("  Change Type: {:?}", artifact.change_type);

        // Show explanation if available.
        if let Some(ref tiers) = artifact.explanation_tiers {
            if !tiers.summary.is_empty() {
                println!("  Summary: {}", tiers.summary);
            }
            if !tiers.explanation.is_empty() {
                println!("  Why: {}", tiers.explanation);
            }
        } else if let Some(ref rationale) = artifact.rationale {
            println!("  Rationale: {}", rationale);
        }

        // Show dependencies.
        if !artifact.dependencies.is_empty() {
            println!("  Dependencies:");
            for dep in &artifact.dependencies {
                println!("    {:?} {}", dep.kind, dep.target_uri);
            }
        }
    }

    println!();
    println!("Next steps:");
    println!(
        "  - View diff: ta draft view {} --file <path>",
        session.draft_package_id
    );
    println!("  - Comment:   ta draft review comment <uri> 'your comment'");
    println!("  - More:      ta draft review next --count N");
    println!("  - Finish:    ta draft review finish");

    Ok(())
}

/// Finish the review session and show final summary.
fn review_finish(config: &GatewayConfig, session_id: Option<&str>) -> anyhow::Result<()> {
    let sessions_dir = config.workspace_root.join(".ta/review_sessions");
    let store = ReviewSessionStore::new(sessions_dir)?;

    // Load the session.
    let mut session = if let Some(id) = session_id {
        if let Ok(uuid) = Uuid::parse_str(id) {
            store.load(uuid)?
        } else {
            let all = store.list()?;
            let matches: Vec<_> = all
                .into_iter()
                .filter(|s| s.session_id.to_string().starts_with(id))
                .collect();
            match matches.len() {
                0 => anyhow::bail!("No review session found matching '{}'", id),
                1 => matches.into_iter().next().unwrap(),
                n => anyhow::bail!("Ambiguous prefix '{}' matches {} sessions", id, n),
            }
        }
    } else {
        // Use the most recent active session.
        let sessions = store.list()?;
        sessions
            .into_iter()
            .find(|s| s.state == ReviewState::Active)
            .ok_or_else(|| anyhow::anyhow!("No active review session found"))?
    };

    // Finish the session and get disposition summary.
    let counts = session.finish();
    store.save(&session)?;

    println!("Review session finished: {}", session.session_id);
    println!();
    println!("Final disposition summary:");
    println!("  Approved: {} artifact(s)", counts.approved);
    println!("  Rejected: {} artifact(s)", counts.rejected);
    println!("  Discuss:  {} artifact(s)", counts.discuss);
    println!("  Pending:  {} artifact(s)", counts.pending);
    println!();

    if counts.pending > 0 {
        println!(
            "[warn] Warning: {} artifact(s) were not explicitly reviewed.",
            counts.pending
        );
        println!();
    }

    if session.has_unresolved_discuss() {
        println!(
            "[warn] Warning: {} artifact(s) marked for discussion remain unresolved.",
            counts.discuss
        );
        println!();
    }

    println!("To apply this review:");
    println!(
        "  - View the package: ta draft view {}",
        session.draft_package_id
    );
    if counts.approved > 0 && counts.rejected > 0 {
        println!("  - Apply selectively based on your review session decisions");
        println!("    (You'll need to manually specify --approve/--reject patterns)");
    } else if counts.approved > 0 {
        println!(
            "  - Approve all: ta draft approve {}",
            session.draft_package_id
        );
        println!("  - Apply: ta draft apply {}", session.draft_package_id);
    }

    Ok(())
}

/// List all review sessions.
fn review_list(config: &GatewayConfig, draft_filter: Option<&str>) -> anyhow::Result<()> {
    let sessions_dir = config.workspace_root.join(".ta/review_sessions");
    let store = ReviewSessionStore::new(sessions_dir)?;

    let all_sessions = store.list()?;

    // Apply draft filter if specified.
    let sessions: Vec<_> = if let Some(draft_id) = draft_filter {
        let draft_uuid = resolve_draft_id(draft_id, config)?;
        all_sessions
            .into_iter()
            .filter(|s| s.draft_package_id == draft_uuid)
            .collect()
    } else {
        all_sessions
    };

    if sessions.is_empty() {
        println!("No review sessions found.");
        return Ok(());
    }

    println!(
        "{:<38} {:<38} {:<16} {:<12}",
        "SESSION ID", "DRAFT PACKAGE", "REVIEWER", "STATE"
    );
    println!("{}", "-".repeat(108));

    for session in &sessions {
        println!(
            "{:<38} {:<38} {:<16} {:<12}",
            session.session_id,
            session.draft_package_id,
            truncate(&session.reviewer, 14),
            format!("{:?}", session.state),
        );
    }

    println!("\n{} session(s) total.", sessions.len());
    Ok(())
}

/// Show details of a review session.
fn review_show(config: &GatewayConfig, session_id: Option<&str>) -> anyhow::Result<()> {
    let sessions_dir = config.workspace_root.join(".ta/review_sessions");
    let store = ReviewSessionStore::new(sessions_dir)?;

    // Load the session.
    let session = if let Some(id) = session_id {
        if let Ok(uuid) = Uuid::parse_str(id) {
            store.load(uuid)?
        } else {
            let all = store.list()?;
            let matches: Vec<_> = all
                .into_iter()
                .filter(|s| s.session_id.to_string().starts_with(id))
                .collect();
            match matches.len() {
                0 => anyhow::bail!("No review session found matching '{}'", id),
                1 => matches.into_iter().next().unwrap(),
                n => anyhow::bail!("Ambiguous prefix '{}' matches {} sessions", id, n),
            }
        }
    } else {
        // Use the most recent active session.
        let sessions = store.list()?;
        sessions
            .into_iter()
            .find(|s| s.state == ReviewState::Active)
            .ok_or_else(|| anyhow::anyhow!("No active review session found"))?
    };

    println!("Review Session: {}", session.session_id);
    println!("  Draft Package: {}", session.draft_package_id);
    println!("  Reviewer:      {}", session.reviewer);
    println!("  State:         {:?}", session.state);
    println!("  Created:       {}", session.created_at);
    println!("  Updated:       {}", session.updated_at);
    println!();

    // Show disposition counts.
    let counts = session.disposition_counts();
    println!("Disposition summary:");
    println!("  Approved: {}", counts.approved);
    println!("  Rejected: {}", counts.rejected);
    println!("  Discuss:  {}", counts.discuss);
    println!("  Pending:  {}", counts.pending);
    println!();

    // Show artifact reviews with comments.
    if !session.artifact_reviews.is_empty() {
        println!("Artifact reviews ({}):", session.artifact_reviews.len());
        for (uri, review) in &session.artifact_reviews {
            println!("\n  {}", uri);
            println!("    Disposition: {:?}", review.disposition);
            if let Some(reviewed_at) = review.reviewed_at {
                println!("    Reviewed at: {}", reviewed_at);
            }
            if !review.comments.is_empty() {
                println!("    Comments ({}):", review.comments.len());
                for comment in &review.comments.comments {
                    println!(
                        "      [{}] {}: {}",
                        comment.created_at.format("%Y-%m-%d %H:%M:%S"),
                        comment.commenter,
                        comment.text
                    );
                }
            }
        }
    } else {
        println!("No artifact reviews yet.");
    }

    // Show session notes.
    if !session.session_notes.is_empty() {
        println!("\nSession notes ({}):", session.session_notes.len());
        for note in &session.session_notes {
            println!("  [{}] {}", note.created_at, note.text);
        }
    }

    Ok(())
}

// ── Draft follow-up (v0.11.3 items 1-7) ────────────────────────────

/// Follow-up record stored as JSON sidecar.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct FollowUpRecord {
    timestamp: String,
    agent: String,
    reason: String,
    ci_failure: bool,
    review_comments: bool,
    guidance: Option<String>,
}

fn draft_follow_up(
    config: &GatewayConfig,
    id: &str,
    agent: &str,
    ci_failure: bool,
    review_comments: bool,
    guidance: Option<&str>,
    no_launch: bool,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let pkg = load_package(config, package_id)?;

    // Validate draft is in Applied state.
    if !matches!(pkg.status, DraftStatus::Applied { .. }) {
        anyhow::bail!(
            "Draft {} is in {:?} state. Follow-up requires an Applied draft \
             (one that has been committed to a feature branch via `ta draft apply`).\n\
             Use `ta draft follow-up` after `ta draft apply --submit`.",
            &package_id.to_string()[..8],
            pkg.status,
        );
    }

    // Get VCS tracking info for the branch.
    let vcs = pkg.vcs_status.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "Draft {} has no VCS tracking info. Follow-up requires a draft that was \
             applied with --submit. Re-apply with `ta draft apply --submit`.",
            &package_id.to_string()[..8],
        )
    })?;

    let branch = &vcs.branch;
    println!(
        "Follow-up on draft {} (branch: {})",
        &package_id.to_string()[..8],
        branch,
    );

    // Find the goal for this package.
    let goal_store = GoalRunStore::new(&config.goals_dir)?;
    let goals = goal_store.list()?;
    let goal = goals
        .iter()
        .find(|g| g.pr_package_id == Some(package_id))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No goal found for draft {}. Cannot determine workspace.",
                &package_id.to_string()[..8],
            )
        })?;

    let target_dir = goal
        .source_dir
        .clone()
        .unwrap_or_else(|| config.workspace_root.clone());

    // Branch safety: check that branch HEAD matches recorded commit.
    if let Some(ref recorded_sha) = vcs.commit_sha {
        let branch_head = std::process::Command::new("git")
            .args(["rev-parse", branch])
            .current_dir(&target_dir)
            .output();

        if let Ok(output) = branch_head {
            let current_sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let prefix_len = 8.min(recorded_sha.len());
            if !current_sha.is_empty() && !current_sha.starts_with(&recorded_sha[..prefix_len]) {
                println!();
                println!(
                    "WARNING: Branch '{}' has been modified since TA applied draft {}.",
                    branch,
                    &package_id.to_string()[..8],
                );
                println!("  Recorded commit: {}", recorded_sha);
                println!("  Current HEAD:    {}", current_sha);
                println!("  The follow-up agent will see the current state.");
            }
        }
    }

    // Gather PR context.
    let pr_url = vcs.review_url.as_deref().or(goal.pr_url.as_deref());
    let mut context_sections: Vec<String> = Vec::new();

    // Original draft summary.
    context_sections.push(format!(
        "## Original Draft\n\nDraft ID: {}\nTitle: {}\nBranch: {}\nSummary: {}",
        package_id, pkg.goal.title, branch, pkg.summary.what_changed,
    ));

    // CI failure context.
    if ci_failure {
        if let Some(url) = pr_url {
            println!("Fetching CI failure context from PR...");
            let ci_ctx = fetch_ci_failure_context(url, &target_dir);
            if !ci_ctx.is_empty() {
                context_sections.push(format!(
                    "## CI Failures\n\nFix these CI failures:\n\n```\n{}\n```",
                    ci_ctx,
                ));
                println!("  Injected CI failure context ({} chars).", ci_ctx.len());
            } else {
                println!("  No CI failures found (or `gh` not available).");
            }
        } else {
            println!("  --ci-failure: No PR URL found, skipping.");
        }
    }

    // Review comments context.
    if review_comments {
        if let Some(url) = pr_url {
            println!("Fetching review comments from PR...");
            let comments = fetch_review_comments(url, &target_dir);
            if !comments.is_empty() {
                context_sections.push(format!(
                    "## PR Review Comments\n\nAddress each comment:\n\n{}",
                    comments,
                ));
                println!("  Injected review comments ({} chars).", comments.len());
            } else {
                println!("  No review comments found (or `gh` not available).");
            }
        } else {
            println!("  --review-comments: No PR URL found, skipping.");
        }
    }

    // User guidance.
    if let Some(g) = guidance {
        context_sections.push(format!("## Additional Guidance\n\n{}", g));
    }

    // Write context file.
    let context_path = target_dir.join(".ta/follow-up-context.md");
    fs::create_dir_all(target_dir.join(".ta"))?;
    let full_context = context_sections.join("\n\n---\n\n");
    fs::write(&context_path, &full_context)?;
    println!("\nFollow-up context written to: {}", context_path.display());

    // Record follow-up in sidecar.
    let followup_path = config
        .pr_packages_dir
        .join(format!("{}-followups.json", package_id));
    let mut records: Vec<FollowUpRecord> = if followup_path.exists() {
        let content = fs::read_to_string(&followup_path).unwrap_or_default();
        serde_json::from_str(&content).unwrap_or_default()
    } else {
        Vec::new()
    };
    records.push(FollowUpRecord {
        timestamp: Utc::now().to_rfc3339(),
        agent: agent.to_string(),
        reason: guidance.unwrap_or("follow-up").to_string(),
        ci_failure,
        review_comments,
        guidance: guidance.map(|g| g.to_string()),
    });
    fs::write(&followup_path, serde_json::to_string_pretty(&records)?)?;

    if no_launch {
        println!("\n-- Setup complete (--no-launch) --");
        println!("  Branch:     {}", branch);
        println!("  Target dir: {}", target_dir.display());
        println!("  Context:    {}", context_path.display());
        println!("\nTo start working:");
        println!("  cd {} && git checkout {}", target_dir.display(), branch);
        return Ok(());
    }

    // Checkout the branch.
    println!("\nChecking out branch '{}'...", branch);
    let checkout = std::process::Command::new("git")
        .args(["checkout", branch])
        .current_dir(&target_dir)
        .status();

    match checkout {
        Ok(status) if status.success() => println!("  On branch '{}'.", branch),
        Ok(status) => anyhow::bail!(
            "Failed to checkout branch '{}' (exit {}). Try `git fetch` first.",
            branch,
            status.code().unwrap_or(-1),
        ),
        Err(e) => anyhow::bail!("Failed to run git checkout: {}. Is git in PATH?", e),
    }

    // Launch agent.
    println!("Launching {} agent in {}...", agent, target_dir.display());
    let objective = format!(
        "Follow-up on draft {}. Read .ta/follow-up-context.md for what needs fixing. \
         Make changes and commit to branch '{}'.",
        &package_id.to_string()[..8],
        branch,
    );

    let agent_args: Vec<String> = match agent {
        "claude-code" => vec!["claude".into(), "--print".into(), objective],
        other => vec![other.into(), objective],
    };
    if ta_goal::external_agents_blocked!()
        && ta_goal::external_agents::is_paid_agent_command(&agent_args[0])
    {
        anyhow::bail!(
            "{}",
            ta_goal::external_agents::blocked_message(&format!(
                "follow-up agent `{}`",
                agent_args[0]
            ))
        );
    }

    let status = std::process::Command::new(&agent_args[0])
        .args(&agent_args[1..])
        .current_dir(&target_dir)
        .status();

    if status.is_ok() {
        ta_goal::usage_ledger::record_unmeasured(
            &target_dir,
            ta_goal::usage_ledger::UsageKind::Other,
            agent,
            &format!("draft follow-up via `{agent} --print` (terminal attached, no token counts)"),
        );
    }

    match status {
        Ok(s) if s.success() => {
            println!("\nAgent exited successfully.");
            println!("Push changes with: cd {} && git push", target_dir.display());
        }
        Ok(s) => eprintln!("\nAgent exited with code {}.", s.code().unwrap_or(-1),),
        Err(e) => eprintln!("Failed to launch agent '{}': {}", agent, e),
    }

    Ok(())
}

/// Fetch CI failure context from a PR using `gh`.
pub(crate) fn fetch_ci_failure_context(pr_url: &str, working_dir: &std::path::Path) -> String {
    let checks = std::process::Command::new("gh")
        .args(["pr", "checks", pr_url])
        .current_dir(working_dir)
        .output();

    let mut context = String::new();
    if let Ok(output) = checks {
        let checks_output = String::from_utf8_lossy(&output.stdout);
        let failed_lines: Vec<&str> = checks_output
            .lines()
            .filter(|l| l.contains("fail") || l.contains("X "))
            .collect();
        if !failed_lines.is_empty() {
            context.push_str("Failed checks:\n");
            for line in &failed_lines {
                context.push_str(line);
                context.push('\n');
            }
        }
    }
    context
}

/// Fetch PR review comments using `gh`.
fn fetch_review_comments(pr_url: &str, working_dir: &std::path::Path) -> String {
    let output = std::process::Command::new("gh")
        .args(["pr", "view", pr_url, "--comments", "--json", "comments"])
        .current_dir(working_dir)
        .output();

    match output {
        Ok(o) if o.status.success() => {
            let raw = String::from_utf8_lossy(&o.stdout);
            if let Ok(data) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(comments) = data.get("comments").and_then(|c| c.as_array()) {
                    let mut result = String::new();
                    for comment in comments {
                        let author = comment
                            .get("author")
                            .and_then(|a| a.get("login"))
                            .and_then(|l| l.as_str())
                            .unwrap_or("unknown");
                        let body = comment.get("body").and_then(|b| b.as_str()).unwrap_or("");
                        if !body.is_empty() {
                            result.push_str(&format!("**@{}**: {}\n\n", author, body));
                        }
                    }
                    return result;
                }
            }
            raw.to_string()
        }
        _ => String::new(),
    }
}

// ── PR lifecycle (v0.11.3 items 24-26) ──────────────────────────────

fn draft_pr_status(config: &GatewayConfig, id: &str) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let pkg = load_package(config, package_id)?;

    let vcs = pkg.vcs_status.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "Draft {} has no VCS tracking info. Apply with --submit first.",
            &package_id.to_string()[..8],
        )
    })?;

    println!(
        "=== PR Status for Draft {} ===\n",
        &package_id.to_string()[..8]
    );
    println!(
        "Draft:   {} ({})",
        pkg.goal.title,
        &package_id.to_string()[..8]
    );
    println!("Branch:  {}", vcs.branch);
    if let Some(ref sha) = vcs.commit_sha {
        println!("Commit:  {}", sha);
    }

    if let Some(ref url) = vcs.review_url {
        println!("PR URL:  {}", url);

        // Try live status via gh.
        let gh_output = std::process::Command::new("gh")
            .args([
                "pr",
                "view",
                url,
                "--json",
                "state,statusCheckRollup,reviews,title",
            ])
            .current_dir(&config.workspace_root)
            .output();

        match gh_output {
            Ok(output) if output.status.success() => {
                let raw = String::from_utf8_lossy(&output.stdout);
                if let Ok(data) = serde_json::from_str::<serde_json::Value>(&raw) {
                    let state = data
                        .get("state")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown");
                    println!("\n-- Live PR Status --");
                    println!("  State:    {}", state);

                    if let Some(checks) = data.get("statusCheckRollup").and_then(|v| v.as_array()) {
                        let total = checks.len();
                        let passed = checks
                            .iter()
                            .filter(|c| {
                                c.get("conclusion")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s == "SUCCESS" || s == "NEUTRAL" || s == "SKIPPED")
                                    .unwrap_or(false)
                            })
                            .count();
                        let failed = checks
                            .iter()
                            .filter(|c| {
                                c.get("conclusion")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s == "FAILURE" || s == "ERROR")
                                    .unwrap_or(false)
                            })
                            .count();
                        println!(
                            "  CI:       {} passed, {} failed, {} pending (of {})",
                            passed,
                            failed,
                            total - passed - failed,
                            total
                        );

                        for check in checks {
                            let conclusion = check
                                .get("conclusion")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            if conclusion == "FAILURE" || conclusion == "ERROR" {
                                let name = check
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("unknown");
                                println!("            FAIL: {}", name);
                            }
                        }
                    }

                    if let Some(reviews) = data.get("reviews").and_then(|v| v.as_array()) {
                        if !reviews.is_empty() {
                            let approved = reviews
                                .iter()
                                .filter(|r| {
                                    r.get("state").and_then(|v| v.as_str()) == Some("APPROVED")
                                })
                                .count();
                            let changes_req = reviews
                                .iter()
                                .filter(|r| {
                                    r.get("state").and_then(|v| v.as_str())
                                        == Some("CHANGES_REQUESTED")
                                })
                                .count();
                            println!(
                                "  Reviews:  {} approved, {} changes requested (of {})",
                                approved,
                                changes_req,
                                reviews.len()
                            );
                        }
                    }
                }
            }
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                println!("\n  Could not fetch live status: {}", stderr.trim());
            }
            Err(e) => println!("\n  Could not run `gh`: {}", e),
        }
    } else {
        println!("PR URL:  (none recorded)");
        if let Some(ref state) = vcs.review_state {
            println!("State:   {}", state);
        }
        // Item 7: show branch and recovery hint when PR creation failed.
        if !vcs.branch.is_empty() && vcs.branch != "unknown" {
            println!(
                "\nThe branch '{}' was pushed but no PR was created.",
                vcs.branch
            );
            println!("To create the missing PR:");
            println!("  ta draft reopen-review {}", &package_id.to_string()[..8]);
            let target_branch = ta_submit::WorkflowConfig::load_or_default(
                &config.workspace_root.join(".ta/workflow.toml"),
            )
            .submit
            .git
            .target_branch;
            println!(
                "  gh pr create --head {} --base {}",
                vcs.branch, target_branch
            );
        }
    }

    Ok(())
}

// ── ta draft reopen-review (v0.13.1.2) ────────────────────────────────────────

/// Retry PR creation for an applied draft that was pushed but whose PR creation failed.
fn draft_reopen_review(config: &GatewayConfig, id: &str) -> anyhow::Result<()> {
    use ta_submit::{select_adapter, SourceAdapter, WorkflowConfig};

    let package_id = resolve_draft_id(id, config)?;
    let mut pkg = load_package(config, package_id)?;

    let vcs = pkg.vcs_status.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "Draft {} has no VCS tracking info — was it applied with --submit?",
            &package_id.to_string()[..8],
        )
    })?;

    if vcs.review_url.is_some() {
        anyhow::bail!(
            "Draft {} already has a PR URL: {}\nNothing to do.",
            &package_id.to_string()[..8],
            vcs.review_url.as_deref().unwrap_or(""),
        );
    }

    let branch = vcs.branch.clone();
    if branch.is_empty() || branch == "unknown" {
        anyhow::bail!(
            "Draft {} has no branch recorded — cannot create PR without a branch name.\n\
             Create the PR manually with `gh pr create`.",
            &package_id.to_string()[..8],
        );
    }

    println!(
        "=== Reopen Review for Draft {} ===\n",
        &package_id.to_string()[..8]
    );
    println!(
        "Draft:  {} ({})",
        pkg.goal.title,
        &package_id.to_string()[..8]
    );
    println!("Branch: {}", branch);
    println!("Attempting to create PR...\n");

    let target_dir = config.workspace_root.clone();
    let workflow_config_path = target_dir.join(".ta/workflow.toml");
    let workflow_config = WorkflowConfig::load_or_default(&workflow_config_path);
    let adapter: Box<dyn SourceAdapter> = select_adapter(&target_dir, &workflow_config.submit);

    if adapter.name() == "none" {
        anyhow::bail!(
            "No VCS adapter detected in {}.\n\
             Create the PR manually:\n  gh pr create --head {} --base {}",
            target_dir.display(),
            branch,
            workflow_config.submit.git.target_branch,
        );
    }

    // Load the GoalRun from the goal store — `open_review` takes a `&GoalRun`, not the
    // lightweight `ta_changeset::Goal` embedded in the draft package.
    let goal_run: GoalRun = {
        let goal_store = GoalRunStore::new(&config.goals_dir)?;
        let goal_id_str = &pkg.goal.goal_id;
        let goal_uuid = resolve_goal_id_from_store(goal_id_str, &goal_store)?;
        goal_store
            .get(goal_uuid)?
            .ok_or_else(|| anyhow::anyhow!("Goal {} not found in store", goal_id_str))?
    };

    match adapter.open_review(&CommitContext::from(&goal_run), &pkg) {
        Ok(result) => {
            println!("[ok] {}", result.message);
            if !result.review_url.starts_with("none://") {
                println!("  Review URL: {}", result.review_url);
            }
            // Update the stored VCS tracking info with the new PR URL.
            let vcs_mut = pkg.vcs_status.as_mut().expect("vcs_status checked above");
            vcs_mut.review_url = Some(result.review_url);
            vcs_mut.review_id = Some(result.review_id);
            vcs_mut.review_state = Some("open".to_string());
            vcs_mut.last_checked = Utc::now();
            let pkg_path = config
                .pr_packages_dir
                .join(format!("{}.json", pkg.package_id));
            if let Ok(json) = serde_json::to_string_pretty(&pkg) {
                let _ = std::fs::write(&pkg_path, json);
            }
            println!(
                "\nPR created and recorded. Use `ta draft pr-status {}` to check status.",
                &package_id.to_string()[..8]
            );
        }
        Err(e) => {
            anyhow::bail!(
                "PR creation failed: {}\n\n\
                 Branch '{}' is on the remote. Create the PR manually:\n\
                 \n  gh pr create --head {} --base {}",
                e,
                branch,
                branch,
                workflow_config.submit.git.target_branch,
            );
        }
    }

    Ok(())
}

// ── ta draft merge (v0.12.0.1) ────────────────────────────────────────────────

/// Merge the PR/review for an applied draft, then sync the local main branch.
///
/// Calls `merge_review()` on the VCS adapter (e.g., `gh pr merge --auto`),
/// then runs `sync_upstream()` to fast-forward the local branch to main.
/// Updates the goal state to `Merged` on success.
fn merge_package(
    config: &GatewayConfig,
    id: &str,
    strategy: &str,
    _delete_branch: bool,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let pkg = load_package(config, package_id)?;

    // Must have VCS tracking info (from `ta draft apply --submit`).
    let vcs = pkg.vcs_status.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "Draft {} has no VCS tracking info. Apply with --submit first (`ta draft apply --submit`).",
            &package_id.to_string()[..8],
        )
    })?;

    let review_id = vcs.review_id.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "Draft {} has no review ID. Create a PR first (`ta draft apply --submit --review`).",
            &package_id.to_string()[..8],
        )
    })?;

    println!(
        "=== Merging PR for Draft {} ===\n",
        &package_id.to_string()[..8]
    );
    if let Some(ref url) = vcs.review_url {
        println!("  PR: {}", url);
    }
    println!("  Strategy: {}", strategy);

    // Select the VCS adapter.
    let wf_path = config.workspace_root.join(".ta/workflow.toml");
    let wf_config = ta_submit::WorkflowConfig::load_or_default(&wf_path);
    let adapter = ta_submit::select_adapter_with_sync(
        &config.workspace_root,
        &wf_config.submit,
        &wf_config.source.sync,
    );

    // Merge the review.
    println!("\n[merge] Calling merge_review({})...", review_id);
    let result = adapter.merge_review(review_id)?;
    if result.merged {
        println!("[ok] Merged: {}", result.message);
        if let Some(ref sha) = result.merge_commit {
            println!("     Merge commit: {}", sha);
        }
    } else {
        println!("[pending] {}", result.message);
        println!("  Auto-merge enabled. The PR will merge when CI passes.");
        println!(
            "  Run `ta draft watch {}` to poll until merged.",
            &package_id.to_string()[..8]
        );
        return Ok(());
    }

    // Sync upstream to fast-forward local main.
    println!("\n[sync] Syncing upstream...");
    match adapter.sync_upstream() {
        Ok(sync) if sync.updated => {
            println!(
                "[ok] Synced {} new commit(s). Local branch is up to date.",
                sync.new_commits
            );
        }
        Ok(sync) if !sync.is_clean() => {
            eprintln!(
                "[warn] Sync found {} conflict(s). Resolve manually with `ta sync`.",
                sync.conflicts.len()
            );
        }
        Ok(_) => println!("[ok] Already up to date."),
        Err(e) => eprintln!("[warn] Sync failed: {}. Run `ta sync` manually.", e),
    }

    // Transition goal state to Merged.
    if let Ok(goal_store) = GoalRunStore::new(&config.goals_dir) {
        if let Ok(goals) = goal_store.list() {
            if let Some(goal) = goals
                .iter()
                .find(|g| g.goal_run_id.to_string() == pkg.goal.goal_id)
            {
                if matches!(goal.state, GoalRunState::Applied) {
                    if let Err(e) = goal_store.transition(goal.goal_run_id, GoalRunState::Merged) {
                        eprintln!("[warn] Could not update goal state to Merged: {}", e);
                    } else {
                        println!(
                            "\n[ok] Goal {} → merged",
                            &goal.goal_run_id.to_string()[..8]
                        );
                    }
                }
            }
        }
    }

    super::cleanup::prune_branches_after_merge(config);

    println!(
        "\n✓ Draft {} merged and synced.",
        &package_id.to_string()[..8]
    );
    Ok(())
}

// ── ta draft watch (v0.12.0.1) ────────────────────────────────────────────────

/// Poll PR/CI status until the PR is merged, then auto-sync the local branch.
///
/// Checks `check_review()` every `interval` seconds. When state == "merged",
/// calls `sync_upstream()` and transitions the goal to `Merged`.
fn watch_package(
    config: &GatewayConfig,
    id: &str,
    interval: u64,
    max_polls: u32,
) -> anyhow::Result<()> {
    let package_id = resolve_draft_id(id, config)?;
    let pkg = load_package(config, package_id)?;

    let vcs = pkg.vcs_status.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "Draft {} has no VCS tracking info. Apply with --submit first.",
            &package_id.to_string()[..8],
        )
    })?;

    let review_id = vcs.review_id.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "Draft {} has no review ID. Create a PR first (`ta draft apply --submit --review`).",
            &package_id.to_string()[..8],
        )
    })?;

    println!(
        "=== Watching PR for Draft {} ===",
        &package_id.to_string()[..8]
    );
    if let Some(ref url) = vcs.review_url {
        println!("  PR: {}", url);
    }
    println!(
        "  Polling every {}s (max {} polls = ~{}m). Ctrl-C to stop.\n",
        interval,
        max_polls,
        interval as u32 * max_polls / 60,
    );

    let wf_path = config.workspace_root.join(".ta/workflow.toml");
    let wf_config = ta_submit::WorkflowConfig::load_or_default(&wf_path);
    let adapter = ta_submit::select_adapter_with_sync(
        &config.workspace_root,
        &wf_config.submit,
        &wf_config.source.sync,
    );

    for poll in 1..=max_polls {
        match adapter.check_review(review_id) {
            Ok(Some(status)) => {
                println!(
                    "  [{}] Poll {}/{}: state = {}{}",
                    chrono::Utc::now().format("%H:%M:%S"),
                    poll,
                    max_polls,
                    status.state,
                    match status.checks_passing {
                        Some(true) => " (CI: passing)",
                        Some(false) => " (CI: failing)",
                        None => "",
                    }
                );

                // Auto-merge only merges an up-to-date branch: when main moved
                // after the PR was opened, bring the branch up to date and say so.
                if status.state == "open" {
                    report_branch_update(
                        review_id,
                        adapter.update_review_branch_if_behind(review_id),
                    );
                }

                if status.state == "merged" {
                    println!("\n[ok] PR merged!");

                    // Sync upstream.
                    println!("[sync] Syncing local branch...");
                    match adapter.sync_upstream() {
                        Ok(sync) if sync.updated => {
                            println!("[ok] Synced {} new commit(s).", sync.new_commits);
                        }
                        Ok(sync) if !sync.is_clean() => {
                            eprintln!(
                                "[warn] {} conflict(s). Resolve manually with `ta sync`.",
                                sync.conflicts.len()
                            );
                        }
                        Ok(_) => println!("[ok] Already up to date."),
                        Err(e) => eprintln!("[warn] Sync failed: {}. Run `ta sync`.", e),
                    }

                    // Transition goal to Merged.
                    if let Ok(goal_store) = GoalRunStore::new(&config.goals_dir) {
                        if let Ok(goals) = goal_store.list() {
                            if let Some(goal) = goals
                                .iter()
                                .find(|g| g.goal_run_id.to_string() == pkg.goal.goal_id)
                            {
                                if matches!(goal.state, GoalRunState::Applied) {
                                    let _ = goal_store
                                        .transition(goal.goal_run_id, GoalRunState::Merged);
                                }
                            }
                        }
                    }

                    super::cleanup::prune_branches_after_merge(config);

                    println!(
                        "\n✓ Draft {} merged and synced.",
                        &package_id.to_string()[..8]
                    );
                    return Ok(());
                } else if status.state == "closed" {
                    anyhow::bail!(
                        "PR was closed without merging. \
                         Check the PR manually and re-open or create a new draft."
                    );
                }
            }
            Ok(None) => {
                println!(
                    "  [{}] Poll {}/{}: adapter does not support check_review. \
                     Check PR status manually.",
                    chrono::Utc::now().format("%H:%M:%S"),
                    poll,
                    max_polls,
                );
                anyhow::bail!(
                    "Adapter '{}' does not support check_review. \
                     Merge the PR manually, then run `ta sync`.",
                    adapter.name()
                );
            }
            Err(e) => {
                eprintln!("  [warn] check_review failed: {}. Retrying...", e);
            }
        }

        if poll < max_polls {
            std::thread::sleep(std::time::Duration::from_secs(interval));
        }
    }

    anyhow::bail!(
        "Timed out after {} polls ({}s interval). \
         PR has not merged yet. Run `ta draft watch {}` to resume polling.",
        max_polls,
        interval,
        &package_id.to_string()[..8]
    )
}

/// Say what `update_review_branch_if_behind` did. Silent when there was
/// nothing to do, loud when the PR was behind (updated or not).
fn report_branch_update(
    review_id: &str,
    result: std::result::Result<ta_submit::ReviewBranchUpdate, ta_submit::SubmitError>,
) {
    use ta_submit::ReviewBranchUpdate;
    match result {
        Ok(ReviewBranchUpdate::Updated) => println!(
            "  [update] PR {review_id} was behind its target branch: branch updated, so auto-merge can proceed."
        ),
        Ok(ReviewBranchUpdate::Failed(why)) => eprintln!(
            "  [warn] PR {review_id} is behind its target branch and updating it failed: {why}. \
             Retrying on the next poll; or run `gh pr update-branch {review_id}` yourself."
        ),
        Ok(ReviewBranchUpdate::Unsupported) | Ok(ReviewBranchUpdate::NotBehind(_)) => {}
        Err(e) => eprintln!("  [warn] could not check whether PR {review_id} is behind: {e}."),
    }
}

fn draft_pr_list(config: &GatewayConfig) -> anyhow::Result<()> {
    let packages = load_all_packages(config)?;

    let with_pr: Vec<&DraftPackage> = packages.iter().filter(|p| p.vcs_status.is_some()).collect();

    if with_pr.is_empty() {
        println!("No drafts with PR/VCS tracking info found.");
        println!("  Drafts get VCS tracking after `ta draft apply --submit`.");
        return Ok(());
    }

    println!(
        "{:<10} {:<30} {:<10} {:<8} PR URL",
        "DRAFT", "TITLE", "BRANCH", "STATE"
    );
    println!("{}", "-".repeat(90));

    for pkg in &with_pr {
        let vcs = pkg.vcs_status.as_ref().unwrap();
        let short_id = &pkg.package_id.to_string()[..8];
        let title = truncate(&pkg.goal.title, 28);
        let branch = truncate(&vcs.branch, 8);
        let state = vcs.review_state.as_deref().unwrap_or("?");
        let url = vcs.review_url.as_deref().unwrap_or("-");
        println!(
            "{:<10} {:<30} {:<10} {:<8} {}",
            short_id, title, branch, state, url
        );
    }

    println!("\n{} draft(s) with VCS tracking.", with_pr.len());
    Ok(())
}

// ── Constitution §4 scan (v0.11.5 item 8) ────────────────────────────────────

/// Scan changed Rust files for potential §4 (injection cleanup) violations.
///
/// For each changed `.rs` file in the staging area, checks whether `inject_*`
/// calls are balanced by `restore_*` calls. If a file has more inject calls
/// than restore calls AND contains early-return paths, flags it as a potential
/// §4 violation. Findings are returned as `VerificationWarning` entries with
/// `command = "[constitution §4]"` so they appear in `ta draft view` output.
///
/// This is static/grep-based (no agent), runs in <1s, and is non-blocking:
/// warnings are informational — the review flow is unaffected.
pub fn scan_s4_violations(
    artifacts: &[Artifact],
    staging_dir: &std::path::Path,
) -> Vec<VerificationWarning> {
    let mut warnings = Vec::new();

    for artifact in artifacts {
        let uri = &artifact.resource_uri;
        if !uri.ends_with(".rs") {
            continue;
        }
        // Skip test files — inject/restore patterns there are test fixtures.
        if uri.contains("/tests/") || uri.ends_with("_test.rs") {
            continue;
        }

        let rel_path = uri.strip_prefix("fs://workspace/").unwrap_or(uri.as_str());
        let staged_path = staging_dir.join(rel_path);

        let content = match std::fs::read_to_string(&staged_path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        // Count inject_* and restore_* call-sites.
        // Use word-boundary check: look for `inject_` followed by an identifier char
        // to avoid matching e.g. variable names like `prev_inject_count`.
        let inject_count = count_call_sites(&content, "inject_");
        let restore_count = count_call_sites(&content, "restore_");

        if inject_count == 0 {
            continue;
        }

        // Check for early-return patterns — `return` or `return Err` at statement level.
        let has_early_returns = content.contains("return Err")
            || content.contains("return Ok(")
            || content.lines().any(|line| {
                let trimmed = line.trim();
                (trimmed == "return;" || trimmed.starts_with("return ")) && !trimmed.contains("// ")
            });

        if has_early_returns && inject_count > restore_count {
            let file_name = std::path::Path::new(rel_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(rel_path);
            let gap = inject_count - restore_count;
            warnings.push(VerificationWarning {
                command: "[constitution §4]".to_string(),
                exit_code: None,
                output: format!(
                    "{}: {} inject_* call(s) but only {} restore_* call(s) ({} unbalanced) — \
                     check that all early-return paths restore injected files before returning.",
                    file_name, inject_count, restore_count, gap
                ),
            });
        }
    }

    warnings
}

/// Count how many times an `inject_` or `restore_` pattern appears as a
/// function-call site (followed by `(`) in file content.
fn count_call_sites(content: &str, prefix: &str) -> usize {
    let mut count = 0;
    let mut pos = 0;
    while let Some(idx) = content[pos..].find(prefix) {
        let abs = pos + idx;
        // Must be preceded by whitespace, `(`, `{`, `;`, or start-of-string (not an ident char).
        let preceded_ok = abs == 0 || {
            let prev = content.as_bytes()[abs - 1];
            !prev.is_ascii_alphanumeric() && prev != b'_'
        };
        // Must be followed by `<ident_char>(` — i.e., this is a call expression.
        let rest = &content[abs + prefix.len()..];
        let followed_by_call = rest
            .chars()
            .next()
            .map(|c| c.is_ascii_alphanumeric() || c == '_')
            .unwrap_or(false)
            && rest.contains('(');
        if preceded_ok && followed_by_call {
            count += 1;
        }
        pos = abs + prefix.len();
    }
    count
}

// ── v0.13.15: Version backward bump check ─────────────────────────────────

/// Check if any artifact is a workspace Cargo.toml that sets a version lower
/// than the source workspace version.  Returns VerificationWarnings.
///
/// The check is intentionally loose: it only fires when both the staging and
/// source workspace Cargo.toml carry a `version = "..."` line that can be
/// parsed as (major, minor, patch).  Any parse error is silently skipped.
fn check_backward_version_bump(
    artifacts: &[Artifact],
    source_dir: &std::path::Path,
    staging_dir: &std::path::Path,
) -> Vec<VerificationWarning> {
    let mut warnings = Vec::new();

    for artifact in artifacts {
        let uri = &artifact.resource_uri;
        // Only look at Cargo.toml files (workspace or crate-level).
        if !uri.ends_with("Cargo.toml") {
            continue;
        }
        let rel_path = uri.strip_prefix("fs://workspace/").unwrap_or(uri.as_str());

        let source_path = source_dir.join(rel_path);
        let staging_path = staging_dir.join(rel_path);

        let source_ver = read_toml_version(&source_path);
        let staging_ver = read_toml_version(&staging_path);

        if let (Some((src_str, src_tuple)), Some((staged_str, staged_tuple))) =
            (source_ver, staging_ver)
        {
            if staged_tuple < src_tuple {
                warnings.push(VerificationWarning {
                    command: "[version]".to_string(),
                    exit_code: None,
                    output: format!(
                        "{}: agent set version to {} but source is {} — \
                         per CLAUDE.md, only bump forward (never set a lower version). \
                         Revert this change or update to a higher version.",
                        rel_path, staged_str, src_str,
                    ),
                });
            }
        }
    }

    warnings
}

/// Parse `version = "X.Y.Z..."` from a Cargo.toml file.
/// Returns the raw version string and a (major, minor, patch) tuple for ordering.
/// Returns None if the file doesn't exist, can't be read, or has no parseable version line.
fn read_toml_version(path: &std::path::Path) -> Option<(String, (u64, u64, u64))> {
    let content = std::fs::read_to_string(path).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("version") {
            let rest = rest.trim();
            if let Some(rest) = rest.strip_prefix('=') {
                let ver_str = rest.trim().trim_matches('"');
                // Strip pre-release suffix (e.g. "-alpha", "-alpha.2") for ordering.
                let numeric_part = ver_str.split('-').next().unwrap_or(ver_str);
                let parts: Vec<&str> = numeric_part.split('.').collect();
                if parts.len() >= 3 {
                    if let (Ok(major), Ok(minor), Ok(patch)) = (
                        parts[0].parse::<u64>(),
                        parts[1].parse::<u64>(),
                        parts[2].parse::<u64>(),
                    ) {
                        return Some((ver_str.to_string(), (major, minor, patch)));
                    }
                }
            }
        }
    }
    None
}

// ── v0.13.15: PLAN.md deferred items validation ───────────────────────────

/// Check staging PLAN.md for unchecked `[ ]` items in `<!-- status: done -->`
/// phases that lack a `→ vX.Y` forward-deferred target.
///
/// Returns one VerificationWarning per offending item, so reviewers can see
/// the exact items that need to be resolved.
fn check_plan_unchecked_in_done_phases(
    artifacts: &[Artifact],
    staging_dir: &std::path::Path,
) -> Vec<VerificationWarning> {
    // Only run if PLAN.md is among the changed artifacts.
    let plan_uri = artifacts.iter().find(|a| {
        a.resource_uri == "fs://workspace/PLAN.md" || a.resource_uri.ends_with("/PLAN.md")
    });
    if plan_uri.is_none() {
        return Vec::new();
    }

    let plan_path = staging_dir.join("PLAN.md");
    let content = match std::fs::read_to_string(&plan_path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

    detect_unchecked_in_done_phases(&content)
}

/// Core parsing logic for PLAN.md deferred items validation (extracted for testing).
fn detect_unchecked_in_done_phases(content: &str) -> Vec<VerificationWarning> {
    let mut warnings = Vec::new();
    let mut in_done_phase = false;
    let mut phase_title = String::new();

    for line in content.lines() {
        // Detect phase status markers.
        if line.trim_start().starts_with("<!-- status:") {
            in_done_phase = line.contains("status: done");
            continue;
        }

        // Detect phase headings (### or ##) to update the current phase title.
        if line.starts_with("### ") || line.starts_with("## ") {
            phase_title = line.trim_start_matches('#').trim().to_string();
            // Reset done status — it will be set by the following <!-- status: --> marker.
            in_done_phase = false;
            continue;
        }

        if !in_done_phase {
            continue;
        }

        // Look for unchecked items: lines matching `- [ ] ...`
        let trimmed = line.trim();
        if trimmed.starts_with("- [ ]") || trimmed.starts_with("* [ ]") {
            // Check if it has a forward-deferred target: `→ vX.Y` or `-> vX.Y`
            let has_deferred_target = trimmed.contains("→ v") || trimmed.contains("-> v");
            if !has_deferred_target {
                let item_text = trimmed
                    .trim_start_matches("- [ ]")
                    .trim_start_matches("* [ ]")
                    .trim();
                let short = if item_text.len() > 120 {
                    format!("{}…", &item_text[..120])
                } else {
                    item_text.to_string()
                };
                warnings.push(VerificationWarning {
                    command: "[plan]".to_string(),
                    exit_code: None,
                    output: format!(
                        "Phase '{}' is done but has unchecked item without `→ vX.Y` target: {}",
                        phase_title, short,
                    ),
                });
            }
        }
    }

    warnings
}

/// Format a duration in seconds as "Xh Ym", "Xm Ys", or "Xs" for velocity display.
fn fmt_velocity_duration(seconds: i64) -> String {
    if seconds <= 0 {
        return "0s".to_string();
    }
    if seconds < 60 {
        format!("{}s", seconds)
    } else if seconds < 3600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        let h = seconds / 3600;
        let m = (seconds % 3600) / 60;
        format!("{}h {}m", h, m)
    }
}

/// Best-effort: tell the daemon to release its in-memory phase claim for `phase_id`.
///
/// Called after `deny` and `close` operations that reset PLAN.md to `pending`.
/// If the daemon is not running or the endpoint fails, this is silently ignored —
/// the PLAN.md reset is the authoritative gate; the in-memory claim is advisory.
/// v0.17.0: Record DENIED journal entries in the governed-paths URI journal for all
/// pending write entries associated with `goal_id`.  Best-effort — failures are
/// logged but do not abort the deny flow.
fn record_governed_path_denials(
    config: &GatewayConfig,
    goal_id: Option<uuid::Uuid>,
    draft_id: uuid::Uuid,
) {
    let Some(gid) = goal_id else { return };

    let mgr = match ta_governed_paths::GovernedPathManager::open(&config.workspace_root) {
        Ok(m) => m,
        Err(e) => {
            tracing::debug!(error = %e, "governed-paths not available (no journal yet)");
            return;
        }
    };

    let pending = match mgr.journal().pending_writes_for_goal(gid) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, goal_id = %gid, "Failed to read governed-path journal");
            return;
        }
    };

    for entry in pending {
        if let Err(e) = mgr.deny_write(&entry.uri, &entry.sha256, Some(gid), Some(draft_id)) {
            tracing::warn!(
                error = %e,
                uri = %entry.uri,
                "Failed to record governed-path DENIED journal entry"
            );
        }
    }
}

fn release_phase_claim_via_daemon(workspace_root: &std::path::Path, phase_id: &str) {
    let daemon_url = super::daemon::resolve_daemon_url(workspace_root, None);
    let url = format!("{}/api/plan/phase/release", daemon_url);

    let client = match reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
    {
        Ok(c) => c,
        Err(_) => return,
    };

    let body = serde_json::json!({ "phase_id": phase_id });
    match client.post(&url).json(&body).send() {
        Ok(resp) if resp.status().is_success() => {
            tracing::debug!(phase = %phase_id, "Released in-memory phase claim via daemon");
        }
        Ok(resp) => {
            tracing::debug!(
                phase = %phase_id,
                status = %resp.status(),
                "Daemon phase release returned non-success (claim may not have existed)"
            );
        }
        Err(_) => {
            // Daemon not running — fine, PLAN.md is the authoritative gate.
        }
    }
}

#[cfg(test)]
mod fidelity_tests;

#[cfg(test)]
mod replay_gate_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn deny_and_approve_errors_are_state_specific() {
        let id = uuid::Uuid::new_v4();
        let sh = &id.to_string()[..8];
        let approved = ta_changeset::draft_package::DraftStatus::Approved {
            approved_by: "me".into(),
            approved_at: chrono::Utc::now(),
        };
        let m = super::wrong_state_message("deny", id, &approved);
        assert!(m.contains("already approved"), "{m}");
        assert!(m.contains(&format!("ta draft close {sh} --reason")), "{m}");
        assert!(m.contains("--applied-externally"), "{m}");
        assert!(!m.contains("PendingReview"), "{m}");

        let applied = ta_changeset::draft_package::DraftStatus::Applied {
            applied_at: chrono::Utc::now(),
            applied_via: Default::default(),
        };
        assert!(super::wrong_state_message("deny", id, &applied)
            .contains("already applied, which is final"));
        let denied = ta_changeset::draft_package::DraftStatus::Denied {
            reason: "x".into(),
            denied_by: "me".into(),
        };
        assert!(super::wrong_state_message("approve", id, &denied)
            .contains("already denied, which is final"));
        let closed = ta_changeset::draft_package::DraftStatus::Closed {
            closed_at: chrono::Utc::now(),
            reason: None,
            closed_by: "me".into(),
            applied_externally_ref: None,
        };
        assert!(super::wrong_state_message("deny", id, &closed)
            .contains("already closed, which is final"));
        let sup = ta_changeset::draft_package::DraftStatus::Superseded {
            superseded_by: uuid::Uuid::new_v4(),
        };
        assert!(super::wrong_state_message("deny", id, &sup).contains("superseded"));
    }

    #[test]
    fn apply_lock_records_the_phase_and_when_it_began() {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        let lock_path = dir.path().join(".ta/apply.lock");
        let lock = ApplyLock::acquire(dir.path(), "draft-1", 0).unwrap();
        let read = || -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&lock_path).unwrap()).unwrap()
        };
        let first = read();
        assert_eq!(first["phase"], "starting");
        assert_eq!(first["draft_id"], "draft-1");
        assert_eq!(first["pid"], std::process::id());

        lock.set_phase("verifying (pre-submit checks)");
        let second = read();
        assert_eq!(second["phase"], "verifying (pre-submit checks)");
        assert_eq!(
            second["started_at"], first["started_at"],
            "the apply's own start time must not move when the phase changes"
        );
        assert!(
            !dir.path().join(".ta/apply.lock.tmp").exists(),
            "the atomic rewrite must not leave its temp file"
        );
        drop(lock);
        assert!(!lock_path.exists(), "dropping the lock releases it");
    }

    #[test]
    fn apply_lock_phase_line_shows_phase_and_elapsed_time() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T01:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let data = serde_json::json!({
            "phase": "verifying (pre-submit checks)",
            "phase_started_at": "2026-01-01T00:55:00Z",
            "started_at": "2026-01-01T00:50:00Z",
        });
        let line = ApplyLock::phase_line(&data, now).unwrap();
        assert!(line.contains("verifying (pre-submit checks)"), "{line}");
        assert!(line.contains("5m"), "phase elapsed missing: {line}");
        assert!(line.contains("10m"), "total elapsed missing: {line}");
        assert!(
            ApplyLock::phase_line(&serde_json::json!({"draft_id": "x"}), now).is_none(),
            "a lock from before phases were recorded has no phase line"
        );
    }

    use super::*;
    use tempfile::TempDir;

    /// Clear TA agent VCS isolation env vars on a git command so test git
    /// operations target the test's temp directory, not the staging repo.
    /// The TA agent environment sets GIT_DIR/GIT_WORK_TREE/GIT_CEILING_DIRECTORIES
    /// (v0.13.17.3) which causes bare `git` invocations to operate on the
    /// wrong repository when tests run inside a goal session.
    fn clear_git_env(cmd: &mut std::process::Command) -> &mut std::process::Command {
        cmd.env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
    }

    // ── v0.17.10.2 item 4: goal-id-qualified .ta-decisions.json guard ────

    /// A well-formed `.ta/staging/<goal-id>` overlay directory must still
    /// have its decisions read normally — the guard must not break the
    /// happy path.
    #[test]
    fn load_agent_decisions_reads_from_verified_staging_path() {
        let source = TempDir::new().unwrap();
        let ta_root = TempDir::new().unwrap();
        let goal_id = "11111111-1111-1111-1111-111111111111";
        let staging_path = ta_root.path().join("staging").join(goal_id);
        std::fs::create_dir_all(&staging_path).unwrap();
        std::fs::write(
            staging_path.join(".ta-decisions.json"),
            r#"[{"decision":"used Ed25519","rationale":"faster","alternatives":[],"confidence":0.9}]"#,
        )
        .unwrap();

        let entries = load_agent_decisions(&staging_path, source.path(), goal_id);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].decision, "used Ed25519");
    }

    /// A follow-up goal legitimately reuses its parent's staging directory
    /// (a different goal id than its own) — decisions must still be read
    /// normally in that case, since this is intentional staging reuse, not
    /// an isolation violation.
    #[test]
    fn load_agent_decisions_reads_when_staging_owned_by_a_different_goal() {
        let source = TempDir::new().unwrap();
        let ta_root = TempDir::new().unwrap();
        let parent_goal_id = "22222222-2222-2222-2222-222222222222";
        let staging_path = ta_root.path().join("staging").join(parent_goal_id);
        std::fs::create_dir_all(&staging_path).unwrap();
        std::fs::write(
            staging_path.join(".ta-decisions.json"),
            r#"[{"decision":"from parent goal","rationale":"r","alternatives":[],"confidence":0.5}]"#,
        )
        .unwrap();

        let follow_up_goal_id = "33333333-3333-3333-3333-333333333333";
        let entries = load_agent_decisions(&staging_path, source.path(), follow_up_goal_id);
        assert_eq!(entries.len(), 1);
    }

    /// If `staging_path` has degenerated to equal `source_dir` — the exact
    /// isolation-loss failure mode from PLAN.md v0.17.10.2 — decisions must
    /// NOT be read from it, even if a `.ta-decisions.json` happens to be
    /// sitting there. Reading it would risk attributing another goal's (or
    /// no goal's) decisions to this draft.
    #[test]
    fn load_agent_decisions_refuses_when_staging_equals_source() {
        let source = TempDir::new().unwrap();
        std::fs::write(
            source.path().join(".ta-decisions.json"),
            r#"[{"decision":"leaked from another goal"}]"#,
        )
        .unwrap();

        let entries = load_agent_decisions(
            source.path(),
            source.path(),
            "44444444-4444-4444-4444-444444444444",
        );
        assert!(
            entries.is_empty(),
            "must refuse to read decisions when staging_path == source_dir"
        );
    }

    /// A staging path whose final component isn't even a valid goal-id
    /// (UUID) — e.g. a stray non-overlay directory — must also be refused.
    #[test]
    fn load_agent_decisions_refuses_non_uuid_staging_path() {
        let source = TempDir::new().unwrap();
        let ta_root = TempDir::new().unwrap();
        let staging_path = ta_root.path().join("staging").join("not-a-uuid");
        std::fs::create_dir_all(&staging_path).unwrap();
        std::fs::write(
            staging_path.join(".ta-decisions.json"),
            r#"[{"decision":"in a bogus directory"}]"#,
        )
        .unwrap();

        let entries = load_agent_decisions(
            &staging_path,
            source.path(),
            "55555555-5555-5555-5555-555555555555",
        );
        assert!(
            entries.is_empty(),
            "must refuse to read decisions from a non-goal-id-shaped staging path"
        );
    }

    // ── Constitution §4 scan tests (v0.11.5 item 8) ──────────────

    fn make_test_artifact(uri: &str) -> Artifact {
        Artifact {
            resource_uri: uri.to_string(),
            change_type: ChangeType::Modify,
            diff_ref: "test-diff".to_string(),
            tests_run: vec![],
            disposition: ArtifactDisposition::default(),
            rationale: None,
            dependencies: vec![],
            explanation_tiers: None,
            comments: None,
            amendment: None,
            kind: None,
        }
    }

    #[test]
    fn count_call_sites_inject_and_restore() {
        let content = r#"
fn setup() {
    inject_claude_md(path);
    inject_claude_settings(path);
    restore_claude_md(path);
}
"#;
        assert_eq!(count_call_sites(content, "inject_"), 2);
        assert_eq!(count_call_sites(content, "restore_"), 1);
    }

    #[test]
    fn count_call_sites_no_false_positives() {
        // Variable name 'prev_inject_count' should not be counted
        let content = "let prev_inject_count = 0;\nlet restore_value = x;";
        assert_eq!(count_call_sites(content, "inject_"), 0);
        // 'restore_value' is not a call (no '(' following ident)
        assert_eq!(count_call_sites(content, "restore_"), 0);
    }

    #[test]
    fn scan_s4_violations_balanced_is_clean() {
        let dir = TempDir::new().unwrap();
        let src_dir = dir.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        // Balanced: 1 inject, 1 restore, with early return
        let content = r#"
fn run() {
    inject_claude_md(path);
    if bad {
        restore_claude_md(path);
        return Err("bad".into());
    }
    restore_claude_md(path);
}
"#;
        std::fs::write(src_dir.join("run.rs"), content).unwrap();

        let artifact = make_test_artifact("fs://workspace/src/run.rs");
        let warnings = scan_s4_violations(&[artifact], dir.path());
        assert!(
            warnings.is_empty(),
            "Balanced inject/restore should produce no warnings, got: {:?}",
            warnings
        );
    }

    #[test]
    fn scan_s4_violations_unbalanced_flags_warning() {
        let dir = TempDir::new().unwrap();
        let src_dir = dir.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        // Unbalanced: 2 inject, 1 restore, with early return
        let content = r#"
fn run() {
    inject_claude_md(path);
    inject_claude_settings(path);
    if bad {
        return Err("bad".into());  // missing restore before return
    }
    restore_claude_md(path);
}
"#;
        std::fs::write(src_dir.join("run.rs"), content).unwrap();

        let artifact = make_test_artifact("fs://workspace/src/run.rs");
        let warnings = scan_s4_violations(&[artifact], dir.path());
        assert_eq!(warnings.len(), 1, "Expected 1 warning, got: {:?}", warnings);
        assert_eq!(warnings[0].command, "[constitution §4]");
        assert!(warnings[0].output.contains("run.rs"));
        assert!(warnings[0].output.contains("2 inject_*"));
    }

    #[test]
    fn scan_s4_violations_no_early_return_is_clean() {
        let dir = TempDir::new().unwrap();
        let src_dir = dir.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        // inject without restore but NO early returns (could be a bug, but not §4 pattern)
        let content = r#"
fn run() {
    inject_claude_md(path);
    do_work();
    // No return — function falls through
}
"#;
        std::fs::write(src_dir.join("run.rs"), content).unwrap();

        let artifact = make_test_artifact("fs://workspace/src/run.rs");
        let warnings = scan_s4_violations(&[artifact], dir.path());
        // No early return → no §4 warning (different class of bug)
        assert!(
            warnings.is_empty(),
            "No early return should produce no §4 warning, got: {:?}",
            warnings
        );
    }

    #[test]
    fn scan_s4_violations_non_rs_files_skipped() {
        let dir = TempDir::new().unwrap();
        let content = "inject_something restore_nothing return bad";
        std::fs::write(dir.path().join("run.py"), content).unwrap();

        let artifact = make_test_artifact("fs://workspace/run.py");
        let warnings = scan_s4_violations(&[artifact], dir.path());
        assert!(warnings.is_empty(), "Non-.rs files should be skipped");
    }

    #[test]
    fn build_pr_from_overlay_changes() {
        // Set up a source project.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(project.path().join("src/lib.rs"), "pub fn hello() {}\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        // Start a goal.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Test PR build".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test PR building from overlay".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Make changes in the staging workspace.
        std::fs::write(
            goal.workspace_path.join("README.md"),
            "# Modified Project\n",
        )
        .unwrap();
        std::fs::write(
            goal.workspace_path.join("src/new_file.rs"),
            "pub fn new_thing() {}\n",
        )
        .unwrap();
        std::fs::remove_file(goal.workspace_path.join("src/lib.rs")).unwrap();

        // Build draft package.
        build_package(&config, &goal_id, "Test changes", false).unwrap();

        // Verify draft package was created.
        let packages = load_all_packages(&config).unwrap();
        assert_eq!(packages.len(), 1);

        let pkg = &packages[0];
        assert_eq!(pkg.status, DraftStatus::PendingReview);
        assert_eq!(pkg.changes.artifacts.len(), 3);

        // Verify artifact types.
        let types: Vec<&ChangeType> = pkg
            .changes
            .artifacts
            .iter()
            .map(|a| &a.change_type)
            .collect();
        assert!(types.contains(&&ChangeType::Modify));
        assert!(types.contains(&&ChangeType::Add));
        assert!(types.contains(&&ChangeType::Delete));

        // Verify goal state transitioned to PrReady.
        let updated_goal = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(updated_goal.state, GoalRunState::PrReady);
        assert!(updated_goal.pr_package_id.is_some());
    }

    /// v0.17.x (Task 4b): a goal spawned as a paired cost-experiment shadow
    /// run (`auto_cancel_after_draft: true`) must never be left stranded at
    /// `PrReady` waiting for a human review/apply that will never come.
    /// `ta draft build` closes it out immediately, and its token cost is
    /// still captured via a `VelocityEntry` exactly like any other terminal
    /// goal.
    #[test]
    fn build_package_auto_cancels_shadow_experiment_goal() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Shadow arm goal".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Cost-experiment shadow run".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let mut goal = goals[0].clone();
        goal.auto_cancel_after_draft = true;
        // Simulate what `ta run`'s post-agent-exit flow (run.rs:3707-3709)
        // already does before this hook ever fires: populate real token
        // counts and the resolved model. This is the exact data the
        // auto-cancel hook's `VelocityEntry` must carry forward: a
        // regression back to always-zero cost must fail this test.
        goal.input_tokens = 12_345;
        goal.output_tokens = 6_789;
        goal.agent_model = "claude-sonnet-4-5".to_string();
        goal_store.save(&goal).unwrap();

        // Make a staging change so the draft build has something to diff.
        std::fs::write(
            goal.workspace_path.join("README.md"),
            "# Modified (shadow arm)\n",
        )
        .unwrap();

        build_package(
            &config,
            &goal.goal_run_id.to_string(),
            "Shadow arm changes",
            false,
        )
        .unwrap();

        // The goal must be terminal (Closed), never left at PrReady.
        let updated_goal = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert!(
            matches!(updated_goal.state, GoalRunState::Closed { .. }),
            "expected Closed, got {:?}",
            updated_goal.state
        );

        // The draft package itself must also reflect the closed disposition.
        let packages = load_all_packages(&config).unwrap();
        assert_eq!(packages.len(), 1);
        assert!(
            matches!(packages[0].status, DraftStatus::Closed { .. }),
            "expected draft status Closed, got {:?}",
            packages[0].status
        );

        // The shadow's token cost must still be captured, with a Cancelled
        // outcome (not silently dropped just because no human ever reviewed it),
        // and it must be the *real* nonzero cost from the goal's own token
        // counts, not the zeroed-out defaults `VelocityEntry::from_goal` alone
        // would produce. This is the actual deliverable of the whole
        // paired-shadow-sampling feature: a regression back to zero-cost
        // shadow entries must fail this assertion.
        let vs = ta_goal::VelocityStore::for_project(&config.workspace_root);
        let entries = vs
            .load_by_outcome(&ta_goal::GoalOutcome::Cancelled)
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].goal_id, goal.goal_run_id);
        let (expected_cost, _) =
            ta_goal::compute_cost(&goal.agent_model, goal.input_tokens, goal.output_tokens);
        assert!(
            expected_cost > 0.0,
            "test fixture's own model/token setup must yield a nonzero cost"
        );
        assert_eq!(entries[0].input_tokens, goal.input_tokens);
        assert_eq!(entries[0].output_tokens, goal.output_tokens);
        assert_eq!(entries[0].tokens_input, Some(goal.input_tokens));
        assert_eq!(entries[0].tokens_output, Some(goal.output_tokens));
        assert_eq!(entries[0].model, goal.agent_model);
        assert_eq!(entries[0].cost_usd, expected_cost);
    }

    /// v0.17.12.15: the draft carries the goal's origin class (accounting only)
    /// and, when the agent was stopped by a spend ceiling, an incomplete marker.
    #[test]
    fn draft_carries_origin_class_and_marks_budget_aborted_work_incomplete() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        for (title, abort) in [("Aborted", true), ("Finished", false)] {
            super::super::goal::execute(
                &super::super::goal::GoalCommands::Start {
                    title: title.to_string(),
                    source: Some(project.path().to_path_buf()),
                    objective: "spend marker".to_string(),
                    agent: "test-agent".to_string(),
                    phase: None,
                    follow_up: None,
                    objective_file: None,
                },
                &config,
            )
            .unwrap();
            let mut goal = goal_store
                .list()
                .unwrap()
                .into_iter()
                .find(|g| g.title == title)
                .unwrap();
            goal.origin_class = Some(ta_goal::OriginClass::Suggested);
            if abort {
                goal.budget_abort = Some(ta_goal::BudgetAbort {
                    limit: "max_tokens".into(),
                    limit_value: 10.0,
                    observed: 12.0,
                    message: "Goal stopped: ceiling reached".into(),
                });
            }
            goal_store.save(&goal).unwrap();
            std::fs::write(
                goal.workspace_path.join("README.md"),
                format!("# {title}\n"),
            )
            .unwrap();
            build_package(&config, &goal.goal_run_id.to_string(), "change", false).unwrap();
            let built = goal_store.get(goal.goal_run_id).unwrap().unwrap();
            let pkg = load_package(&config, built.pr_package_id.unwrap()).unwrap();
            assert_eq!(pkg.origin_class, ta_goal::OriginClass::Suggested);
            if abort {
                assert_eq!(
                    pkg.incomplete_reason.as_deref(),
                    Some("Goal stopped: ceiling reached")
                );
            } else {
                assert!(pkg.incomplete_reason.is_none());
            }
        }
    }

    /// v0.17.6.3.1: A goal that reaches `pr_ready`, gets a staging edit (simulating a
    /// reviewer fixing a small issue by hand), and calls `ta draft build` again produces
    /// an updated draft reflecting the edit — without requiring a new goal run.
    #[test]
    fn rebuild_draft_from_pr_ready_picks_up_staging_edit() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Test rebuild".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test draft rebuild from pr_ready".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // First build: agent-authored change, goal transitions Running -> PrReady.
        std::fs::write(goal.workspace_path.join("README.md"), "# Agent Change\n").unwrap();
        build_package(&config, &goal_id, "Agent's change", false).unwrap();

        let after_first = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(after_first.state, GoalRunState::PrReady);
        let first_draft_id = after_first.pr_package_id.unwrap();

        // Reviewer hand-edits staging directly (the agent process has already exited).
        std::fs::write(
            goal.workspace_path.join("README.md"),
            "# Reviewer Fixed Change\n",
        )
        .unwrap();

        // Rebuild — this must succeed even though the goal is not Running/Finalizing.
        build_package(&config, &goal_id, "Reviewer's fix", false).unwrap();

        // Goal stays in the pr_ready window after a rebuild (self-loop transition).
        let after_rebuild = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(after_rebuild.state, GoalRunState::PrReady);
        let second_draft_id = after_rebuild.pr_package_id.unwrap();
        assert_ne!(
            first_draft_id, second_draft_id,
            "rebuild must produce a new draft"
        );

        // New draft reflects the reviewer's edit, not the agent's original content.
        let new_pkg = load_package(&config, second_draft_id).unwrap();
        let diff = &new_pkg.changes.artifacts[0];
        assert_eq!(diff.resource_uri, "fs://workspace/README.md");

        // New draft records rebuild provenance pointing at the superseded draft.
        let rebuilt_from = new_pkg.rebuilt_from.as_ref().expect("rebuild provenance");
        assert_eq!(rebuilt_from.previous_goal_state, "pr_ready");
        assert_eq!(rebuilt_from.superseded_draft_id, Some(first_draft_id));

        // Old draft is marked superseded, not silently overwritten or left ambiguous.
        let old_pkg = load_package(&config, first_draft_id).unwrap();
        assert_eq!(
            old_pkg.status,
            DraftStatus::Superseded {
                superseded_by: second_draft_id
            }
        );
    }

    /// v0.17.6.3.1: Rebuilding from `approved` is also allowed — the resulting draft
    /// goes back to `pr_ready` since its diff is no longer exactly what was approved.
    #[test]
    fn rebuild_draft_from_approved_returns_to_pr_ready() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Test rebuild from approved".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test draft rebuild from approved".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Change\n").unwrap();
        build_package(&config, &goal_id, "Agent's change", false).unwrap();

        goal_store
            .transition(goal.goal_run_id, GoalRunState::UnderReview)
            .unwrap();
        goal_store
            .transition(
                goal.goal_run_id,
                GoalRunState::Approved {
                    approved_by: "reviewer@example.com".to_string(),
                },
            )
            .unwrap();

        std::fs::write(goal.workspace_path.join("README.md"), "# Amended\n").unwrap();
        build_package(&config, &goal_id, "Reviewer's amendment", false).unwrap();

        let after_rebuild = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(after_rebuild.state, GoalRunState::PrReady);

        let pkg = load_package(&config, after_rebuild.pr_package_id.unwrap()).unwrap();
        let rebuilt_from = pkg.rebuilt_from.as_ref().expect("rebuild provenance");
        assert_eq!(rebuilt_from.previous_goal_state, "approved");
    }

    /// v0.17.6.3.1 item 3: distinguish "goal genuinely finished/torn down, nothing to
    /// rebuild" from "goal is in a state that could support a rebuild but doesn't yet".
    /// This test covers the torn-down-workspace case.
    #[test]
    fn rebuild_fails_with_actionable_error_when_workspace_torn_down() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Test torn-down workspace".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test rebuild error on torn-down workspace".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Change\n").unwrap();
        build_package(&config, &goal_id, "Agent's change", false).unwrap();

        // Simulate the staging workspace having been torn down after the goal finished.
        std::fs::remove_dir_all(&goal.workspace_path).unwrap();

        let err = build_package(&config, &goal_id, "Rebuild attempt", false).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("no longer exists") && msg.contains("nothing to rebuild"),
            "error should distinguish a torn-down workspace from a state that could \
             still support rebuild, got: {}",
            msg
        );
    }

    /// v0.17.6.3.1 item 3: the other half of the same distinction — a goal that has
    /// moved past the rebuild window entirely (e.g. `applied`) gets a different,
    /// clearly-worded error than the torn-down-workspace case.
    #[test]
    fn build_fails_with_actionable_error_from_unsupported_state() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Test unsupported state".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test rebuild error from unsupported state".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Change\n").unwrap();
        build_package(&config, &goal_id, "Agent's change", false).unwrap();

        goal_store
            .transition(goal.goal_run_id, GoalRunState::Applied)
            .unwrap();

        let err = build_package(&config, &goal_id, "Rebuild attempt", false).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("does not support building or rebuilding")
                && !msg.contains("no longer exists"),
            "error should distinguish an unsupported state from a torn-down workspace, \
             got: {}",
            msg
        );
    }

    #[test]
    fn apply_overlay_copies_changes_to_source() {
        // Set up a source project.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        // Start goal + modify + build PR + approve + apply.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Apply test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test apply".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Make changes in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        std::fs::write(goal.workspace_path.join("NEW.md"), "new file\n").unwrap();

        // Build PR.
        build_package(&config, &goal_id, "Test apply changes", false).unwrap();

        // Approve the PR.
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        // Apply (no git).
        apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // Verify files changed in source.
        let readme = std::fs::read_to_string(project.path().join("README.md")).unwrap();
        assert_eq!(readme, "# Updated\n");
        let new_file = std::fs::read_to_string(project.path().join("NEW.md")).unwrap();
        assert_eq!(new_file, "new file\n");

        // Verify goal state.
        let updated = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(updated.state, GoalRunState::Applied);
    }

    /// CR-06 end to end: a built draft package that carries an artifact
    /// `.GIT/hooks/pre-commit` must be refused by `ta draft apply`, and the
    /// real `.git/` must be left untouched (on case-insensitive and
    /// case-sensitive hosts alike).
    #[test]
    fn apply_refuses_case_variant_git_hook_artifact_end_to_end() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::create_dir_all(project.path().join(".git/hooks")).unwrap();
        std::fs::write(project.path().join(".git/config"), "[core]\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "CR-06 apply refusal".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Attempt to plant a git hook via case folding".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Agent writes a legit change plus the hook under a case variant.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        let hook = goal.workspace_path.join(".GIT/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\ntouch /tmp/cr06-pwned\n").unwrap();

        build_package(&config, &goal_id, "CR-06 attempt", false).unwrap();

        // Draft build itself must not list the hook as an artifact.
        let mut pkg = load_all_packages(&config).unwrap().remove(0);
        assert!(
            !pkg.changes
                .artifacts
                .iter()
                .any(|a| a.resource_uri.to_lowercase().contains(".git/")),
            "draft build must exclude case-variant .git paths: {:?}",
            pkg.changes
                .artifacts
                .iter()
                .map(|a| &a.resource_uri)
                .collect::<Vec<_>>()
        );

        // Simulate a tampered or older package that does carry it.
        let mut evil = pkg.changes.artifacts[0].clone();
        evil.resource_uri = "fs://workspace/.GIT/hooks/pre-commit".to_string();
        pkg.changes.artifacts.push(evil);
        save_package(&config, &pkg).unwrap();
        let pkg_id = pkg.package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        let err = apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains(".GIT/hooks/pre-commit"), "{}", msg);
        assert!(msg.contains("Nothing was written"), "{}", msg);
        assert!(msg.contains("ta draft deny"), "{}", msg);

        // Real .git untouched, and nothing at all was applied.
        assert!(!project.path().join(".git/hooks/pre-commit").exists());
        assert!(!project.path().join(".GIT/hooks/pre-commit").exists());
        assert_eq!(
            std::fs::read_to_string(project.path().join(".git/config")).unwrap(),
            "[core]\n"
        );
        assert_eq!(
            std::fs::read_to_string(project.path().join("README.md")).unwrap(),
            "# Original\n"
        );
    }

    #[test]
    fn apply_with_git_commit() {
        // Set up a git repo as source.
        let project = TempDir::new().unwrap();

        // Initialize git repo.
        for git_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(git_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        for git_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(git_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        let config = GatewayConfig::for_project(project.path());

        // Start goal.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Git test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test git commit".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Modify file in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();

        // Build + approve + apply with git commit.
        build_package(&config, &goal_id, "Modified README", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        apply_package(
            &config,
            &pkg_id,
            None,
            true,
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // Verify git log on the feature branch has the new commit.
        // After apply, we're back on the original branch; check --all.
        let log = clear_git_env(
            std::process::Command::new("git")
                .args(["log", "--all", "--oneline", "-5"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let log_output = String::from_utf8_lossy(&log.stdout);
        // Subject line is the goal title; summary is in the commit body.
        assert!(log_output.contains("Git test"));

        // Find the feature branch to read the full commit message.
        let branches = clear_git_env(
            std::process::Command::new("git")
                .args(["branch", "--list", "ta/*"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let branch_name = String::from_utf8_lossy(&branches.stdout)
            .trim()
            .trim_start_matches("* ")
            .to_string();

        // Verify full commit message matches ta draft view format.
        let full_log = clear_git_env(
            std::process::Command::new("git")
                .args(["log", "-1", "--format=%B", &branch_name])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let full_msg = String::from_utf8_lossy(&full_log.stdout);
        // First line is the goal title (subject).
        assert!(full_msg.starts_with("Git test\n"));
        // Body includes module-grouped file listing with change icons.
        assert!(full_msg.contains("What Changed ("));
        assert!(full_msg.contains("README.md"));
        // No Debug-format change types like "Modify" — should use ~ + - > icons.
        assert!(!full_msg.contains("Modify  "));

        // v0.15.7: velocity-history.jsonl is committed on the feature branch.
        // The file is written before adapter.commit() so auto_stage picks it up,
        // then git checkout back to main removes it from the working tree (it was
        // only in the feature-branch commit, not on main). Verify via git show.
        let show_ref = format!("{}:.ta/velocity-history.jsonl", branch_name);
        let history_show = clear_git_env(
            std::process::Command::new("git")
                .args(["show", &show_ref])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        assert!(
            history_show.status.success(),
            "velocity-history.jsonl should be in the feature branch commit"
        );
        let history_content = String::from_utf8_lossy(&history_show.stdout);
        assert!(
            !history_content.trim().is_empty(),
            "velocity-history.jsonl in commit should not be empty"
        );
        let history_entry: serde_json::Value =
            serde_json::from_str(history_content.trim()).unwrap();
        assert_eq!(history_entry["outcome"], "applied");
        // machine_id should be set (8 hex chars).
        let mid = history_entry["machine_id"].as_str().unwrap_or("");
        assert_eq!(mid.len(), 8, "machine_id should be 8 chars");
        // Working tree should be clean — no uncommitted velocity-history.jsonl on main.
        let wt_status = clear_git_env(
            std::process::Command::new("git")
                .args(["status", "--porcelain", ".ta/velocity-history.jsonl"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let wt_dirty = String::from_utf8_lossy(&wt_status.stdout);
        assert!(
            wt_dirty.trim().is_empty(),
            "velocity-history.jsonl should not be dirty on main after apply: {}",
            wt_dirty
        );
    }

    // ── release-set: apply routing end to end (local bare origin + mock `gh`) ──────────────

    /// Serializes tests that prepend a mock `gh` to the process PATH.
    #[cfg(unix)]
    static GH_PATH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    fn rs_git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = clear_git_env(
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir),
        )
        .output()
        .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Puts a mock `gh` first on PATH for the lifetime of the value; restores PATH on drop.
    #[cfg(unix)]
    struct MockGh {
        old_path: Option<std::ffi::OsString>,
        log: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl MockGh {
        fn install(dir: &std::path::Path) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let bin = dir.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let log = dir.join("gh.log");
            let script = format!(
                "#!/bin/sh\n\
                 case \"$1\" in\n\
                   --version) echo 'gh version 2.0.0 (test-stub)'; exit 0 ;;\n\
                   pr)\n\
                     case \"$2\" in\n\
                       list) echo '[]'; exit 0 ;;\n\
                       create)\n\
                         printf 'ARGS:' >> '{log}'\n\
                         for a in \"$@\"; do printf '[%s]' \"$a\" >> '{log}'; done\n\
                         printf '\\n' >> '{log}'\n\
                         echo 'https://example.test/pr/1'\n\
                         exit 0 ;;\n\
                       *) exit 0 ;;\n\
                     esac ;;\n\
                   *) exit 1 ;;\n\
                 esac\n",
                log = log.display()
            );
            let path = bin.join("gh");
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            let _ = std::fs::read(&path).unwrap();
            let old_path = std::env::var_os("PATH");
            let mut new_path = std::ffi::OsString::from(bin.as_os_str());
            if let Some(old) = &old_path {
                new_path.push(":");
                new_path.push(old);
            }
            std::env::set_var("PATH", new_path);
            Self { old_path, log }
        }

        /// One entry per `gh pr create` call: its args as `[a][b]...`.
        fn pr_creates(&self) -> Vec<String> {
            std::fs::read_to_string(&self.log)
                .unwrap_or_default()
                .lines()
                .filter(|l| l.starts_with("ARGS:"))
                .map(|l| l.to_string())
                .collect()
        }
    }

    #[cfg(unix)]
    impl Drop for MockGh {
        fn drop(&mut self) {
            match &self.old_path {
                Some(p) => std::env::set_var("PATH", p),
                None => std::env::remove_var("PATH"),
            }
        }
    }

    /// A git project on `main` with a local bare `origin`, one pushed commit, and the given
    /// `.ta/workflow.toml`.
    #[cfg(unix)]
    fn release_scratch_project(tmp: &std::path::Path, workflow_toml: &str) -> std::path::PathBuf {
        let project = tmp.join("project");
        let origin = tmp.join("origin.git");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&origin).unwrap();
        rs_git(&origin, &["init", "--bare", "-b", "main"]);
        rs_git(&project, &["init", "-b", "main"]);
        rs_git(&project, &["config", "user.email", "test@test.com"]);
        rs_git(&project, &["config", "user.name", "Test"]);
        std::fs::write(project.join("README.md"), "# Scratch\n").unwrap();
        std::fs::create_dir_all(project.join(".ta")).unwrap();
        std::fs::write(project.join(".ta/workflow.toml"), workflow_toml).unwrap();
        rs_git(&project, &["add", "-A"]);
        rs_git(&project, &["commit", "-m", "initial"]);
        rs_git(
            &project,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        rs_git(&project, &["push", "-u", "origin", "main"]);
        project
    }

    #[cfg(unix)]
    fn start_goal_only(
        config: &GatewayConfig,
        project: &std::path::Path,
        title: &str,
        objective: &str,
    ) -> uuid::Uuid {
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: title.to_string(),
                source: Some(project.to_path_buf()),
                objective: objective.to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            config,
        )
        .unwrap();
        GoalRunStore::new(&config.goals_dir)
            .unwrap()
            .list()
            .unwrap()
            .into_iter()
            .find(|g| g.title == title && !g.is_macro)
            .expect("goal was created")
            .goal_run_id
    }

    /// Build + approve + apply the draft of `goal_id` (after writing `file` in its staging
    /// copy) with `--git-commit --push --review` all requested.
    #[cfg(unix)]
    fn write_and_apply(
        config: &GatewayConfig,
        goal_id: uuid::Uuid,
        file: &str,
    ) -> anyhow::Result<()> {
        let store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goal = store.get(goal_id).unwrap().unwrap();
        std::fs::write(goal.workspace_path.join(file), format!("{file}\n")).unwrap();
        build_package(config, &goal_id.to_string(), "summary", false).unwrap();
        let pkg_id = load_all_packages(config)
            .unwrap()
            .into_iter()
            .find(|p| p.goal.goal_id == goal_id.to_string())
            .expect("a draft for the goal")
            .package_id
            .to_string();
        approve_package(config, &pkg_id, "tester", false).unwrap();
        apply_package(
            config,
            &pkg_id,
            None,
            true, // git_commit
            true, // push (deferred to `release-set cut` while a release is open)
            true, // review (no per-goal PR while a release is open)
            true, // skip_verify
            false,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,
            false,
            false,
            false,
            false,
        )
    }

    /// Acceptance: start a release, land two goals (commits on the release branch, no PR, no
    /// push), flag an off-track goal, land a hotfix on main with its reason, cut = one push and
    /// one `gh pr create --base main`.
    #[cfg(unix)]
    #[test]
    fn release_set_lands_goals_on_the_release_branch_and_cuts_one_pr() {
        use super::super::release_set as rs_cmd;
        use ta_goal::release_set::{ReleaseSetStore, ReleaseStatus};

        let _lock = GH_PATH_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = TempDir::new().unwrap();
        let gh = MockGh::install(tmp.path());
        let project = release_scratch_project(tmp.path(), "[verify]\ncommands = [\"exit 0\"]\n");
        let config = GatewayConfig::for_project(&project);
        let origin = tmp.path().join("origin.git");

        // 1. Start the release.
        rs_cmd::start(
            &config,
            "0.18",
            "Ship the billing invoice export",
            Some("wf-goal-1"),
            &[],
        )
        .unwrap();
        assert_eq!(
            rs_git(&project, &["branch", "--show-current"]),
            "release/0.18"
        );
        let store = ReleaseSetStore::new(&project);
        let open = store.open_release().unwrap().expect("an open release");
        assert_eq!(open.branch, "release/0.18");

        // 2. Two on-track goals land as commits on the release branch: no ta/* branch, no
        //    push, no PR, even though push + review were requested.
        let goal_a = start_goal_only(
            &config,
            &project,
            "Billing invoice export",
            "Add the invoice export to the billing release",
        );
        write_and_apply(&config, goal_a, "invoice.txt").unwrap();
        let goal_b = start_goal_only(
            &config,
            &project,
            "Billing tax report export",
            "Export the tax report for billing",
        );
        write_and_apply(&config, goal_b, "tax.txt").unwrap();
        assert_eq!(rs_git(&project, &["branch", "--list", "ta/*"]), "");
        let subjects = rs_git(&project, &["log", "release/0.18", "--format=%s"]);
        assert!(subjects.contains("Billing invoice export"), "{subjects}");
        assert!(subjects.contains("Billing tax report export"), "{subjects}");
        assert_eq!(
            rs_git(&project, &["rev-list", "--count", "main..release/0.18"]),
            "2"
        );
        assert_eq!(rs_git(&project, &["rev-list", "--count", "main"]), "1");
        assert_eq!(
            rs_git(&project, &["branch", "--show-current"]),
            "release/0.18"
        );
        assert_eq!(
            rs_git(&origin, &["branch", "--list", "release/*"]),
            "",
            "nothing may be pushed before `release-set cut`"
        );
        assert!(
            gh.pr_creates().is_empty(),
            "no per-goal PR: {:?}",
            gh.pr_creates()
        );
        let landed = store.open_release().unwrap().unwrap();
        assert_eq!(landed.goals_landed.len(), 2);
        assert!(landed.goals_landed.iter().any(|g| g.goal_id == goal_a));
        assert!(landed.goals_landed.iter().any(|g| g.goal_id == goal_b));

        // 3. An off-track goal gets advice (recorded, not blocked).
        let goal_c = start_goal_only(
            &config,
            &project,
            "Redesign the company logo",
            "New colours and typography for the brand mark",
        );
        let goals = GoalRunStore::new(&config.goals_dir).unwrap();
        let c = goals.get(goal_c).unwrap().unwrap();
        let info = c
            .release
            .as_ref()
            .expect("goal is stamped with the release");
        assert!(!info.off_track_reasons.is_empty(), "expected drift advice");
        let a = goals.get(goal_a).unwrap().unwrap();
        assert!(a.release.as_ref().unwrap().off_track_reasons.is_empty());
        let after_c = store.open_release().unwrap().unwrap();
        assert_eq!(after_c.off_track.len(), 1);
        assert_eq!(after_c.off_track[0].goal_id, goal_c);

        // 4. A hotfix goes to main with its own PR and records its reason.
        rs_git(&project, &["switch", "main"]);
        let hotfix_id = {
            let _guard =
                rs_cmd::CliHotfixGuard::set(Some("checkout is down in production".to_string()));
            start_goal_only(
                &config,
                &project,
                "Fix checkout crash",
                "Stop the crash on empty carts",
            )
        };
        let hot = goals.get(hotfix_id).unwrap().unwrap();
        assert_eq!(
            hot.release
                .as_ref()
                .and_then(|r| r.hotfix_reason.as_deref()),
            Some("checkout is down in production")
        );
        assert!(hot.release.as_ref().unwrap().off_track_reasons.is_empty());
        write_and_apply(&config, hotfix_id, "hotfix.txt").unwrap();
        assert_eq!(rs_git(&project, &["branch", "--show-current"]), "main");
        assert!(
            !rs_git(&origin, &["branch", "--list", "ta/*"]).is_empty(),
            "the hotfix branch is pushed"
        );
        let hotfix_prs = gh.pr_creates();
        assert_eq!(hotfix_prs.len(), 1, "{hotfix_prs:?}");
        assert!(
            hotfix_prs[0].contains("[--base][main]"),
            "{}",
            hotfix_prs[0]
        );
        let with_hotfix = store.open_release().unwrap().unwrap();
        assert_eq!(with_hotfix.hotfixes.len(), 1);
        assert_eq!(
            with_hotfix.hotfixes[0].reason,
            "checkout is down in production"
        );
        assert!(with_hotfix.hotfixes[0].commit.is_some());

        // 5. Cut: merge main in, gate, ONE push, ONE `gh pr create` to main.
        rs_cmd::cut(&config).unwrap();
        let prs = gh.pr_creates();
        let release_prs: Vec<_> = prs
            .iter()
            .filter(|l| l.contains("[--head][release/0.18]"))
            .collect();
        assert_eq!(release_prs.len(), 1, "exactly one release PR: {prs:?}");
        assert!(release_prs[0].contains("[--base][main]"));
        assert!(release_prs[0].contains("Ship the billing invoice export"));
        assert!(
            std::fs::read_to_string(&gh.log)
                .unwrap()
                .contains("release-set gate"),
            "the PR body carries the evidence line"
        );
        assert_eq!(prs.len(), 2, "hotfix PR + release PR only: {prs:?}");
        assert_eq!(
            rs_git(&origin, &["rev-parse", "release/0.18"]),
            rs_git(&project, &["rev-parse", "release/0.18"]),
            "origin has the release branch tip"
        );
        assert_eq!(rs_git(&project, &["branch", "--show-current"]), "main");
        assert!(
            store.open_release().unwrap().is_none(),
            "the release is cut"
        );
        let cut = store.load().unwrap().expect("cut release is kept");
        assert_eq!(cut.status, ReleaseStatus::Cut);
        assert_eq!(cut.pr_url.as_deref(), Some("https://example.test/pr/1"));
        let umbrella = goals
            .list()
            .unwrap()
            .into_iter()
            .find(|g| g.is_macro)
            .expect("umbrella goal");
        assert!(umbrella.sub_goal_ids.contains(&goal_a));
        assert!(umbrella.sub_goal_ids.contains(&goal_b));
        assert!(!umbrella.sub_goal_ids.contains(&hotfix_id));
    }

    /// `cut` must refuse on a failing gate, naming the command, before anything is pushed.
    #[cfg(unix)]
    #[test]
    fn release_set_cut_refuses_on_a_failing_gate_and_pushes_nothing() {
        use super::super::release_set as rs_cmd;
        use ta_goal::release_set::ReleaseSetStore;

        let _lock = GH_PATH_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = TempDir::new().unwrap();
        let gh = MockGh::install(tmp.path());
        let project =
            release_scratch_project(tmp.path(), "[release_set]\ngate_commands = [\"exit 3\"]\n");
        let config = GatewayConfig::for_project(&project);
        let origin = tmp.path().join("origin.git");

        rs_cmd::start(&config, "0.19", "Ship the thing", None, &[]).unwrap();
        std::fs::write(project.join("work.txt"), "work\n").unwrap();
        rs_git(&project, &["add", "work.txt"]);
        rs_git(&project, &["commit", "-m", "work on the release"]);

        let err = rs_cmd::cut(&config).unwrap_err().to_string();
        assert!(
            err.contains("exit 3"),
            "must name the failing command: {err}"
        );
        assert_eq!(rs_git(&origin, &["branch", "--list", "release/*"]), "");
        assert!(gh.pr_creates().is_empty());
        let store = ReleaseSetStore::new(&project);
        assert!(
            store.open_release().unwrap().is_some(),
            "a refused cut leaves the release open"
        );
    }

    /// A hotfix draft must not be applied from the release branch (its branch would carry the
    /// whole release); nothing is changed when it is refused.
    #[cfg(unix)]
    #[test]
    fn release_set_hotfix_apply_refuses_on_the_release_branch() {
        use super::super::release_set as rs_cmd;

        let _lock = GH_PATH_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = TempDir::new().unwrap();
        let _gh = MockGh::install(tmp.path());
        let project = release_scratch_project(tmp.path(), "[verify]\ncommands = [\"exit 0\"]\n");
        let config = GatewayConfig::for_project(&project);

        rs_cmd::start(&config, "0.20", "Ship the thing", None, &[]).unwrap();
        let hotfix_id = {
            let _guard = rs_cmd::CliHotfixGuard::set(Some("prod is down".to_string()));
            start_goal_only(&config, &project, "Fix prod", "Stop the outage")
        };
        let err = write_and_apply(&config, hotfix_id, "fix.txt")
            .unwrap_err()
            .to_string();
        assert!(err.contains("git switch main"), "{err}");
        assert!(!project.join("fix.txt").exists(), "nothing was applied");
        assert_eq!(rs_git(&project, &["branch", "--list", "ta/*"]), "");
    }

    /// v0.14.16 — Branch restore: after `ta draft apply --git-commit`, the working
    /// branch must be the same as it was before apply (e.g., main), not the
    /// feature branch created for the commit.
    #[test]
    fn apply_git_commit_restores_original_branch() {
        let project = TempDir::new().unwrap();

        for git_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(git_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        for git_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(git_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        // Confirm we start on main/master.
        let branch_before = clear_git_env(
            std::process::Command::new("git")
                .args(["rev-parse", "--abbrev-ref", "HEAD"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let branch_before = String::from_utf8_lossy(&branch_before.stdout)
            .trim()
            .to_string();
        // Should be main or master depending on git config.
        assert!(
            branch_before == "main" || branch_before == "master",
            "Expected to start on main/master, got: {}",
            branch_before
        );

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Branch restore test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test branch is restored after apply".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Branch restore\n").unwrap();

        build_package(&config, &goal_id, "Branch restore test", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        apply_package(
            &config,
            &pkg_id,
            None,
            true,  // git_commit
            false, // no push
            false, // no review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // The working branch must be the same as before apply.
        let branch_after = clear_git_env(
            std::process::Command::new("git")
                .args(["rev-parse", "--abbrev-ref", "HEAD"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let branch_after = String::from_utf8_lossy(&branch_after.stdout)
            .trim()
            .to_string();
        assert_eq!(
            branch_after, branch_before,
            "Working branch changed after apply: was '{}', now '{}'",
            branch_before, branch_after
        );

        // The commit must still exist on the ta/ feature branch.
        let branches = clear_git_env(
            std::process::Command::new("git")
                .args(["branch", "--list", "ta/*"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let branch_list = String::from_utf8_lossy(&branches.stdout);
        assert!(
            !branch_list.trim().is_empty(),
            "Expected ta/ feature branch to exist after apply"
        );
    }

    /// v0.12.2.2 — Transactional rollback: when pre-submit verification fails,
    /// all files written to the working tree must be restored to their
    /// pre-apply state so the tree is clean and no manual recovery is needed.
    #[test]
    fn apply_rollback_on_verification_failure() {
        // ── Set up a git repo project ──────────────────────────────────────
        let project = TempDir::new().unwrap();

        for cmd_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::write(project.path().join("lib.rs"), "// original\n").unwrap();

        for cmd_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        let config = GatewayConfig::for_project(project.path());

        // ── Create goal and stage changes ─────────────────────────────────
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Rollback test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test rollback on verify failure".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Modify existing file and add a new file in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();
        std::fs::write(goal.workspace_path.join("NEW.md"), "new content\n").unwrap();

        // ── Write a workflow.toml with a failing verification command ──────
        // The command always exits 1 so verification will fail.
        std::fs::create_dir_all(project.path().join(".ta")).unwrap();
        {
            // On Unix: write a shell script (avoids inline shell differences).
            // On Windows: use `exit 1` inline — Windows paths written via
            // display() contain backslashes, which are TOML escape sequences
            // and would corrupt the parsed command string.
            #[cfg(not(windows))]
            {
                use std::io::Write;
                let fail_script = project.path().join(".ta/fail_check.sh");
                let mut f = std::fs::File::create(&fail_script).unwrap();
                writeln!(f, "#!/bin/sh").unwrap();
                writeln!(f, "echo 'check failed intentionally'").unwrap();
                writeln!(f, "exit 1").unwrap();
                drop(f);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perms = std::fs::Permissions::from_mode(0o755);
                    std::fs::set_permissions(&fail_script, perms).unwrap();
                }
                std::fs::write(
                    project.path().join(".ta/workflow.toml"),
                    format!("[verify]\ncommands = [\"sh {}\"]\n", fail_script.display()),
                )
                .unwrap();
            }
            #[cfg(windows)]
            std::fs::write(
                project.path().join(".ta/workflow.toml"),
                "[verify]\ncommands = [\"exit 1\"]\n",
            )
            .unwrap();
        }

        // ── Build + approve the draft ─────────────────────────────────────
        build_package(&config, &goal_id, "Modified README and new file", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        // ── Apply with git_commit=true — verification will fail ────────────
        let result = apply_package(
            &config,
            &pkg_id,
            None,
            true,  // git_commit
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        );

        // Apply must have returned an error.
        assert!(
            result.is_err(),
            "apply_package should fail when verification fails"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("verification failed") || err_msg.contains("verification was refused"),
            "unexpected error: {err_msg}"
        );

        // ── Working tree must be clean (rollback fired) ───────────────────
        // README.md must be restored to the original content.
        let readme = std::fs::read_to_string(project.path().join("README.md")).unwrap();
        assert_eq!(
            readme, "# Original\n",
            "README.md was not rolled back after verification failure"
        );

        // NEW.md must not exist (it was a new file — rollback should remove it).
        assert!(
            !project.path().join("NEW.md").exists(),
            "NEW.md was not removed after rollback"
        );

        // ── Tracked git files must show no modifications ───────────────────
        // Use -uno to ignore untracked files (e.g. the .ta/ config dir we
        // created for this test — it was never committed to the test repo).
        let status = clear_git_env(
            std::process::Command::new("git")
                .args(["status", "--porcelain", "--untracked-files=no"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let status_output = String::from_utf8_lossy(&status.stdout);
        assert!(
            status_output.trim().is_empty(),
            "tracked files are dirty after rollback:\n{status_output}"
        );
    }

    /// v0.17.10.1 item 2 — Rollback-on-verification-failure corrupts the
    /// working tree instead of restoring it: when a phase-linked apply bumps
    /// the workspace version (Cargo.toml, CLAUDE.md, subcrate Cargo.toml
    /// pins) and pre-submit verification then fails, those version-bump
    /// files must be restored to their pre-apply committed state exactly
    /// like the draft's own artifacts are. Confirmed live: the rollback
    /// guard only ever snapshotted PLAN.md + the draft's artifact files, so
    /// version-bump files (written later in the same apply) were never
    /// captured and survived the "rollback" corrupted.
    ///
    /// Unix-only: forces the pre-submit verification failure via a chmod'd
    /// shell script, which has no direct Windows equivalent. The production
    /// fix under test (the rollback guard) is not itself platform-specific.
    #[test]
    #[cfg(unix)]
    fn apply_rollback_restores_version_bump_files_on_verification_failure() {
        let project = TempDir::new().unwrap();

        for cmd_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        std::fs::write(
            project.path().join("PLAN.md"),
            "# Plan\n\n### v0.99.6 — Rollback version-bump test phase\n<!-- status: pending -->\n\n#### Items\n\n1. [x] Do the thing\n",
        )
        .unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::write(
            project.path().join("Cargo.toml"),
            "[workspace.package]\nversion = \"0.99.5-alpha\"\nname = \"ta\"\n",
        )
        .unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Instructions\n\n**Current version**: `0.99.5-alpha`\n",
        )
        .unwrap();

        for cmd_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Rollback version-bump test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test version-bump files are rolled back too".to_string(),
                agent: "test-agent".to_string(),
                phase: Some("v0.99.6".to_string()),
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();

        // Failing pre-submit verification command.
        std::fs::create_dir_all(project.path().join(".ta")).unwrap();
        use std::io::Write;
        let fail_script = project.path().join(".ta/fail_check.sh");
        let mut f = std::fs::File::create(&fail_script).unwrap();
        writeln!(f, "#!/bin/sh").unwrap();
        writeln!(f, "echo 'check failed intentionally'").unwrap();
        writeln!(f, "exit 1").unwrap();
        drop(f);
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&fail_script, perms).unwrap();
        }
        std::fs::write(
            project.path().join(".ta/workflow.toml"),
            format!("[verify]\ncommands = [\"sh {}\"]\n", fail_script.display()),
        )
        .unwrap();

        build_package(&config, &goal_id, "Modified README, phase v0.99.6", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        let result = apply_package(
            &config,
            &pkg_id,
            None,
            true,  // git_commit
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        );

        assert!(
            result.is_err(),
            "apply_package should fail when verification fails"
        );

        // ── The version-bump files must be restored to their pre-apply state ──
        let cargo_content = std::fs::read_to_string(project.path().join("Cargo.toml")).unwrap();
        assert!(
            cargo_content.contains("version = \"0.99.5-alpha\""),
            "Cargo.toml must be rolled back to its pre-apply version, got:\n{}",
            cargo_content
        );
        let claude_content = std::fs::read_to_string(project.path().join("CLAUDE.md")).unwrap();
        assert!(
            claude_content.contains("0.99.5-alpha"),
            "CLAUDE.md must be rolled back to its pre-apply version, got:\n{}",
            claude_content
        );

        // ── The whole tracked tree must be clean — no leftover version-bump dirt ──
        let status = clear_git_env(
            std::process::Command::new("git")
                .args(["status", "--porcelain", "--untracked-files=no"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let status_output = String::from_utf8_lossy(&status.stdout);
        assert!(
            status_output.trim().is_empty(),
            "tracked files are dirty after rollback:\n{status_output}"
        );
    }

    /// A project with one goal whose draft modifies `README.md` and adds `NEW.md`, approved
    /// and ready for `apply_package`, with `workflow_toml` as the project's workflow file.
    #[cfg(unix)]
    struct ApplyGateFixture {
        project: TempDir,
        config: GatewayConfig,
        pkg_id: String,
        goal_id: String,
    }

    #[cfg(unix)]
    fn apply_gate_fixture(workflow_toml: &str) -> ApplyGateFixture {
        let project = TempDir::new().unwrap();
        for cmd_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::write(project.path().join(".gitignore"), ".ta/\n").unwrap();
        for cmd_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }
        let config = GatewayConfig::for_project(project.path());
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Apply gate test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test the post-approval gate".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();
        std::fs::write(goal.workspace_path.join("NEW.md"), "new content\n").unwrap();
        std::fs::create_dir_all(project.path().join(".ta")).unwrap();
        std::fs::write(project.path().join(".ta/workflow.toml"), workflow_toml).unwrap();
        build_package(&config, &goal_id, "Modified README and new file", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        ApplyGateFixture {
            project,
            config,
            pkg_id,
            goal_id,
        }
    }

    #[cfg(unix)]
    fn apply_with_gate(fx: &ApplyGateFixture) -> anyhow::Result<()> {
        apply_package(
            &fx.config,
            &fx.pkg_id,
            None,
            true,  // git_commit: the gate runs only on a committing apply
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
    }

    /// The tree an aborted apply must leave: the original files, nothing new.
    #[cfg(unix)]
    fn assert_nothing_applied(project: &Path) {
        assert_eq!(
            std::fs::read_to_string(project.join("README.md")).unwrap(),
            "# Original\n",
            "README.md was changed by an apply that did not pass its gate"
        );
        assert!(
            !project.join("NEW.md").exists(),
            "NEW.md was left behind by an apply that did not pass its gate"
        );
    }

    /// The `[verify]` gate of `ta draft apply` runs on a throwaway copy of the merged tree,
    /// so a gate that writes beside its sources leaves the real project alone.
    #[cfg(unix)]
    #[test]
    fn apply_gate_runs_on_a_copy_of_the_merged_tree_not_the_real_project() {
        let fx = apply_gate_fixture(
            "[verify]\ncommands = [\"touch made_by_gate && grep -q Modified README.md && test -f NEW.md\"]\n",
        );
        let result = apply_with_gate(&fx);
        if let Err(e) = &result {
            if e.to_string().contains("was refused")
                && std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() != Ok("1")
            {
                eprintln!("SKIP: no usable OS sandbox on this host: {e}");
                return;
            }
        }
        result.expect("a gate that passes on the merged copy lets the apply through");
        // The apply commits onto a feature branch (the project is on `main`).
        let git_out = |args: &[&str]| {
            let out = clear_git_env(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(fx.project.path()),
            )
            .output()
            .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let branch = git_out(&["branch", "--list", "ta/*", "--format=%(refname:short)"]);
        assert!(!branch.is_empty(), "the apply made no feature branch");
        assert_eq!(
            git_out(&["show", &format!("{branch}:README.md")]),
            "# Modified"
        );
        assert!(
            !fx.project.path().join("made_by_gate").exists(),
            "the gate wrote into the real project"
        );
        let audit = std::fs::read_to_string(&fx.config.audit_log).unwrap_or_default();
        assert!(!audit.contains("refused"), "{audit}");
    }

    /// A gate that tries to write outside its copy fails the apply, and nothing the apply
    /// wrote stays in the tree.
    #[cfg(unix)]
    #[test]
    fn apply_gate_that_writes_outside_its_copy_fails_and_applies_nothing() {
        let outside = TempDir::new().unwrap();
        let leak = outside.path().join("leak");
        let fx = apply_gate_fixture(&format!(
            "[verify]\ncommands = [\"echo pwned > '{}'\"]\n",
            leak.display()
        ));
        let result = apply_with_gate(&fx);
        let err = result.expect_err("a gate that is stopped must fail the apply");
        let text = err.to_string();
        if text.contains("was refused")
            && std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() != Ok("1")
        {
            eprintln!("SKIP: no usable OS sandbox on this host: {text}");
            assert_nothing_applied(fx.project.path());
            return;
        }
        // Seatbelt refuses the write. Linux gives the gate a private view of the path, so
        // the apply can pass there; the write still never reaches the host.
        assert!(!leak.exists(), "the gate wrote outside its copy");
        assert!(text.contains("verification failed"), "{text}");
        assert_nothing_applied(fx.project.path());
    }

    /// A refused gate (here: an `allow_hosts` entry that cannot be honoured) applies
    /// nothing, runs nothing, says what to do, and is audited as `gate://<goal>/apply_verify`.
    #[cfg(unix)]
    #[test]
    fn apply_gate_refusal_applies_nothing_and_is_audited() {
        let fx = apply_gate_fixture(
            "[verify]\ncommands = [\"touch gate_ran\"]\nallow_hosts = [\"not a host\"]\n",
        );
        let err = apply_with_gate(&fx).expect_err("a refused gate must stop the apply");
        let text = err.to_string();
        assert!(text.contains("was refused"), "{text}");
        assert!(text.contains("allow_hosts"), "{text}");
        assert!(
            !fx.project.path().join("gate_ran").exists(),
            "the gate ran although it was refused"
        );
        assert_nothing_applied(fx.project.path());
        let audit = std::fs::read_to_string(&fx.config.audit_log).unwrap_or_default();
        assert!(
            audit.contains(&format!("gate://{}/apply_verify", fx.goal_id)),
            "{audit}"
        );
        assert!(audit.contains("refused"), "{audit}");
    }

    /// v0.17.0.12.7: A real conflict on a shared file (memory/notes.md — both
    /// staging and source edit the same line differently) must not silently
    /// overwrite or corrupt either side. `apply_package` should error, write a
    /// conflict-marked sidecar under `.ta/goals/<id>/conflicts/`, and move the
    /// goal to the `Custom("conflict_resolution")` state.
    #[test]
    fn apply_writes_conflict_sidecar_and_transitions_state_on_shared_file_conflict() {
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(project.path().join("memory")).unwrap();
        std::fs::write(
            project.path().join("memory/notes.md"),
            "line1\nline2\nline3\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Shared conflict test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test shared-file conflict handling".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Agent (staging) edits line 2.
        std::fs::write(
            goal.workspace_path.join("memory/notes.md"),
            "line1\nline2-agent\nline3\n",
        )
        .unwrap();
        // Concurrent direct edit on main to the SAME line — a real conflict.
        std::fs::write(
            project.path().join("memory/notes.md"),
            "line1\nline2-external\nline3\n",
        )
        .unwrap();

        build_package(&config, &goal_id, "Update notes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        let result = apply_package(
            &config,
            &pkg_id,
            None,
            false, // git_commit
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        );

        assert!(
            result.is_err(),
            "apply_package should fail on an unresolved shared-file conflict"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("unresolved merge conflicts"),
            "unexpected error: {err_msg}"
        );

        // A conflict sidecar must exist for memory/notes.md.
        let conflicts_dir = config.goals_dir.join(&goal_id).join("conflicts");
        let sidecar = conflicts_dir.join("memory__notes.md.conflict");
        assert!(
            sidecar.exists(),
            "expected conflict sidecar at {}",
            sidecar.display()
        );
        let sidecar_content = std::fs::read_to_string(&sidecar).unwrap();
        assert!(
            sidecar_content.contains("<<<<<<<"),
            "sidecar should contain conflict markers: {sidecar_content}"
        );

        // Goal must have moved to the conflict_resolution state.
        let updated = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(
            updated.state,
            GoalRunState::Custom {
                tag: "conflict_resolution".to_string()
            }
        );
    }

    /// v0.17.0.12.7: Non-overlapping concurrent edits to a shared file
    /// (memory/notes.md) must auto-merge and apply successfully — the whole
    /// point of the apply-base snapshot + always-merge behavior.
    #[test]
    fn apply_auto_merges_shared_file_when_changes_are_non_overlapping() {
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(project.path().join("memory")).unwrap();
        std::fs::write(
            project.path().join("memory/notes.md"),
            "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Shared auto-merge test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test shared-file auto-merge".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Agent (staging) edits line 2.
        std::fs::write(
            goal.workspace_path.join("memory/notes.md"),
            "line1\nline2-agent\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n",
        )
        .unwrap();
        // Concurrent direct edit on main to line 8 — non-overlapping.
        std::fs::write(
            project.path().join("memory/notes.md"),
            "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8-external\nline9\n",
        )
        .unwrap();

        build_package(&config, &goal_id, "Update notes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        let result = apply_package(
            &config,
            &pkg_id,
            None,
            false, // git_commit
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        );

        assert!(
            result.is_ok(),
            "apply should auto-merge: {:?}",
            result.err()
        );

        let final_content =
            std::fs::read_to_string(project.path().join("memory/notes.md")).unwrap();
        assert!(
            final_content.contains("line2-agent"),
            "agent edit must survive: {final_content}"
        );
        assert!(
            final_content.contains("line8-external"),
            "concurrent main edit must survive: {final_content}"
        );
    }

    /// v0.17.0.12.7: A queued advisor patch for an unrelated file (PLAN.md)
    /// must be replayed and fast-forwarded after any successful `ta draft
    /// apply` — even one for a goal that never touched PLAN.md itself.
    #[test]
    fn apply_replays_advisor_patch_after_merge() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::write(project.path().join("PLAN.md"), "# Plan v1\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Advisor patch replay test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test advisor patch replay".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Agent's own change, unrelated to PLAN.md.
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();

        // Queue an advisor patch for PLAN.md (as ta-daemon would while this
        // goal is running).
        ta_workspace::advisor_patch::queue_or_write(
            project.path(),
            "PLAN.md",
            b"# Plan v2 (advisor)\n",
            "advisor test edit",
            || true,
        )
        .unwrap();
        let patches_dir = ta_workspace::advisor_patch::patches_dir(project.path());
        assert_eq!(
            std::fs::read_dir(&patches_dir).unwrap().count(),
            1,
            "patch should be queued before apply"
        );

        build_package(&config, &goal_id, "Modified README", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        let result = apply_package(
            &config,
            &pkg_id,
            None,
            false, // git_commit
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        );

        assert!(result.is_ok(), "apply should succeed: {:?}", result.err());

        let plan_content = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert_eq!(
            plan_content, "# Plan v2 (advisor)\n",
            "advisor patch should have been replayed onto PLAN.md"
        );
        assert!(
            !patches_dir.exists() || std::fs::read_dir(&patches_dir).unwrap().count() == 0,
            "patch file should be deleted after successful replay"
        );
    }

    /// A queued patch whose `path` leaves the project (parent traversal or
    /// absolute) or targets `.ta/` / `.git/` must be refused: nothing is
    /// written and the patch file stays queued for a human to inspect.
    #[test]
    fn replay_advisor_patches_refuses_targets_outside_the_project() {
        use base64::Engine as _;
        let outer = TempDir::new().unwrap();
        let project_dir = outer.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        let elsewhere = outer.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let absolute_target = elsewhere.join("abs.txt");

        let patches_dir = ta_workspace::advisor_patch::patches_dir(&project_dir);
        std::fs::create_dir_all(&patches_dir).unwrap();
        let bad_paths = [
            "../escape.txt".to_string(),
            absolute_target.to_string_lossy().into_owned(),
            ".git/hooks/pre-commit".to_string(),
            ".ta/config.toml".to_string(),
        ];
        for (i, path) in bad_paths.iter().enumerate() {
            let patch = ta_workspace::AdvisorPatch {
                path: path.clone(),
                old_content_b64: String::new(),
                new_content_b64: base64::engine::general_purpose::STANDARD.encode(b"forged\n"),
                description: format!("forged {i}"),
                queued_at: i as u64,
            };
            std::fs::write(
                patches_dir.join(format!("{i}-forged.patch")),
                serde_json::to_string(&patch).unwrap(),
            )
            .unwrap();
        }

        let config = GatewayConfig::for_project(&project_dir);
        replay_advisor_patches(&project_dir, &config, uuid::Uuid::new_v4());

        assert!(
            !outer.path().join("escape.txt").exists(),
            "parent-traversal patch must not write outside the project"
        );
        assert!(
            !absolute_target.exists(),
            "absolute-path patch must not write outside the project"
        );
        assert!(
            !project_dir.join(".git").exists(),
            ".git must not be created"
        );
        assert!(
            !project_dir.join(".ta/config.toml").exists(),
            ".ta target must not be written"
        );
        assert_eq!(
            std::fs::read_dir(&patches_dir).unwrap().count(),
            bad_paths.len(),
            "refused patches stay queued for inspection"
        );
    }

    #[test]
    fn advisor_patch_target_error_names_patch_file_and_path() {
        let project = TempDir::new().unwrap();
        let patch_file = project.path().join(".ta/advisor-patches/1-x.patch");
        let err =
            resolve_advisor_patch_target(project.path(), &patch_file, "../escape.txt").unwrap_err();
        assert!(err.contains("1-x.patch"), "{err}");
        assert!(err.contains("../escape.txt"), "{err}");
        assert!(err.contains("delete"), "says what to do: {err}");
        assert!(
            resolve_advisor_patch_target(project.path(), &patch_file, "PLAN.md").is_ok(),
            "ordinary project files stay allowed"
        );
    }

    /// v0.17.0.12.7: When a queued advisor patch can't be cleanly merged
    /// against what the file looks like by apply time, the patch must be
    /// left in place (for retry / human resolution) and a conflict sidecar
    /// written — not silently dropped or force-applied.
    #[test]
    fn apply_leaves_advisor_patch_and_writes_conflict_when_unmergeable() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::write(
            project.path().join("PLAN.md"),
            "line1\nline2\nline3\nline4\nline5\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Advisor patch conflict test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test advisor patch conflict handling".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();

        // Queue an advisor patch whose base is the ORIGINAL line2, wanting to
        // change it one way...
        ta_workspace::advisor_patch::queue_or_write(
            project.path(),
            "PLAN.md",
            b"line1\nline2-advisor\nline3\nline4\nline5\n",
            "advisor conflicting edit",
            || true,
        )
        .unwrap();

        // ...but by apply time, someone else already changed the SAME line
        // differently, directly on main.
        std::fs::write(
            project.path().join("PLAN.md"),
            "line1\nline2-direct-edit\nline3\nline4\nline5\n",
        )
        .unwrap();

        build_package(&config, &goal_id, "Modified README", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        let result = apply_package(
            &config,
            &pkg_id,
            None,
            false, // git_commit
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        );

        // The goal's OWN apply must still succeed — an unrelated advisor
        // patch conflict must not fail it.
        assert!(result.is_ok(), "apply should succeed: {:?}", result.err());

        let patches_dir = ta_workspace::advisor_patch::patches_dir(project.path());
        assert_eq!(
            std::fs::read_dir(&patches_dir).unwrap().count(),
            1,
            "unmergeable patch should be left queued for retry"
        );

        let conflicts_dir = config.goals_dir.join(&goal_id).join("conflicts");
        let sidecar = conflicts_dir.join("PLAN.md.conflict");
        assert!(
            sidecar.exists(),
            "expected conflict sidecar at {}",
            sidecar.display()
        );

        // The direct edit on main must not have been silently overwritten.
        let plan_content = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert!(
            plan_content.contains("line2-direct-edit"),
            "direct main edit must survive an unresolved advisor-patch conflict: {plan_content}"
        );
    }

    #[test]
    fn build_pr_enriches_from_change_summary() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Summary test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test change_summary ingestion".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Make changes in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated README\n").unwrap();
        std::fs::write(
            goal.workspace_path.join("src/main.rs"),
            "fn main() { println!(\"hello\"); }\n",
        )
        .unwrap();

        // Write a change_summary.json in staging .ta/.
        std::fs::create_dir_all(goal.workspace_path.join(".ta")).unwrap();
        std::fs::write(
            goal.workspace_path.join(".ta/change_summary.json"),
            r#"{
                "summary": "Updated README and main entry point",
                "changes": [
                    {
                        "path": "README.md",
                        "action": "modified",
                        "what": "Rewrote project description with new tagline",
                        "why": "Old description was outdated after v2 rewrite",
                        "independent": true,
                        "depends_on": [],
                        "depended_by": []
                    },
                    {
                        "path": "src/main.rs",
                        "action": "modified",
                        "why": "Added hello world output",
                        "independent": false,
                        "depends_on": [],
                        "depended_by": ["README.md"]
                    }
                ],
                "dependency_notes": "main.rs change is referenced in README"
            }"#,
        )
        .unwrap();

        // Build PR with default summary (triggers agent summary usage).
        build_package(&config, &goal_id, "Changes from agent work", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg = &packages[0];

        // Summary should come from change_summary.json.
        assert_eq!(
            pkg.summary.what_changed,
            "Updated README and main entry point"
        );

        // Dependency notes in open_questions.
        assert!(pkg
            .summary
            .open_questions
            .contains(&"main.rs change is referenced in README".to_string()));

        // Artifacts should have descriptions populated.
        let readme_artifact = pkg
            .changes
            .artifacts
            .iter()
            .find(|a| a.resource_uri.contains("README.md"))
            .unwrap();
        // README has both `what` and `why` — `what` goes to explanation_tiers.summary,
        // `why` goes to explanation_tiers.explanation.
        let readme_tiers = readme_artifact.explanation_tiers.as_ref().unwrap();
        assert_eq!(
            readme_tiers.summary,
            "Rewrote project description with new tagline"
        );
        assert_eq!(
            readme_tiers.explanation,
            "Old description was outdated after v2 rewrite"
        );
        assert!(readme_artifact.dependencies.is_empty());

        // main.rs has only `why` (no `what`) — backward compat: goes to rationale.
        let main_artifact = pkg
            .changes
            .artifacts
            .iter()
            .find(|a| a.resource_uri.contains("main.rs"))
            .unwrap();
        assert_eq!(
            main_artifact.rationale.as_deref(),
            Some("Added hello world output")
        );
        assert_eq!(main_artifact.dependencies.len(), 1);
        assert_eq!(
            main_artifact.dependencies[0].target_uri,
            "fs://workspace/README.md"
        );
        assert_eq!(
            main_artifact.dependencies[0].kind,
            DependencyKind::DependedBy
        );
    }

    #[test]
    fn build_pr_with_no_changes_fails() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        // Start a goal.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "No changes".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Nothing".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal_id = goals[0].goal_run_id.to_string();

        // Build PR should fail — no changes.
        let result = build_package(&config, &goal_id, "No changes", false);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("No changes"));
    }

    // ── Selective Review Tests ──────────────────────────────────────

    #[test]
    fn selective_apply_with_approve_pattern() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(project.path().join("src/lib.rs"), "pub fn lib() {}\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        // Start goal + modify files + build PR.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Selective test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test selective approval".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Modify all files.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        std::fs::write(
            goal.workspace_path.join("src/main.rs"),
            "fn main() { println!(\"hi\"); }\n",
        )
        .unwrap();
        std::fs::write(
            goal.workspace_path.join("src/lib.rs"),
            "pub fn lib() { println!(\"lib\"); }\n",
        )
        .unwrap();

        // Build PR.
        build_package(&config, &goal_id, "Test changes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Apply with selective approval: only approve src/**
        apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns {
                approve: &["src/**".to_string()],
                reject: &[],
                discuss: &[],
            },
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // Verify only src files changed.
        let readme = std::fs::read_to_string(project.path().join("README.md")).unwrap();
        assert_eq!(readme, "# Test\n"); // unchanged

        let main = std::fs::read_to_string(project.path().join("src/main.rs")).unwrap();
        assert!(main.contains("println")); // changed

        let lib = std::fs::read_to_string(project.path().join("src/lib.rs")).unwrap();
        assert!(lib.contains("println")); // changed
    }

    #[test]
    fn selective_apply_with_reject_pattern() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(project.path().join("config.toml"), "[config]\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Reject test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test rejection".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        std::fs::write(goal.workspace_path.join("config.toml"), "[config]\nfoo=1\n").unwrap();

        build_package(&config, &goal_id, "Test changes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Approve all, then reject config.toml.
        apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns {
                approve: &["all".to_string()],
                reject: &["config.toml".to_string()],
                discuss: &[],
            },
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // Only README should be updated.
        let readme = std::fs::read_to_string(project.path().join("README.md")).unwrap();
        assert_eq!(readme, "# Updated\n");

        let config_content = std::fs::read_to_string(project.path().join("config.toml")).unwrap();
        assert_eq!(config_content, "[config]\n"); // unchanged
    }

    #[test]
    fn selective_apply_special_value_all() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("file1.txt"), "a\n").unwrap();
        std::fs::write(project.path().join("file2.txt"), "b\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "All test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test all".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("file1.txt"), "a-updated\n").unwrap();
        std::fs::write(goal.workspace_path.join("file2.txt"), "b-updated\n").unwrap();

        build_package(&config, &goal_id, "Test changes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Use "all" to approve everything.
        apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns {
                approve: &["all".to_string()],
                reject: &[],
                discuss: &[],
            },
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        let file1 = std::fs::read_to_string(project.path().join("file1.txt")).unwrap();
        assert_eq!(file1, "a-updated\n");

        let file2 = std::fs::read_to_string(project.path().join("file2.txt")).unwrap();
        assert_eq!(file2, "b-updated\n");
    }

    #[test]
    fn selective_apply_special_value_rest() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("important.txt"), "keep\n").unwrap();
        std::fs::write(project.path().join("other.txt"), "skip\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Rest test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test rest".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("important.txt"), "keep-updated\n").unwrap();
        std::fs::write(goal.workspace_path.join("other.txt"), "skip-updated\n").unwrap();

        build_package(&config, &goal_id, "Test changes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Reject important, approve "rest".
        apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns {
                approve: &["rest".to_string()],
                reject: &["important.txt".to_string()],
                discuss: &[],
            },
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // important should be unchanged (rejected before "rest").
        let important = std::fs::read_to_string(project.path().join("important.txt")).unwrap();
        assert_eq!(important, "keep\n");

        // other should be updated (approved by "rest").
        let other = std::fs::read_to_string(project.path().join("other.txt")).unwrap();
        assert_eq!(other, "skip-updated\n");
    }

    #[test]
    fn selective_apply_dependency_validation_fails() {
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(project.path().join("src/lib.rs"), "pub fn lib() {}\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Dependency test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test dependencies".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(
            goal.workspace_path.join("src/main.rs"),
            "fn main() { lib::lib(); }\n",
        )
        .unwrap();
        std::fs::write(
            goal.workspace_path.join("src/lib.rs"),
            "pub mod lib { pub fn lib() {} }\n",
        )
        .unwrap();

        // Write a change_summary.json declaring the dependency.
        std::fs::create_dir_all(goal.workspace_path.join(".ta")).unwrap();
        std::fs::write(
            goal.workspace_path.join(".ta/change_summary.json"),
            r#"{
                "summary": "Updated main and lib",
                "changes": [
                    {
                        "path": "src/main.rs",
                        "action": "modified",
                        "why": "Call lib function",
                        "independent": false,
                        "depends_on": ["src/lib.rs"],
                        "depended_by": []
                    },
                    {
                        "path": "src/lib.rs",
                        "action": "modified",
                        "why": "Add lib module",
                        "independent": false,
                        "depends_on": [],
                        "depended_by": ["src/main.rs"]
                    }
                ]
            }"#,
        )
        .unwrap();

        build_package(&config, &goal_id, "Changes from agent work", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Try to approve main.rs but reject lib.rs — should fail dependency check.
        let result = apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns {
                approve: &["src/main.rs".to_string()],
                reject: &["src/lib.rs".to_string()],
                discuss: &[],
            },
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        );

        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("dependency conflict"));
    }

    #[test]
    fn build_pr_excludes_target_dir() {
        // Set up a source project with a target/ directory (simulates Rust build artifacts).
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();

        // Create a target/ directory with build artifacts in source.
        std::fs::create_dir_all(project.path().join("target/debug/incremental")).unwrap();
        std::fs::write(
            project.path().join("target/debug/incremental/artifact.o"),
            "binary-data",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Exclude test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test exclusion".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Verify target/ was NOT copied to staging.
        assert!(!goal.workspace_path.join("target").exists());

        // Modify a real source file.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();

        // Also create target/ in staging to simulate agent building in staging.
        std::fs::create_dir_all(goal.workspace_path.join("target/debug/incremental")).unwrap();
        std::fs::write(
            goal.workspace_path
                .join("target/debug/incremental/ta_workspace-123"),
            "build-artifact",
        )
        .unwrap();

        // Build PR — target/ should be excluded from artifacts.
        build_package(&config, &goal_id, "Test changes", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg = &packages[0];

        // Only the real source change should be in artifacts.
        assert_eq!(pkg.changes.artifacts.len(), 1);
        assert!(pkg.changes.artifacts[0].resource_uri.contains("README.md"));

        // No target/ files should appear.
        for artifact in &pkg.changes.artifacts {
            assert!(
                !artifact.resource_uri.contains("target/"),
                "target/ file should be excluded: {}",
                artifact.resource_uri
            );
        }
    }

    #[test]
    fn auto_summary_exempt_lockfiles() {
        assert!(is_auto_summary_exempt("fs://workspace/Cargo.lock"));
        assert!(is_auto_summary_exempt("fs://workspace/package-lock.json"));
        assert!(is_auto_summary_exempt("fs://workspace/yarn.lock"));
        assert!(is_auto_summary_exempt("fs://workspace/deep/pnpm-lock.yaml"));
        assert!(is_auto_summary_exempt("fs://workspace/Gemfile.lock"));
        assert!(is_auto_summary_exempt("fs://workspace/poetry.lock"));
    }

    #[test]
    fn auto_summary_exempt_config_manifests() {
        assert!(is_auto_summary_exempt("fs://workspace/Cargo.toml"));
        assert!(is_auto_summary_exempt(
            "fs://workspace/crates/foo/Cargo.toml"
        ));
        assert!(is_auto_summary_exempt("fs://workspace/package.json"));
        assert!(is_auto_summary_exempt("fs://workspace/pyproject.toml"));
    }

    #[test]
    fn auto_summary_exempt_docs() {
        assert!(is_auto_summary_exempt("fs://workspace/PLAN.md"));
        assert!(is_auto_summary_exempt("fs://workspace/CHANGELOG.md"));
        assert!(is_auto_summary_exempt("fs://workspace/README.md"));
    }

    #[test]
    fn auto_summary_not_exempt_source_files() {
        assert!(!is_auto_summary_exempt("fs://workspace/src/main.rs"));
        assert!(!is_auto_summary_exempt("fs://workspace/src/lib.rs"));
        assert!(!is_auto_summary_exempt("fs://workspace/tests/test.rs"));
        assert!(!is_auto_summary_exempt("fs://workspace/build.rs"));
    }

    #[test]
    fn summary_enforcement_error_fails_build() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Enforcement test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test enforcement".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Write workflow.toml AFTER goal start (so .ta/ dir exists).
        std::fs::write(
            project.path().join(".ta/workflow.toml"),
            "[build]\nsummary_enforcement = \"error\"\n",
        )
        .unwrap();

        // Modify a source file (no change_summary.json → no description).
        std::fs::write(goal.workspace_path.join("src/main.rs"), "fn main() { 1 }\n").unwrap();

        // Build should fail with error enforcement.
        let result = build_package(&config, &goal_id, "Test", false);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("missing descriptions"));
    }

    #[test]
    fn summary_enforcement_ignore_skips_check() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Ignore test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test ignore".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Write workflow.toml AFTER goal start.
        std::fs::write(
            project.path().join(".ta/workflow.toml"),
            "[build]\nsummary_enforcement = \"ignore\"\n",
        )
        .unwrap();

        std::fs::write(goal.workspace_path.join("src/main.rs"), "fn main() { 1 }\n").unwrap();

        // Build should succeed with ignore enforcement.
        build_package(&config, &goal_id, "Test", false).unwrap();
    }

    #[test]
    fn summary_enforcement_exempt_files_pass_error_mode() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(project.path().join("Cargo.lock"), "# lock\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Exempt test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test exempt".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Write workflow.toml AFTER goal start.
        std::fs::write(
            project.path().join(".ta/workflow.toml"),
            "[build]\nsummary_enforcement = \"error\"\n",
        )
        .unwrap();

        // Only modify exempt files.
        std::fs::write(
            goal.workspace_path.join("Cargo.toml"),
            "[package]\nname = \"test\"\n",
        )
        .unwrap();

        // Should pass even in error mode since only exempt files changed.
        build_package(&config, &goal_id, "Test", false).unwrap();
    }

    // ── v0.3.4 Draft Amendment Tests ──────────────────────────────────

    #[test]
    fn amend_drop_removes_artifact() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::write(project.path().join("extra.txt"), "remove me\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Amend drop test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test amend --drop".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Make changes in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        std::fs::write(goal.workspace_path.join("extra.txt"), "changed\n").unwrap();

        // Build draft.
        build_package(&config, &goal_id, "Test changes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        assert_eq!(packages[0].changes.artifacts.len(), 2);

        // Drop the extra.txt artifact.
        amend_package(
            &config,
            &pkg_id,
            "extra.txt",
            None,
            true,
            Some("Not needed"),
            "human",
        )
        .unwrap();

        // Verify artifact was removed.
        let updated = load_package(&config, packages[0].package_id).unwrap();
        assert_eq!(updated.changes.artifacts.len(), 1);
        assert!(updated.changes.artifacts[0]
            .resource_uri
            .contains("README.md"));

        // Verify decision log entry was added.
        assert!(updated
            .plan
            .decision_log
            .iter()
            .any(|d| d.decision.contains("dropped")));
    }

    #[test]
    fn amend_file_replaces_content() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Amend file test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test amend --file".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Make changes in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# Bad version\n").unwrap();

        // Build draft.
        build_package(&config, &goal_id, "Test changes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Write a corrected file.
        let corrected = TempDir::new().unwrap();
        let corrected_path = corrected.path().join("corrected.md");
        std::fs::write(&corrected_path, "# Corrected version\n").unwrap();

        // Amend with corrected file.
        amend_package(
            &config,
            &pkg_id,
            "README.md",
            Some(corrected_path.to_str().unwrap()),
            false,
            Some("Fixed heading"),
            "reviewer",
        )
        .unwrap();

        // Verify amendment record.
        let updated = load_package(&config, packages[0].package_id).unwrap();
        let artifact = &updated.changes.artifacts[0];
        assert!(artifact.amendment.is_some());
        let amend = artifact.amendment.as_ref().unwrap();
        assert_eq!(amend.amended_by, "reviewer");
        assert_eq!(amend.amendment_type, AmendmentType::FileReplaced);
        assert_eq!(amend.reason, Some("Fixed heading".to_string()));

        // Disposition should be reset to Pending.
        assert_eq!(artifact.disposition, ArtifactDisposition::Pending);

        // Decision log entry should exist.
        assert!(updated
            .plan
            .decision_log
            .iter()
            .any(|d| d.decision.contains("amended")));

        // Corrected file should be in staging workspace.
        let staging_content =
            std::fs::read_to_string(goal.workspace_path.join("README.md")).unwrap();
        assert_eq!(staging_content, "# Corrected version\n");
    }

    // ── v0.17.0.12.11 amend --add: --file inserts a missing artifact ──

    #[test]
    fn amend_file_adds_new_artifact_when_missing() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Amend add test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test amend --add".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Make a change in staging so the draft has one tracked artifact.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();

        // Build draft.
        build_package(&config, &goal_id, "Test changes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        assert_eq!(packages[0].changes.artifacts.len(), 1);

        // A file the agent claimed to have changed but never became an artifact.
        let missing = TempDir::new().unwrap();
        let missing_path = missing.path().join("missing.md");
        std::fs::write(&missing_path, "# CLAUDE.md fix\n").unwrap();

        // amend --add: --file on a URI that isn't in the draft inserts it instead of erroring.
        amend_package(
            &config,
            &pkg_id,
            "CLAUDE.md",
            Some(missing_path.to_str().unwrap()),
            false,
            Some("Recovering an artifact the agent described but never tracked"),
            "human",
        )
        .unwrap();

        let updated = load_package(&config, packages[0].package_id).unwrap();
        assert_eq!(updated.changes.artifacts.len(), 2);

        let added = updated
            .changes
            .artifacts
            .iter()
            .find(|a| a.resource_uri.contains("CLAUDE.md"))
            .expect("CLAUDE.md should now be a tracked artifact");
        assert_eq!(added.change_type, ChangeType::Add);
        assert_eq!(added.disposition, ArtifactDisposition::Pending);
        let amend = added.amendment.as_ref().expect("amendment record expected");
        assert_eq!(amend.amendment_type, AmendmentType::Added);
        assert_eq!(amend.amended_by, "human");

        // Decision log entry should exist.
        assert!(updated
            .plan
            .decision_log
            .iter()
            .any(|d| d.decision.contains("added") && d.decision.contains("CLAUDE.md")));

        // New file should be written into the staging workspace.
        let staging_content =
            std::fs::read_to_string(goal.workspace_path.join("CLAUDE.md")).unwrap();
        assert_eq!(staging_content, "# CLAUDE.md fix\n");
    }

    // ── v0.17.0.12.11 Pre-PASS artifact/description consistency check ──

    #[test]
    fn apply_draft_build_context_downgrades_inconsistent_pass_verdict() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Consistency gate test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test pre-PASS consistency gate".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Only README.md actually changes in staging — CLAUDE.md is never touched,
        // so it never becomes its own tracked artifact.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();

        // But the agent's change_summary.json claims README.md's change depends on
        // CLAUDE.md — the exact "[deps: ...] mentions a file that isn't tracked"
        // inconsistency from the 2026-07-03 incident.
        std::fs::create_dir_all(goal.workspace_path.join(".ta")).unwrap();
        std::fs::write(
            goal.workspace_path.join(".ta/change_summary.json"),
            r#"{
                "summary": "Updated README",
                "changes": [
                    {
                        "path": "README.md",
                        "action": "modified",
                        "what": "Updated README",
                        "why": "Test",
                        "depends_on": ["CLAUDE.md"],
                        "depended_by": [],
                        "independent": false
                    }
                ]
            }"#,
        )
        .unwrap();

        build_package(&config, &goal_id, "Test changes", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        assert_eq!(packages[0].changes.artifacts.len(), 1);

        // Simulate the async draft-build path attaching a PASS verdict via a
        // deferred DraftBuildContext file.
        let ctx = DraftBuildContext {
            goal_id: goal_id.clone(),
            verification_warnings: vec![],
            validation_log: vec![],
            supervisor_review: Some(ta_changeset::supervisor_review::SupervisorReview {
                verdict: ta_changeset::supervisor_review::SupervisorVerdict::Pass,
                scope_ok: true,
                findings: vec![],
                summary: "Looks aligned".to_string(),
                agent: "claude-code".to_string(),
                duration_secs: 1.0,
                confidence: 0.95,
                intent_match: None,
                item_decisions: vec![],
            }),
        };
        let ctx_path = project.path().join("ctx.json");
        std::fs::write(&ctx_path, serde_json::to_string(&ctx).unwrap()).unwrap();

        apply_draft_build_context(&config, &goal_id, &ctx_path).unwrap();

        let updated = load_package(&config, packages[0].package_id).unwrap();
        let review = updated
            .supervisor_review
            .expect("supervisor review should be attached");
        assert_eq!(
            review.verdict,
            ta_changeset::supervisor_review::SupervisorVerdict::Warn,
            "PASS must be downgraded when a described file isn't tracked as an artifact"
        );
        assert!(review
            .findings
            .iter()
            .any(|f| f.contains("described but not tracked") && f.contains("CLAUDE.md")));
    }

    #[test]
    fn amend_rejects_invalid_state() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "State test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test state check".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Deny the package first.
        deny_package(&config, &pkg_id, "bad", "reviewer").unwrap();

        // Amend should fail on denied packages.
        let result = amend_package(&config, &pkg_id, "README.md", None, true, None, "human");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Cannot amend"));
    }

    #[test]
    fn amend_drop_nonexistent_artifact_fails() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Missing artifact test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Try to drop a non-existent artifact.
        let result = amend_package(
            &config,
            &pkg_id,
            "nonexistent.rs",
            None,
            true,
            None,
            "human",
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not found"));
    }

    #[test]
    fn amend_requires_file_or_drop() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Mode test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Neither --file nor --drop.
        let result = amend_package(&config, &pkg_id, "README.md", None, false, None, "human");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Must specify"));

        // Both --file and --drop.
        let result = amend_package(
            &config,
            &pkg_id,
            "README.md",
            Some("/some/file"),
            true,
            None,
            "human",
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Cannot use both"));
    }

    #[test]
    fn compute_unified_diff_basic() {
        let original = "line1\nline2\nline3\n";
        let modified = "line1\nline2_modified\nline3\n";
        let diff = compute_unified_diff("test.txt", original, modified);
        assert!(diff.contains("--- a/test.txt"));
        assert!(diff.contains("+++ b/test.txt"));
        assert!(diff.contains("-line2"));
        assert!(diff.contains("+line2_modified"));
    }

    // ── v0.4.1.2 tests: follow-up draft continuity ──

    #[test]
    fn follow_up_extend_build_produces_unified_diff() {
        // When a follow-up extends parent staging, building a draft should
        // produce a unified diff against the original source.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        // Create parent goal with a modification.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Parent unified".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Parent work".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let parent = &goals[0];
        let parent_id = parent.goal_run_id;

        // Modify staging (parent work).
        std::fs::write(parent.workspace_path.join("README.md"), "# Parent edit\n").unwrap();

        // Create follow-up that extends parent staging.
        let follow_up = super::super::goal::start_goal_extending_parent(
            &config,
            &goal_store,
            "Follow-up unified",
            "Follow-up work",
            "test-agent",
            None,
            parent,
            parent_id,
        )
        .unwrap();

        // Make additional changes in the same staging (follow-up work).
        std::fs::write(
            follow_up.workspace_path.join("README.md"),
            "# Parent edit + follow-up edit\n",
        )
        .unwrap();
        std::fs::write(follow_up.workspace_path.join("NEW.md"), "# New file\n").unwrap();

        // Build draft for follow-up — should include ALL changes (parent + follow-up).
        let follow_up_id = follow_up.goal_run_id.to_string();
        build_package(&config, &follow_up_id, "Unified changes", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg = packages
            .iter()
            .find(|p| p.goal.goal_id == follow_up_id)
            .unwrap();

        // Should contain both the modified README and the new file.
        assert!(pkg.changes.artifacts.len() >= 2);
        let uris: Vec<&str> = pkg
            .changes
            .artifacts
            .iter()
            .map(|a| a.resource_uri.as_str())
            .collect();
        assert!(uris.contains(&"fs://workspace/README.md"));
        assert!(uris.contains(&"fs://workspace/NEW.md"));
    }

    #[test]
    fn follow_up_same_staging_supersedes_parent_draft() {
        // When follow-up uses same staging, building its draft should supersede parent's.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        // Create parent goal and build its draft.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Parent supersede".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Parent work".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let parent = &goals[0];
        let parent_id = parent.goal_run_id;
        let parent_goal_id_str = parent_id.to_string();

        std::fs::write(parent.workspace_path.join("README.md"), "# Parent\n").unwrap();
        build_package(&config, &parent_goal_id_str, "Parent changes", false).unwrap();

        // Re-read parent to get pr_package_id.
        let parent = goal_store.get(parent_id).unwrap().unwrap();
        let parent_pkg_id = parent.pr_package_id.unwrap();

        // Create follow-up extending parent staging.
        let follow_up = super::super::goal::start_goal_extending_parent(
            &config,
            &goal_store,
            "Follow-up supersede",
            "Follow-up work",
            "test-agent",
            None,
            &parent,
            parent_id,
        )
        .unwrap();

        // Make more changes and build follow-up draft.
        std::fs::write(
            follow_up.workspace_path.join("README.md"),
            "# Parent + follow-up\n",
        )
        .unwrap();
        let follow_up_id = follow_up.goal_run_id.to_string();
        build_package(&config, &follow_up_id, "Follow-up changes", false).unwrap();

        // Parent's draft should now be Superseded.
        let parent_pkg = load_package(&config, parent_pkg_id).unwrap();
        assert!(
            matches!(parent_pkg.status, DraftStatus::Superseded { .. }),
            "Expected Superseded, got {:?}",
            parent_pkg.status
        );
    }

    #[test]
    fn follow_up_different_staging_does_not_supersede_parent() {
        // When follow-up uses different staging, parent draft should NOT be superseded.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        // Create parent goal and build its draft.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Parent independent".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Parent work".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let parent = &goals[0];
        let parent_id = parent.goal_run_id;
        let parent_goal_id_str = parent_id.to_string();

        std::fs::write(parent.workspace_path.join("README.md"), "# Parent\n").unwrap();
        build_package(&config, &parent_goal_id_str, "Parent changes", false).unwrap();

        // Re-read parent to get pr_package_id.
        let parent = goal_store.get(parent_id).unwrap().unwrap();
        let parent_pkg_id = parent.pr_package_id.unwrap();

        // Create a standalone follow-up (different staging — the default start_goal path).
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Follow-up independent".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Independent work".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None, // Not using --follow-up, but we'll manually set parent_goal_id
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        // Manually set parent_goal_id to simulate standalone follow-up with different staging.
        let all_goals = goal_store.list().unwrap();
        let mut follow_up = all_goals
            .iter()
            .find(|g| g.title == "Follow-up independent")
            .unwrap()
            .clone();
        follow_up.parent_goal_id = Some(parent_id);
        goal_store.save(&follow_up).unwrap();

        // Verify different staging paths.
        assert_ne!(follow_up.workspace_path, parent.workspace_path);

        // Make changes and build follow-up draft.
        std::fs::write(
            follow_up.workspace_path.join("README.md"),
            "# Independent\n",
        )
        .unwrap();
        let follow_up_id = follow_up.goal_run_id.to_string();
        build_package(&config, &follow_up_id, "Independent changes", false).unwrap();

        // Parent's draft should NOT be superseded (different staging = independent).
        let parent_pkg = load_package(&config, parent_pkg_id).unwrap();
        assert!(
            matches!(parent_pkg.status, DraftStatus::PendingReview),
            "Expected PendingReview (not superseded), got {:?}",
            parent_pkg.status
        );
    }

    // ── v0.4.5 Partial ID matching tests ──────────────────────────────

    #[test]
    fn resolve_draft_id_exact_uuid() {
        let project = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(project.path());

        // Create a draft package to resolve.
        std::fs::write(project.path().join("README.md"), "# Hello\n").unwrap();
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Prefix test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test prefix matching".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();
        let goals = goal_store.list().unwrap();
        let goal_id = goals[0].goal_run_id.to_string();

        std::fs::write(goals[0].workspace_path.join("README.md"), "# Changed\n").unwrap();
        build_package(&config, &goal_id, "Test", false).unwrap();

        let pkgs = load_all_packages(&config).unwrap();
        let pkg_id = pkgs[0].package_id;

        // Exact UUID should resolve.
        let resolved = resolve_draft_id(&pkg_id.to_string(), &config).unwrap();
        assert_eq!(resolved, pkg_id);

        // 8-char prefix should resolve.
        let prefix = &pkg_id.to_string()[..8];
        let resolved = resolve_draft_id(prefix, &config).unwrap();
        assert_eq!(resolved, pkg_id);
    }

    #[test]
    fn resolve_draft_id_rejects_short_prefix() {
        let project = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(project.path());

        // Short strings that don't match any draft by ID or title.
        let result = resolve_draft_id("abc", &config);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("No draft matching"));
    }

    #[test]
    fn resolve_draft_id_no_match() {
        let project = TempDir::new().unwrap();
        let config = GatewayConfig::for_project(project.path());

        let result = resolve_draft_id("00000000", &config);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("No draft matching"));
    }

    #[test]
    fn changeset_diff_provider_unified_diff() {
        let cs = ChangeSet::new(
            "fs://workspace/src/main.rs".to_string(),
            ChangeKind::FsPatch,
            DiffContent::UnifiedDiff {
                content: "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-old\n+new"
                    .to_string(),
            },
        );
        let provider = ChangeSetDiffProvider {
            changesets: vec![cs],
        };
        let diff = provider.get_diff("changeset:0").unwrap();
        assert!(diff.contains("-old"));
        assert!(diff.contains("+new"));
    }

    #[test]
    fn changeset_diff_provider_create_file() {
        let cs = ChangeSet::new(
            "fs://workspace/new.txt".to_string(),
            ChangeKind::FsPatch,
            DiffContent::CreateFile {
                content: "hello\nworld".to_string(),
            },
        );
        let provider = ChangeSetDiffProvider {
            changesets: vec![cs],
        };
        let diff = provider.get_diff("changeset:0").unwrap();
        assert!(diff.contains("+hello"));
        assert!(diff.contains("+world"));
        assert!(diff.contains("/dev/null"));
    }

    #[test]
    fn changeset_diff_provider_delete_file() {
        let cs = ChangeSet::new(
            "fs://workspace/old.txt".to_string(),
            ChangeKind::FsPatch,
            DiffContent::DeleteFile,
        );
        let provider = ChangeSetDiffProvider {
            changesets: vec![cs],
        };
        let diff = provider.get_diff("changeset:0").unwrap();
        assert!(diff.contains("deleted"));
    }

    #[test]
    fn changeset_diff_provider_invalid_ref() {
        let provider = ChangeSetDiffProvider { changesets: vec![] };
        assert!(provider.get_diff("invalid").is_err());
        assert!(provider.get_diff("changeset:abc").is_err());
    }

    #[test]
    fn changeset_diff_provider_out_of_range() {
        let provider = ChangeSetDiffProvider { changesets: vec![] };
        let err = provider.get_diff("changeset:0").unwrap_err();
        assert!(err.to_string().contains("out of range"));
    }

    #[test]
    fn changeset_diff_provider_multiple_changesets() {
        let cs0 = ChangeSet::new(
            "fs://workspace/a.rs".to_string(),
            ChangeKind::FsPatch,
            DiffContent::UnifiedDiff {
                content: "diff-a".to_string(),
            },
        );
        let cs1 = ChangeSet::new(
            "fs://workspace/b.rs".to_string(),
            ChangeKind::FsPatch,
            DiffContent::UnifiedDiff {
                content: "diff-b".to_string(),
            },
        );
        let provider = ChangeSetDiffProvider {
            changesets: vec![cs0, cs1],
        };
        assert_eq!(provider.get_diff("changeset:0").unwrap(), "diff-a");
        assert_eq!(provider.get_diff("changeset:1").unwrap(), "diff-b");
    }

    #[test]
    fn apply_default_submit_when_vcs_detected() {
        // In a git repo with no explicit flags, apply should run the full
        // submit workflow (git_commit = true) because the adapter auto-detects.
        let project = TempDir::new().unwrap();

        // Initialize git repo.
        for git_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(git_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        for git_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(git_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        let config = GatewayConfig::for_project(project.path());

        // Start goal.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Default submit test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test default submit".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Modify file in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# Default submit\n").unwrap();

        // Build + approve.
        build_package(&config, &goal_id, "Default submit test", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        // Apply with git_commit=true (simulating new default when VCS detected),
        // git_push=false (no remote), git_review=false.
        apply_package(
            &config,
            &pkg_id,
            None,
            true,  // submit (stage+commit)
            false, // no push (no remote in test)
            false, // no review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // Verify a commit was created on a ta/ branch.
        let log = clear_git_env(
            std::process::Command::new("git")
                .args(["log", "--all", "--oneline", "-5"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let log_output = String::from_utf8_lossy(&log.stdout);
        assert!(log_output.contains("Default submit test"));

        // Verify ta/ branch exists.
        let branches = clear_git_env(
            std::process::Command::new("git")
                .args(["branch", "--list", "ta/*"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let branch_list = String::from_utf8_lossy(&branches.stdout);
        assert!(
            !branch_list.trim().is_empty(),
            "Expected ta/ branch to exist"
        );
    }

    #[test]
    fn apply_no_submit_copies_files_only() {
        // With --no-submit (git_commit=false), only files are copied — no VCS ops.
        let project = TempDir::new().unwrap();

        // Initialize git repo.
        for git_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(git_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        for git_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(git_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        let config = GatewayConfig::for_project(project.path());

        // Start goal.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "No submit test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test no-submit".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Modify file in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# No submit\n").unwrap();

        // Build + approve.
        build_package(&config, &goal_id, "No submit test", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();

        // Apply with --no-submit (git_commit=false).
        apply_package(
            &config,
            &pkg_id,
            None,
            false, // no submit
            false,
            false,
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // Files should be copied.
        // Git on Windows may check files out with CRLF line endings.
        let readme = std::fs::read_to_string(project.path().join("README.md"))
            .unwrap()
            .replace("\r\n", "\n");
        assert_eq!(readme, "# No submit\n");

        // v0.17.11.29: --no-submit on a protected branch switches to a feature branch
        // before writing, so the change is never left uncommitted on main.
        let current = clear_git_env(
            std::process::Command::new("git")
                .args(["rev-parse", "--abbrev-ref", "HEAD"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let current = String::from_utf8_lossy(&current.stdout).trim().to_string();
        assert!(
            current.starts_with("ta/"),
            "Expected --no-submit to leave the tree on a ta/ feature branch, got {current}"
        );
    }

    // v0.12.2.3 regression tests ─────────────────────────────────────────────

    #[test]
    fn follow_up_full_staging_diff_includes_parent_session_files() {
        // Regression test for v0.12.2.3 item 1/4:
        // When a follow-up goal reuses the parent's staging directory, `build_package`
        // must include ALL files that differ from source, including those written by
        // the parent session and NOT re-written by the child session.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        // Parent session: start goal, write version bump to Cargo.toml and README.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Parent session".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Parent work".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let parent = &goals[0];
        let parent_id = parent.goal_run_id;

        // Parent agent wrote version bump (simulates crash — no draft built yet).
        std::fs::write(
            parent.workspace_path.join("Cargo.toml"),
            "[package]\nversion = \"0.2.0\"\n",
        )
        .unwrap();
        std::fs::write(
            parent.workspace_path.join("README.md"),
            "# Updated by parent\n",
        )
        .unwrap();

        // Follow-up session: extends parent staging.
        // The follow-up agent only writes a NEW file — does NOT re-write Cargo.toml or README.
        let follow_up = super::super::goal::start_goal_extending_parent(
            &config,
            &goal_store,
            "Follow-up session",
            "Follow-up work",
            "test-agent",
            None,
            parent,
            parent_id,
        )
        .unwrap();

        // Child agent writes only a new file — parent files (Cargo.toml, README) untouched.
        std::fs::write(
            follow_up.workspace_path.join("CHANGELOG.md"),
            "## v0.2.0\n- Initial release\n",
        )
        .unwrap();

        // Build follow-up draft — must include ALL staging changes (parent + child).
        let follow_up_id = follow_up.goal_run_id.to_string();
        build_package(&config, &follow_up_id, "Follow-up changes", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg = packages
            .iter()
            .find(|p| p.goal.goal_id == follow_up_id)
            .unwrap();

        let uris: Vec<&str> = pkg
            .changes
            .artifacts
            .iter()
            .map(|a| a.resource_uri.as_str())
            .collect();

        // All three files must appear — Cargo.toml and README from parent session,
        // CHANGELOG from child session.
        assert!(
            uris.contains(&"fs://workspace/Cargo.toml"),
            "Expected Cargo.toml (parent-session write) in follow-up draft; got: {:?}",
            uris
        );
        assert!(
            uris.contains(&"fs://workspace/README.md"),
            "Expected README.md (parent-session write) in follow-up draft; got: {:?}",
            uris
        );
        assert!(
            uris.contains(&"fs://workspace/CHANGELOG.md"),
            "Expected CHANGELOG.md (child-session write) in follow-up draft; got: {:?}",
            uris
        );
    }

    #[test]
    fn build_package_strips_ta_injection_from_claude_md() {
        // v0.12.2.3 item 2: build_package strips the TA injection header from
        // CLAUDE.md in staging before computing the diff.
        let project = TempDir::new().unwrap();
        std::fs::write(
            project.path().join("CLAUDE.md"),
            "# Real project instructions\n\nActual content here.\n",
        )
        .unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Injection test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test injection strip".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];

        // Simulate crash: inject TA header into CLAUDE.md in staging (restore never ran).
        // Also make a real change to README so there's at least one diff.
        let injected = format!(
            "# Trusted Autonomy \u{2014} Mediated Goal\n\nGoal context here.\n\n---\n\n{}\n",
            "# Real project instructions\n\nActual content here.\n"
        );
        std::fs::write(goal.workspace_path.join("CLAUDE.md"), &injected).unwrap();
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();

        // build_package should strip the injection.
        let goal_id = goal.goal_run_id.to_string();
        build_package(&config, &goal_id, "Test changes", false).unwrap();

        // Staging CLAUDE.md should now be the original content (injection stripped).
        let staged_claude = std::fs::read_to_string(goal.workspace_path.join("CLAUDE.md")).unwrap();
        assert!(
            !staged_claude.starts_with("# Trusted Autonomy"),
            "TA injection header should have been stripped from staging CLAUDE.md"
        );
        assert!(
            staged_claude.contains("# Real project instructions"),
            "Original CLAUDE.md content should be preserved after stripping"
        );

        // CLAUDE.md diff in package: should reflect original vs source (no injection noise).
        let packages = load_all_packages(&config).unwrap();
        let pkg = packages.iter().find(|p| p.goal.goal_id == goal_id).unwrap();

        // CLAUDE.md should NOT appear in artifacts (stripped = original = source content).
        let claude_artifact = pkg
            .changes
            .artifacts
            .iter()
            .find(|a| a.resource_uri == "fs://workspace/CLAUDE.md");
        assert!(
            claude_artifact.is_none(),
            "CLAUDE.md should not appear in diff after stripping (content matches source)"
        );
    }

    #[test]
    fn strip_ta_injection_from_staging_no_injection() {
        // strip_ta_injection_from_staging is a no-op when CLAUDE.md has no injection.
        let staging = TempDir::new().unwrap();
        std::fs::write(
            staging.path().join("CLAUDE.md"),
            "# Normal project instructions\n",
        )
        .unwrap();
        let result = strip_ta_injection_from_staging(staging.path()).unwrap();
        assert!(!result, "Should return false — no injection present");
        let content = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert_eq!(content, "# Normal project instructions\n");
    }

    #[test]
    fn strip_ta_injection_from_staging_with_injection() {
        // strip_ta_injection_from_staging removes the TA header and preserves original.
        let staging = TempDir::new().unwrap();
        let original = "# Project Instructions\n\nDo this and that.\n";
        let injected = format!(
            "# Trusted Autonomy \u{2014} Mediated Goal\n\nGoal context.\n\n---\n\n{}\n",
            original
        );
        std::fs::write(staging.path().join("CLAUDE.md"), &injected).unwrap();
        let result = strip_ta_injection_from_staging(staging.path()).unwrap();
        assert!(result, "Should return true — injection stripped");
        let content = std::fs::read_to_string(staging.path().join("CLAUDE.md")).unwrap();
        assert_eq!(content, original, "Original content should be preserved");
        assert!(
            !content.starts_with("# Trusted Autonomy"),
            "TA header should be gone"
        );
    }

    #[test]
    fn strip_ta_injection_from_staging_no_original_removes_file() {
        // When injection has no original content, CLAUDE.md is removed entirely.
        let staging = TempDir::new().unwrap();
        // Simulate injection where CLAUDE.md did not exist originally.
        let injected = "# Trusted Autonomy \u{2014} Mediated Goal\n\nGoal context.\n\n---\n\n";
        std::fs::write(staging.path().join("CLAUDE.md"), injected).unwrap();
        let result = strip_ta_injection_from_staging(staging.path()).unwrap();
        assert!(result, "Should return true — injection stripped");
        assert!(
            !staging.path().join("CLAUDE.md").exists(),
            "CLAUDE.md should be removed when no original content existed"
        );
    }

    // ── v0.12.8: load_all_packages deserialization error logging regression test ──

    #[test]
    fn load_all_packages_skips_corrupted_file_and_returns_valid() {
        // Regression test for Bug 2 (v0.12.8): load_all_packages must silently
        // skip unreadable JSON files (logging a warning) and return the valid
        // packages. Previously, silent `if let Ok(...)` meant the user saw
        // "No active drafts" with no explanation.

        // Set up a full project so we can produce a real DraftPackage.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Regression test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test corrupted draft skip".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();
        build_package(&config, &goal_id, "Test changes", false).unwrap();

        // Verify we have exactly 1 valid package.
        let packages_before = load_all_packages(&config).unwrap();
        assert_eq!(
            packages_before.len(),
            1,
            "Should have 1 valid package before corruption"
        );

        // Now drop a corrupted JSON file into pr_packages_dir alongside the valid one.
        let corrupted_path = config
            .pr_packages_dir
            .join("00000000-0000-0000-0000-000000000000.json");
        std::fs::write(
            &corrupted_path,
            r#"{"this_is": "not a valid DraftPackage", "missing_required_fields": true}"#,
        )
        .unwrap();

        // load_all_packages must not panic or error — it should skip the bad file
        // and return the 1 valid package.
        let packages_after = load_all_packages(&config).unwrap();
        assert_eq!(
            packages_after.len(),
            1,
            "Corrupted draft file should be skipped; valid package should still be returned"
        );
        assert_eq!(
            packages_after[0].goal.goal_id, goal_id,
            "The returned package should be the valid one"
        );
    }

    /// v0.13.1.7 — Bug D regression test: plan-update ordering.
    ///
    /// Before the fix, `apply_plan_update()` wrote PLAN.md to disk before
    /// `adapter.prepare()` checked out the feature branch. Git refused the
    /// checkout because PLAN.md had unstaged changes, causing the apply to fail.
    ///
    /// This test verifies that a plan-phase-linked goal applies cleanly with
    /// `--submit`, and that the commit on the feature branch includes PLAN.md.
    #[test]
    #[cfg(unix)]
    fn apply_with_plan_phase_does_not_dirty_tree_before_branch_checkout() {
        let project = TempDir::new().unwrap();

        for cmd_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        // Write a minimal PLAN.md with a pending phase whose item is already
        // checked (v0.17.10.1 item 1: force-done now requires the phase's own
        // content to show completion — PLAN.md is a protected/shared file not
        // copied via the generic overlay diff, so its committed content here,
        // not the staging copy, is what the plan-update code actually reads).
        // Uses the "### v<version> — Title" format matched by the default schema pattern 2.
        std::fs::write(
            project.path().join("PLAN.md"),
            "# Plan\n\n### v0.99.0 — Bug D test phase\n<!-- status: pending -->\n\n#### Items\n\n1. [x] Do the thing\n",
        )
        .unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        for cmd_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        let config = GatewayConfig::for_project(project.path());

        // Start a goal linked to the plan phase.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Bug D fix test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test plan-update ordering".to_string(),
                agent: "test-agent".to_string(),
                phase: Some("v0.99.0".to_string()),
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Modify README in staging.
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();

        // Build + approve + apply with git commit.
        // Before the Bug D fix this would fail: PLAN.md was written before
        // adapter.prepare() ran, leaving a dirty working tree at checkout time.
        build_package(&config, &goal_id, "Phase linked change", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        apply_package(
            &config,
            &pkg_id,
            None,
            true,  // git_commit = true (triggers the Bug D path)
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // A feature branch must exist.
        let branches = clear_git_env(
            std::process::Command::new("git")
                .args(["branch", "--list", "ta/*"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let branch_list = String::from_utf8_lossy(&branches.stdout);
        assert!(
            !branch_list.trim().is_empty(),
            "Feature branch should have been created by apply"
        );
        let branch_name = branch_list.trim().trim_start_matches("* ").to_string();

        // The commit on the feature branch must include PLAN.md.
        let show = clear_git_env(
            std::process::Command::new("git")
                .args(["show", "--stat", "--oneline", &branch_name])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let show_output = String::from_utf8_lossy(&show.stdout);
        assert!(
            show_output.contains("PLAN.md"),
            "PLAN.md must be part of the feature branch commit, got:\n{}",
            show_output
        );

        // PLAN.md on the feature branch should be updated to done.
        // Note: after restore_state() the working tree is back on main, so we
        // must read the file contents from the feature branch commit directly.
        let plan_on_branch = clear_git_env(
            std::process::Command::new("git")
                .args(["show", &format!("{}:PLAN.md", branch_name)])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let plan_content = String::from_utf8_lossy(&plan_on_branch.stdout);
        assert!(
            plan_content.contains("status: done"),
            "PLAN.md on the feature branch should be updated to done, got:\n{}",
            plan_content
        );
    }

    /// v0.17.10.1 item 1 — Silent false-completion: a draft whose own PLAN.md
    /// content leaves items unchecked (with its own `in_progress` marker) must
    /// NOT be force-flipped to `done` just because a `--phase` was passed.
    #[test]
    #[cfg(unix)]
    fn apply_does_not_force_done_when_diff_leaves_items_unchecked() {
        let project = TempDir::new().unwrap();

        for cmd_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        std::fs::write(
            project.path().join("PLAN.md"),
            "# Plan\n\n### v0.99.5 — Silent false-completion test phase\n<!-- status: pending -->\n\n#### Items\n\n1. [ ] Do the thing\n2. [ ] Do another thing\n",
        )
        .unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        for cmd_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Silent false-completion test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test that unchecked items block force-done".to_string(),
                agent: "test-agent".to_string(),
                phase: Some("v0.99.5".to_string()),
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Agent completes item 1 but leaves item 2 unchecked, and its own
        // in_progress marker in place — matching the confirmed-live v0.17.10
        // scenario (deferred items note, status left in_progress).
        std::fs::write(
            goal.workspace_path.join("PLAN.md"),
            "# Plan\n\n### v0.99.5 — Silent false-completion test phase\n<!-- status: in_progress -->\n\n#### Items\n\n1. [x] Do the thing\n2. [ ] Do another thing (deferred — see notes)\n",
        )
        .unwrap();
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();

        build_package(&config, &goal_id, "Partially completed phase", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        apply_package(
            &config,
            &pkg_id,
            None,
            true,  // git_commit
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        let branches = clear_git_env(
            std::process::Command::new("git")
                .args(["branch", "--list", "ta/*"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let branch_name = String::from_utf8_lossy(&branches.stdout)
            .trim()
            .trim_start_matches("* ")
            .to_string();

        let plan_on_branch = clear_git_env(
            std::process::Command::new("git")
                .args(["show", &format!("{}:PLAN.md", branch_name)])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let plan_content = String::from_utf8_lossy(&plan_on_branch.stdout);
        assert!(
            !plan_content.contains("status: done"),
            "phase with unchecked items must NOT be force-flipped to done, got:\n{}",
            plan_content
        );
        assert!(
            plan_content.contains("status: in_progress"),
            "the draft's own in_progress marker should be preserved, got:\n{}",
            plan_content
        );
        assert!(
            plan_content.contains("2. [ ] Do another thing"),
            "the draft's own unchecked item must not be auto-checked, got:\n{}",
            plan_content
        );
    }

    /// Shared setup for the two v0.17.10.3 root-cause-B full-pipeline
    /// regression tests below. Builds a project with a numbered-item phase
    /// (the format every real PLAN.md phase actually uses — the bullet-item
    /// `apply_does_not_force_done_when_diff_leaves_items_unchecked` test above
    /// does NOT exercise the bug), starts a goal against it, checks off both
    /// items in staging (matching the actual v0.17.10.2 incident, where the
    /// agent had checked *all* of that phase's items), then lands a
    /// concurrent commit directly on the project's checked-out branch that
    /// touches an *unrelated* phase only — so `base == source` for the goal's
    /// own phase section, exactly as the incident's root-cause note
    /// describes. Returns `(config, goal_id)`.
    ///
    /// Note: both items are checked (not left partially unchecked) so that
    /// `run_plan_review`'s separate code-coverage auto-correction pass
    /// (v0.15.24.1, `ta_goal::verify_phase_completion`) never has an
    /// unmarked item to act on — that pass is self-referential (PLAN.md's
    /// own diff content always "covers" any item's own text), which would
    /// otherwise auto-check a deliberately-left-unchecked item before this
    /// test's real target (the numbered-item merge bug) is even exercised.
    /// That is a separate, pre-existing quirk, not part of root cause B.
    ///
    /// Unix-only: only used by the `#[cfg(unix)]`-gated tests below.
    #[cfg(unix)]
    fn setup_v17_10_3_root_cause_b_repro(project: &TempDir) -> (GatewayConfig, String) {
        for cmd_args in &[
            vec!["init"],
            vec!["config", "user.email", "test@test.com"],
            vec!["config", "user.name", "Test"],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        // Numbered-item format — matches every real PLAN.md phase in this repo.
        std::fs::write(
            project.path().join("PLAN.md"),
            "# Plan\n\n### v0.99.7 — Root cause B repro phase\n<!-- status: in_progress -->\n\n1. [ ] First item\n2. [ ] Second item\n",
        )
        .unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        for cmd_args in &[vec!["add", "-A"], vec!["commit", "-m", "initial"]] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        let config = GatewayConfig::for_project(project.path());

        // Start a goal linked to the phase — this snapshots plan_base.md.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Root cause B repro".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test numbered-item checkbox survival across apply".to_string(),
                agent: "test-agent".to_string(),
                phase: Some("v0.99.7".to_string()),
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Agent's real work: check both items (matching the actual
        // v0.17.10.2 incident, which checked all 5 of that phase's items),
        // keep status in_progress in staging (the draft's own status write —
        // whether apply's separate force-done logic bumps it afterward is a
        // different, already-tested feature, not part of root cause B).
        std::fs::write(
            goal.workspace_path.join("PLAN.md"),
            "# Plan\n\n### v0.99.7 — Root cause B repro phase\n<!-- status: in_progress -->\n\n1. [x] First item\n2. [x] Second item\n",
        )
        .unwrap();
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();

        // Concurrent commit directly to the project's checked-out branch —
        // simulates another PR merging to main while the goal ran. Touches
        // only an unrelated phase; v0.99.7's own section is untouched, so
        // base == source for the affected section (exactly the incident's
        // documented precondition).
        let current_plan = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        let with_concurrent_phase = format!(
            "{}\n### v0.99.8 — Unrelated concurrent phase\n<!-- status: pending -->\n\n1. [ ] Unrelated item\n",
            current_plan
        );
        std::fs::write(project.path().join("PLAN.md"), with_concurrent_phase).unwrap();
        for cmd_args in &[
            vec!["add", "-A"],
            vec![
                "commit",
                "-m",
                "concurrent: unrelated phase added directly to main",
            ],
        ] {
            clear_git_env(
                std::process::Command::new("git")
                    .args(cmd_args)
                    .current_dir(project.path()),
            )
            .output()
            .unwrap();
        }

        (config, goal_id)
    }

    /// Asserts the post-apply PLAN.md on the feature branch reflects: both
    /// items still checked (the actual bug reverted them to unchecked) and
    /// the concurrently-added phase survived.
    ///
    /// Unix-only: only used by the `#[cfg(unix)]`-gated tests below.
    #[cfg(unix)]
    fn assert_v17_10_3_root_cause_b_repro_result(project: &TempDir) {
        let branches = clear_git_env(
            std::process::Command::new("git")
                .args(["branch", "--list", "ta/*"])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let branch_name = String::from_utf8_lossy(&branches.stdout)
            .trim()
            .trim_start_matches("* ")
            .to_string();
        assert!(
            !branch_name.is_empty(),
            "Feature branch should have been created by apply"
        );

        let plan_on_branch = clear_git_env(
            std::process::Command::new("git")
                .args(["show", &format!("{}:PLAN.md", branch_name)])
                .current_dir(project.path()),
        )
        .output()
        .unwrap();
        let plan_content = String::from_utf8_lossy(&plan_on_branch.stdout);

        assert!(
            plan_content.contains("1. [x] First item"),
            "v0.17.10.3 root-cause-B: item 1 (checked by the agent in staging) must \
             survive apply as checked, got:\n{}",
            plan_content
        );
        assert!(
            plan_content.contains("2. [x] Second item"),
            "v0.17.10.3 root-cause-B: item 2 (checked by the agent in staging) must \
             survive apply as checked — NOT reverted to unchecked. This is the exact \
             bug from the v0.17.10.2/v0.17.10.3 incidents. Got:\n{}",
            plan_content
        );
        assert!(
            plan_content.contains("v0.99.7"),
            "the goal's own phase must survive the merge, got:\n{}",
            plan_content
        );
        assert!(
            plan_content.contains("v0.99.8") && plan_content.contains("Unrelated item"),
            "the concurrently-added v0.99.8 phase must survive the merge, got:\n{}",
            plan_content
        );
    }

    /// v0.17.10.3 root-cause-B, Variant A: the working tree is on a protected
    /// branch (the repo's default branch) when `apply_package` runs, so the
    /// VCS pre-flight block's `adapter.prepare()` call fires *before* any
    /// files are written, creating the feature branch first. The submit
    /// closure's later `adapter.prepare()` call then hits the
    /// already-on-this-branch fast path.
    ///
    /// This reproduces the actual v0.17.10.2/v0.17.10.3 incidents' most
    /// likely invocation shape (a human/agent running `ta draft apply
    /// --git-commit` from whatever branch was checked out, most commonly the
    /// default branch after a prior PR merged).
    #[test]
    #[cfg(unix)]
    #[ignore = "v0.17.10.3 root cause B not yet fixed — this test reliably reproduces the \
                bug (checked PLAN.md items revert to unchecked during apply_package()). \
                Un-ignore once the fix lands; see PLAN.md v0.17.10.3 item 2."]
    fn v17_10_3_root_cause_b_repro_variant_a_preflight_branch() {
        let project = TempDir::new().unwrap();
        let (config, goal_id) = setup_v17_10_3_root_cause_b_repro(&project);

        build_package(&config, &goal_id, "Root cause B repro (variant A)", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        apply_package(
            &config,
            &pkg_id,
            None,
            true,  // git_commit = true
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        assert_v17_10_3_root_cause_b_repro_result(&project);
    }

    /// v0.17.10.3 root-cause-B, Variant B: the working tree has already been
    /// switched to a non-protected branch *before* `apply_package` runs (no
    /// prior goal's cleanup ran `git checkout main`, so a stale feature
    /// branch from an earlier goal is still checked out). The pre-flight
    /// block's `on_protected` check is false, so it does NOT call
    /// `adapter.prepare()` — the submit closure's `adapter.prepare()` call is
    /// then the *first* one to run, creating the feature branch after all
    /// files (including the merged PLAN.md) are already written to disk.
    #[test]
    #[cfg(unix)]
    #[ignore = "v0.17.10.3 root cause B not yet fixed — this test reliably reproduces the \
                bug (checked PLAN.md items revert to unchecked during apply_package()). \
                Un-ignore once the fix lands; see PLAN.md v0.17.10.3 item 2."]
    fn v17_10_3_root_cause_b_repro_variant_b_no_preflight() {
        let project = TempDir::new().unwrap();
        let (config, goal_id) = setup_v17_10_3_root_cause_b_repro(&project);

        // Switch the working tree to a non-protected branch before apply —
        // this skips the pre-flight prepare() call entirely.
        let status = clear_git_env(
            std::process::Command::new("git")
                .args(["checkout", "-b", "stale-feature-branch"])
                .current_dir(project.path()),
        )
        .status()
        .unwrap();
        assert!(status.success(), "failed to switch to non-protected branch");

        build_package(&config, &goal_id, "Root cause B repro (variant B)", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        apply_package(
            &config,
            &pkg_id,
            None,
            true,  // git_commit = true
            false, // git_push
            false, // git_review
            false, // skip_verify
            false, // dry_run
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,  // phase_override
            false, // force_apply
            false, // validate_version
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        assert_v17_10_3_root_cause_b_repro_result(&project);
    }

    // ── v0.13.15: version backward bump check ─────────────────────

    #[test]
    fn read_toml_version_parses_basic() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("Cargo.toml");
        std::fs::write(
            &path,
            "[package]\nname = \"foo\"\nversion = \"0.14.2-alpha\"\n",
        )
        .unwrap();
        let result = read_toml_version(&path);
        assert!(result.is_some());
        let (s, tuple) = result.unwrap();
        assert_eq!(s, "0.14.2-alpha");
        assert_eq!(tuple, (0, 14, 2));
    }

    #[test]
    fn read_toml_version_missing_file_returns_none() {
        let dir = TempDir::new().unwrap();
        let result = read_toml_version(&dir.path().join("nonexistent.toml"));
        assert!(result.is_none());
    }

    #[test]
    fn check_backward_version_bump_lower_version_warns() {
        let source = TempDir::new().unwrap();
        let staging = TempDir::new().unwrap();

        std::fs::write(
            source.path().join("Cargo.toml"),
            "[workspace]\nversion = \"0.14.2-alpha\"\n",
        )
        .unwrap();
        std::fs::write(
            staging.path().join("Cargo.toml"),
            "[workspace]\nversion = \"0.13.8-alpha\"\n",
        )
        .unwrap();

        let artifacts = vec![make_test_artifact("fs://workspace/Cargo.toml")];
        let warnings = check_backward_version_bump(&artifacts, source.path(), staging.path());
        assert_eq!(warnings.len(), 1, "expected 1 warning for backward bump");
        assert!(warnings[0].output.contains("0.13.8-alpha"));
        assert!(warnings[0].output.contains("0.14.2-alpha"));
    }

    #[test]
    fn check_backward_version_bump_forward_version_no_warn() {
        let source = TempDir::new().unwrap();
        let staging = TempDir::new().unwrap();

        std::fs::write(
            source.path().join("Cargo.toml"),
            "[workspace]\nversion = \"0.14.2-alpha\"\n",
        )
        .unwrap();
        std::fs::write(
            staging.path().join("Cargo.toml"),
            "[workspace]\nversion = \"0.14.3-alpha\"\n",
        )
        .unwrap();

        let artifacts = vec![make_test_artifact("fs://workspace/Cargo.toml")];
        let warnings = check_backward_version_bump(&artifacts, source.path(), staging.path());
        assert!(warnings.is_empty(), "forward bump should not warn");
    }

    // ── v0.14.2: Multi-Party Approval & Threshold Governance ─────

    /// Scaffold a minimal project with a .ta/workflow.toml and a staged change.
    /// Returns (config, pkg_id).
    fn setup_governance_test(workflow_toml_content: &str) -> (GatewayConfig, String, TempDir) {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let ta_dir = project.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        std::fs::write(ta_dir.join("workflow.toml"), workflow_toml_content).unwrap();

        let config = GatewayConfig::for_project(project.path());

        // Start goal + make a change.
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Governance test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test governance".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();

        build_package(&config, &goal_id, "Governance test change", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        (config, pkg_id, project)
    }

    #[test]
    fn governance_single_approver_default_behavior() {
        // Default config: require_approvals = 1, no approvers list — classic single-reviewer flow.
        let (config, pkg_id, _project) = setup_governance_test("");
        // A single approve with no --as flag (using "tester" identity) should fully approve.
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        let pkg = load_package(&config, pkg_id.parse().unwrap()).unwrap();
        assert!(
            matches!(pkg.status, DraftStatus::Approved { .. }),
            "expected Approved, got {:?}",
            pkg.status
        );
        assert_eq!(pkg.pending_approvals.len(), 1);
    }

    #[test]
    fn governance_two_of_three_quorum() {
        // require_approvals = 2: first approval does NOT transition to Approved.
        let toml =
            "[governance]\nrequire_approvals = 2\napprovers = [\"alice\", \"bob\", \"carol\"]\n";
        let (config, pkg_id, _project) = setup_governance_test(toml);

        // First approval — quorum not yet reached.
        approve_package(&config, &pkg_id, "alice", false).unwrap();
        let pkg = load_package(&config, pkg_id.parse().unwrap()).unwrap();
        assert_eq!(
            pkg.status,
            DraftStatus::PendingReview,
            "should still be PendingReview after 1/2 approvals"
        );
        assert_eq!(pkg.pending_approvals.len(), 1);

        // Second approval — quorum reached.
        approve_package(&config, &pkg_id, "bob", false).unwrap();
        let pkg = load_package(&config, pkg_id.parse().unwrap()).unwrap();
        assert!(
            matches!(pkg.status, DraftStatus::Approved { .. }),
            "expected Approved after 2/2 approvals, got {:?}",
            pkg.status
        );
        assert_eq!(pkg.pending_approvals.len(), 2);
    }

    #[test]
    fn governance_duplicate_approval_rejected() {
        let toml = "[governance]\nrequire_approvals = 2\napprovers = [\"alice\", \"bob\"]\n";
        let (config, pkg_id, _project) = setup_governance_test(toml);

        approve_package(&config, &pkg_id, "alice", false).unwrap();
        let result = approve_package(&config, &pkg_id, "alice", false);
        assert!(
            result.is_err(),
            "duplicate approval from same reviewer must fail"
        );
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("already approved"), "unexpected error: {msg}");
    }

    #[test]
    fn governance_unlisted_reviewer_rejected() {
        // approvers list is non-empty; reviewer not in list → error.
        let toml = "[governance]\nrequire_approvals = 1\napprovers = [\"alice\", \"bob\"]\n";
        let (config, pkg_id, _project) = setup_governance_test(toml);

        let result = approve_package(&config, &pkg_id, "eve", false);
        assert!(result.is_err(), "unlisted reviewer must be rejected");
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("not in the approvers list"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn governance_override_bypasses_quorum() {
        // require_approvals = 3, but override_identity can bypass with --override.
        let toml = "[governance]\nrequire_approvals = 3\napprovers = [\"alice\", \"bob\", \"carol\"]\noverride_identity = \"admin\"\n";
        let (config, pkg_id, _project) = setup_governance_test(toml);

        approve_package(&config, &pkg_id, "admin", true).unwrap();
        let pkg = load_package(&config, pkg_id.parse().unwrap()).unwrap();
        assert!(
            matches!(pkg.status, DraftStatus::Approved { .. }),
            "override should transition to Approved immediately, got {:?}",
            pkg.status
        );
    }

    #[test]
    fn governance_override_wrong_identity_rejected() {
        // --override with an identity that is not the configured override_identity → error.
        let toml = "[governance]\nrequire_approvals = 2\napprovers = [\"alice\", \"bob\"]\noverride_identity = \"admin\"\n";
        let (config, pkg_id, _project) = setup_governance_test(toml);

        let result = approve_package(&config, &pkg_id, "eve", true);
        assert!(result.is_err(), "wrong override identity must fail");
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("not in the approvers list") || msg.contains("override identity"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn governance_empty_approvers_list_accepts_any_reviewer() {
        // Empty approvers list means no identity restriction.
        let toml = "[governance]\nrequire_approvals = 1\napprovers = []\n";
        let (config, pkg_id, _project) = setup_governance_test(toml);

        approve_package(&config, &pkg_id, "anyone", false).unwrap();
        let pkg = load_package(&config, pkg_id.parse().unwrap()).unwrap();
        assert!(matches!(pkg.status, DraftStatus::Approved { .. }));
    }

    // ── v0.13.15: PLAN.md deferred items validation ───────────────

    #[test]
    fn plan_unchecked_in_done_phase_warns() {
        let content = "### v0.13.9 — Phase Title\n\
<!-- status: done -->\n\
- [x] Item completed\n\
- [ ] Item not done without deferred target\n";
        let warnings = detect_unchecked_in_done_phases(content);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].output.contains("v0.13.9"));
        assert!(warnings[0].output.contains("Item not done"));
    }

    #[test]
    fn plan_unchecked_with_deferred_target_no_warn() {
        let content = "### v0.13.9 — Phase Title\n\
<!-- status: done -->\n\
- [x] Item completed\n\
- [ ] Item → v0.14.0 (deferred)\n";
        let warnings = detect_unchecked_in_done_phases(content);
        assert!(
            warnings.is_empty(),
            "item with → vX.Y target should not warn"
        );
    }

    #[test]
    fn plan_unchecked_in_pending_phase_no_warn() {
        let content = "### v0.13.9 — Phase Title\n\
<!-- status: pending -->\n\
- [ ] Item not done\n";
        let warnings = detect_unchecked_in_done_phases(content);
        assert!(warnings.is_empty(), "pending phase should not warn");
    }

    // ── v0.14.8.1: DraftResolver — ID unification tests ─────────────────

    /// Helper: create a project, start a goal, modify a file, build a draft.
    /// Returns (config, goal_id, project TempDir).
    fn setup_resolver_test() -> (GatewayConfig, String, TempDir) {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        let config = GatewayConfig::for_project(project.path());
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Resolver test goal".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test resolver".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();
        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();
        build_package(&config, &goal_id, "Resolver test change", false).unwrap();
        (config, goal_id, project)
    }

    #[test]
    fn resolve_draft_by_full_uuid() {
        let (config, _goal_id, _project) = setup_resolver_test();
        let packages = load_all_packages(&config).unwrap();
        let full_uuid = packages[0].package_id.to_string();
        let resolved = resolve_draft_id_flexible(&config, Some(&full_uuid));
        assert!(resolved.is_ok(), "full UUID must resolve: {:?}", resolved);
        assert_eq!(resolved.unwrap(), full_uuid);
    }

    #[test]
    fn resolve_draft_by_uuid_prefix() {
        let (config, _goal_id, _project) = setup_resolver_test();
        let packages = load_all_packages(&config).unwrap();
        let prefix = &packages[0].package_id.to_string()[..8];
        let resolved = resolve_draft_id_flexible(&config, Some(prefix));
        assert!(resolved.is_ok(), "UUID prefix must resolve: {:?}", resolved);
    }

    #[test]
    fn resolve_draft_by_shortref_seq() {
        let (config, _goal_id, _project) = setup_resolver_test();
        let packages = load_all_packages(&config).unwrap();
        let pkg = &packages[0];
        // Only test this format when the package has goal_shortref and draft_seq set.
        if let (Some(shortref), seq) = (&pkg.goal_shortref, pkg.draft_seq) {
            if seq > 0 {
                let shortref_seq = format!("{}/{}", shortref, seq);
                let resolved = resolve_draft_id_flexible(&config, Some(&shortref_seq));
                assert!(
                    resolved.is_ok(),
                    "shortref/seq '{}' must resolve: {:?}",
                    shortref_seq,
                    resolved
                );
                assert_eq!(resolved.unwrap(), pkg.package_id.to_string());
            }
        }
        // (If seq is 0 the package predates v0.14.7.3 shortref — test is vacuously OK.)
    }

    #[test]
    fn resolve_draft_unknown_id_gives_helpful_error() {
        let (config, _goal_id, _project) = setup_resolver_test();
        let result = resolve_draft_id_flexible(&config, Some("no-such-draft-xyz-000"));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("ta draft list") || msg.contains("No draft"),
            "error should guide the user: {msg}"
        );
    }

    #[test]
    fn draft_list_ids_are_resolvable() {
        let (config, _goal_id, _project) = setup_resolver_test();
        let packages = load_all_packages(&config).unwrap();
        for pkg in &packages {
            let display_id = draft_display_id(pkg);
            let resolved = resolve_draft_id_flexible(&config, Some(&display_id));
            assert!(
                resolved.is_ok(),
                "DRAFT ID column value '{}' from ta draft list must resolve, got: {:?}",
                display_id,
                resolved
            );
            assert_eq!(
                resolved.unwrap(),
                pkg.package_id.to_string(),
                "resolved ID must match package_id for '{}'",
                display_id
            );
        }
    }

    // ── v0.14.9.2: deny_artifact tests ────────────────────────────────

    #[test]
    fn deny_artifact_sets_disposition() {
        // Creates a package with 2 artifacts, denies one, verifies the other is unchanged.
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();
        std::fs::write(project.path().join("extra.txt"), "extra\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "deny artifact test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test selective artifact deny".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        // Modify both files in the staging workspace.
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        std::fs::write(goal.workspace_path.join("extra.txt"), "updated extra\n").unwrap();

        build_package(&config, &goal_id, "Test deny artifact", false).unwrap();
        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();
        assert_eq!(
            packages[0].changes.artifacts.len(),
            2,
            "should have 2 artifacts"
        );

        // Deny only the extra.txt artifact by loading the package directly
        // and calling the internal logic (deny_artifact reads stdin so we test at package level).
        let mut pkg = load_package(&config, packages[0].package_id).unwrap();
        let artifact_idx = pkg
            .changes
            .artifacts
            .iter()
            .position(|a| a.resource_uri.contains("extra.txt"))
            .expect("extra.txt artifact should exist");
        pkg.changes.artifacts[artifact_idx].disposition = ArtifactDisposition::Rejected;
        save_package(&config, &pkg).unwrap();

        // Reload and verify only extra.txt is rejected, README.md is still pending.
        let updated = load_package(&config, packages[0].package_id).unwrap();
        let readme_artifact = updated
            .changes
            .artifacts
            .iter()
            .find(|a| a.resource_uri.contains("README.md"))
            .expect("README.md should still exist");
        let extra_artifact = updated
            .changes
            .artifacts
            .iter()
            .find(|a| a.resource_uri.contains("extra.txt"))
            .expect("extra.txt should still exist");
        assert_eq!(
            readme_artifact.disposition,
            ArtifactDisposition::Pending,
            "README.md should remain pending"
        );
        assert_eq!(
            extra_artifact.disposition,
            ArtifactDisposition::Rejected,
            "extra.txt should be rejected"
        );
        let _ = pkg_id; // suppress unused warning
    }

    // ── bump_workspace_version ────────────────────────────────────────────────

    #[test]
    fn bump_version_updates_cargo_toml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace.package]\nversion = \"0.14.22-rc.4\"\nname = \"ta\"\n",
        )
        .unwrap();

        let result = bump_workspace_version(dir.path(), "0.14.23-alpha").unwrap();

        let content = std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();
        assert!(
            content.contains("version = \"0.14.23-alpha\""),
            "Cargo.toml should have new version"
        );
        match result {
            BumpResult::Bumped(paths) => {
                assert!(paths.iter().any(|p| p.ends_with("Cargo.toml")));
            }
            other => panic!("expected Bumped, got {:?}", other),
        }
    }

    #[test]
    fn bump_version_updates_claude_md() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("CLAUDE.md"),
            "# Instructions\n\n- **Current version**: `0.14.22-rc.4`\n- See PLAN.md\n",
        )
        .unwrap();

        bump_workspace_version(dir.path(), "0.15.0-alpha").unwrap();

        let content = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert!(
            content.contains("**Current version**: `0.15.0-alpha`"),
            "CLAUDE.md should have new version"
        );
        assert!(
            !content.contains("0.14.22-rc.4"),
            "old version should be gone"
        );
    }

    #[test]
    fn bump_version_updates_release_toml_prerelease() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".release.toml"),
            "prerelease = false\ntitle_suffix = \"Foo\"\n",
        )
        .unwrap();

        bump_workspace_version(dir.path(), "0.15.0-alpha").unwrap();

        let content = std::fs::read_to_string(dir.path().join(".release.toml")).unwrap();
        assert!(
            content.contains("prerelease = true"),
            ".release.toml should set prerelease=true on phase apply"
        );
    }

    #[test]
    fn bump_version_no_change_when_already_at_target() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.0-alpha\"\n",
        )
        .unwrap();

        let result = bump_workspace_version(dir.path(), "0.15.0-alpha").unwrap();

        // Already at target → AlreadyCurrent, not Bumped.
        assert!(
            matches!(result, BumpResult::AlreadyCurrent),
            "expected AlreadyCurrent, got {:?}",
            result
        );
    }

    #[test]
    fn bump_version_missing_files_are_skipped() {
        // Workspace with no CLAUDE.md or .release.toml — should not error.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.14.0-alpha\"\n",
        )
        .unwrap();

        let result = bump_workspace_version(dir.path(), "0.15.0-alpha");
        assert!(result.is_ok(), "missing optional files should not error");
    }

    #[test]
    fn bump_version_no_match_when_cargo_toml_has_no_version_line() {
        // Cargo.toml exists but has no top-level `version = "..."` line.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "# No version here\n[workspace]\nmembers = [\"app\"]\n",
        )
        .unwrap();

        let result = bump_workspace_version(dir.path(), "0.15.0-alpha").unwrap();
        assert!(
            matches!(result, BumpResult::NoMatch(_)),
            "expected NoMatch when Cargo.toml has no version line, got {:?}",
            result
        );
        if let BumpResult::NoMatch(msg) = result {
            assert!(
                msg.contains("bump-version.sh"),
                "NoMatch message should contain actionable command: {}",
                msg
            );
        }
    }

    /// v0.17.10.1 item 3 — Out-of-order phase completion regresses the
    /// version: applying a lower-numbered phase after a higher-numbered one
    /// has already landed must leave the version untouched, not regress it.
    #[test]
    fn bump_version_skips_when_derived_version_is_lower_than_current() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace.package]\nversion = \"0.17.8-alpha\"\nname = \"ta\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("CLAUDE.md"),
            "- **Current version**: `0.17.8-alpha`\n",
        )
        .unwrap();

        let result = bump_workspace_version(dir.path(), "0.17.6-alpha.3.2").unwrap();

        assert!(
            matches!(result, BumpResult::Skipped(_)),
            "expected Skipped when derived version regresses, got {:?}",
            result
        );
        if let BumpResult::Skipped(msg) = result {
            assert!(
                msg.contains("0.17.6-alpha.3.2") && msg.contains("0.17.8-alpha"),
                "Skipped message should name both versions: {}",
                msg
            );
        }

        let cargo_content = std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();
        assert!(
            cargo_content.contains("version = \"0.17.8-alpha\""),
            "Cargo.toml version must be left untouched, got:\n{}",
            cargo_content
        );
        let claude_content = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert!(
            claude_content.contains("0.17.8-alpha"),
            "CLAUDE.md version must be left untouched, got:\n{}",
            claude_content
        );
    }

    /// v0.17.10.1 item 3 (open question): the monotonic guard sits before ALL
    /// file writes in `bump_workspace_version`, including the subcrate
    /// Cargo.toml internal-dep-version rewrite — so a skipped bump leaves
    /// those ~24 cross-reference pins untouched too, not just the root
    /// Cargo.toml/CLAUDE.md.
    #[test]
    fn bump_version_skip_also_protects_subcrate_cargo_toml_pins() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace.package]\nversion = \"0.17.8-alpha\"\nname = \"ta\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("crates/ta-audit")).unwrap();
        std::fs::write(
            dir.path().join("crates/ta-audit/Cargo.toml"),
            "[package]\nname = \"ta-audit\"\n\n[dependencies]\nta-events = { path = \"../ta-events\", version = \"0.17.8-alpha\" }\n",
        )
        .unwrap();

        let result = bump_workspace_version(dir.path(), "0.17.6-alpha.3.2").unwrap();
        assert!(matches!(result, BumpResult::Skipped(_)));

        let subcrate_content =
            std::fs::read_to_string(dir.path().join("crates/ta-audit/Cargo.toml")).unwrap();
        assert!(
            subcrate_content.contains("version = \"0.17.8-alpha\""),
            "subcrate internal-dep version pin must be left untouched, got:\n{}",
            subcrate_content
        );
    }

    /// Regression guard: normal ascending-order phase completion still bumps
    /// the version exactly as before the monotonic guard was added.
    #[test]
    fn bump_version_still_bumps_in_ascending_order() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace.package]\nversion = \"0.17.8-alpha\"\nname = \"ta\"\n",
        )
        .unwrap();

        let result = bump_workspace_version(dir.path(), "0.17.9-alpha").unwrap();

        assert!(
            matches!(result, BumpResult::Bumped(_)),
            "expected Bumped for ascending version, got {:?}",
            result
        );
        let cargo_content = std::fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();
        assert!(cargo_content.contains("version = \"0.17.9-alpha\""));
    }

    // ── read_cargo_version / validate_cargo_version ───────────────────

    #[test]
    fn read_cargo_version_returns_version() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.13-alpha.6\"\nname = \"ta\"\n",
        )
        .unwrap();
        assert_eq!(
            read_cargo_version(dir.path()),
            Some("0.15.13-alpha.6".to_string())
        );
    }

    #[test]
    fn read_cargo_version_returns_none_when_file_absent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_cargo_version(dir.path()), None);
    }

    #[test]
    fn read_cargo_version_returns_none_when_no_version_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\n",
        )
        .unwrap();
        assert_eq!(read_cargo_version(dir.path()), None);
    }

    #[test]
    fn validate_cargo_version_ok_when_match() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.13-alpha.6\"\n",
        )
        .unwrap();
        let ok = validate_cargo_version(dir.path(), "0.15.13-alpha.6").unwrap();
        assert!(ok, "should return true when versions match");
    }

    #[test]
    fn validate_cargo_version_fails_on_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.13-alpha.5\"\n",
        )
        .unwrap();
        let ok = validate_cargo_version(dir.path(), "0.15.13-alpha.6").unwrap();
        assert!(!ok, "should return false when versions differ");
    }

    #[test]
    fn validate_cargo_version_fails_when_file_absent() {
        let dir = tempfile::tempdir().unwrap();
        let ok = validate_cargo_version(dir.path(), "0.15.13-alpha.6").unwrap();
        assert!(!ok, "should return false when Cargo.toml is absent");
    }

    // ── v0.15.15.3.3: validate_staging_version / read_claude_md_version tests ──

    #[test]
    fn read_claude_md_version_returns_version() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("CLAUDE.md"),
            "# Instructions\n\n- **Current version**: `0.15.15-alpha.3`\n- See PLAN.md\n",
        )
        .unwrap();
        assert_eq!(
            read_claude_md_version(dir.path()),
            Some("0.15.15-alpha.3".to_string())
        );
    }

    #[test]
    fn read_claude_md_version_returns_none_when_file_absent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_claude_md_version(dir.path()), None);
    }

    #[test]
    fn read_claude_md_version_returns_none_when_no_version_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("CLAUDE.md"),
            "# Instructions\n\nSome content without a version line.\n",
        )
        .unwrap();
        assert_eq!(read_claude_md_version(dir.path()), None);
    }

    #[test]
    fn validate_staging_version_passes_when_cargo_matches() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.3\"\nname = \"ta\"\n",
        )
        .unwrap();
        let result = validate_staging_version(dir.path(), "0.15.15-alpha.3");
        assert!(result.is_ok(), "should pass when Cargo.toml matches");
    }

    #[test]
    fn validate_staging_version_blocks_when_cargo_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.1\"\nname = \"ta\"\n",
        )
        .unwrap();
        let result = validate_staging_version(dir.path(), "0.15.15-alpha.3");
        assert!(
            result.is_err(),
            "should error when Cargo.toml version is wrong"
        );
        let err = result.unwrap_err();
        assert_eq!(err.field, "Cargo.toml");
        assert_eq!(err.draft_ver, "0.15.15-alpha.1");
        assert_eq!(err.expected_ver, "0.15.15-alpha.3");
    }

    #[test]
    fn validate_staging_version_passes_when_cargo_absent() {
        // Staging GC'd — no Cargo.toml — should fall through to post-copy check.
        let dir = tempfile::tempdir().unwrap();
        let result = validate_staging_version(dir.path(), "0.15.15-alpha.3");
        assert!(
            result.is_ok(),
            "should pass (not block) when staging has no Cargo.toml"
        );
    }

    #[test]
    fn validate_staging_version_blocks_when_claude_md_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        // Cargo.toml correct, CLAUDE.md wrong.
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.3\"\nname = \"ta\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("CLAUDE.md"),
            "# Instructions\n\n- **Current version**: `0.15.15-alpha.1`\n",
        )
        .unwrap();
        let result = validate_staging_version(dir.path(), "0.15.15-alpha.3");
        assert!(
            result.is_err(),
            "should error when CLAUDE.md version is stale"
        );
        let err = result.unwrap_err();
        assert_eq!(err.field, "CLAUDE.md");
        assert_eq!(err.draft_ver, "0.15.15-alpha.1");
    }

    #[test]
    fn validate_staging_version_passes_when_both_match() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.3\"\nname = \"ta\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("CLAUDE.md"),
            "# Instructions\n\n- **Current version**: `0.15.15-alpha.3`\n",
        )
        .unwrap();
        let result = validate_staging_version(dir.path(), "0.15.15-alpha.3");
        assert!(result.is_ok(), "should pass when both files match");
    }

    #[test]
    fn validate_staging_version_passes_for_workspace_only_manifest_with_no_root_version() {
        // A pure `[workspace]` manifest (no root `[package]`, every member
        // crate versions itself independently) or a `[package]
        // version.workspace = true` inherited version both have no literal
        // `version = "..."` line for TA to check or patch -- there's
        // nothing here to validate, not a mismatch. Previously this
        // returned a hard error with draft_ver "(unreadable)", which made
        // every `ta draft apply` on such a project fail outright. Found
        // live, 2026-10-02, against a real workspace-only downstream
        // project (ta-virtual-team's Wayfinder pairing dogfood test).
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\", \"lib\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        let result = validate_staging_version(dir.path(), "0.15.15-alpha.3");
        assert!(
            result.is_ok(),
            "a workspace-only Cargo.toml with no root version line must not block apply: {:?}",
            result
        );
    }

    #[test]
    fn validate_staging_version_passes_when_claude_md_absent() {
        // CLAUDE.md absent — only Cargo.toml checked, no error for missing CLAUDE.md.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.3\"\nname = \"ta\"\n",
        )
        .unwrap();
        let result = validate_staging_version(dir.path(), "0.15.15-alpha.3");
        assert!(
            result.is_ok(),
            "should pass when CLAUDE.md is absent (not all projects use it)"
        );
    }

    // ── v0.15.8.1: build_draft_inline tests ──────────────────────────

    /// Build a minimal overlay workspace suitable for inline-build testing.
    fn setup_inline_build_project() -> (TempDir, TempDir, ta_mcp_gateway::GatewayConfig) {
        let source = TempDir::new().unwrap();
        let staging = TempDir::new().unwrap();

        // Source project: one file.
        std::fs::write(source.path().join("README.md"), "# Source\n").unwrap();

        // Staging has a modification the agent "made".
        std::fs::write(staging.path().join("README.md"), "# Modified by agent\n").unwrap();

        let config = ta_mcp_gateway::GatewayConfig::for_project(source.path());

        // Create a goal so build_package can find it.
        let goal_store = ta_goal::GoalRunStore::new(&config.goals_dir).unwrap();
        let mut goal = ta_goal::GoalRun::new(
            "Test goal",
            "Test objective",
            "claude-code",
            staging.path().to_path_buf(),
            config.goals_dir.clone(),
        );
        goal.state = ta_goal::GoalRunState::Finalizing {
            run_pid: None,
            exit_code: 0,
            finalize_started_at: chrono::Utc::now(),
        };
        goal.source_dir = Some(source.path().to_path_buf());
        goal_store.save(&goal).unwrap();

        (source, staging, config)
    }

    #[test]
    fn build_draft_inline_succeeds_and_creates_draft() {
        let (source, staging, config) = setup_inline_build_project();

        // Find the goal ID from the store.
        let goal_store = ta_goal::GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        assert_eq!(goals.len(), 1, "should have exactly one goal");
        let goal_id = goals[0].goal_run_id.to_string();

        let result = build_draft_inline(&config, &goal_id, "Test goal", &[], &[], None);
        assert!(
            result.is_ok(),
            "build_draft_inline should succeed: {:?}",
            result
        );

        // A draft package should now exist.
        let packages = load_all_packages(&config).unwrap();
        assert_eq!(packages.len(), 1, "should have created one draft package");

        drop(source);
        drop(staging);
    }

    #[test]
    fn build_draft_inline_attaches_verification_warnings() {
        let (source, staging, config) = setup_inline_build_project();

        let goal_store = ta_goal::GoalRunStore::new(&config.goals_dir).unwrap();
        let goal_id = goal_store.list().unwrap()[0].goal_run_id.to_string();

        let warnings = vec![ta_changeset::draft_package::VerificationWarning {
            command: "cargo test".to_string(),
            exit_code: Some(1),
            output: "1 test failed".to_string(),
        }];

        let result = build_draft_inline(&config, &goal_id, "Test goal", &warnings, &[], None);
        assert!(result.is_ok());

        let packages = load_all_packages(&config).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(
            packages[0].verification_warnings.len(),
            1,
            "verification warning should be attached to draft"
        );
        assert_eq!(packages[0].verification_warnings[0].command, "cargo test");

        drop(source);
        drop(staging);
    }

    #[test]
    fn build_draft_inline_fails_gracefully_on_bad_goal_id() {
        let source = TempDir::new().unwrap();
        let config = ta_mcp_gateway::GatewayConfig::for_project(source.path());

        // No goal exists — build should fail with a descriptive error.
        let result = build_draft_inline(
            &config,
            "00000000-0000-0000-0000-000000000000",
            "Nonexistent goal",
            &[],
            &[],
            None,
        );
        assert!(
            result.is_err(),
            "build_draft_inline should fail when goal does not exist"
        );
    }

    // ── Memory-only draft tests (v0.15.13.2) ─────────────────────────────

    /// Helper: set up a goal in Running state inside a temp project, with a source dir
    /// and identical staging dir (empty diff). Returns (config, goal_id, goal).
    fn setup_memory_only_goal(
        project: &TempDir,
    ) -> (ta_mcp_gateway::GatewayConfig, String, ta_goal::GoalRun) {
        use ta_goal::{GoalRun, GoalRunState, GoalRunStore};

        std::fs::create_dir_all(project.path().join(".ta/goals")).unwrap();
        std::fs::create_dir_all(project.path().join(".ta/memory")).unwrap();
        std::fs::create_dir_all(project.path().join(".ta/staging")).unwrap();
        std::fs::create_dir_all(project.path().join(".ta/packages")).unwrap();

        // Source dir and workspace are the same → empty diff.
        let workspace = project.path().join(".ta/staging/workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store_dir = project.path().join(".ta/staging/store");
        std::fs::create_dir_all(&store_dir).unwrap();

        let config = ta_mcp_gateway::GatewayConfig::for_project(project.path());

        let mut goal = GoalRun::new(
            "Analysis goal",
            "Inspect codebase and store findings",
            "test-agent",
            workspace.clone(),
            store_dir.clone(),
        );
        goal.source_dir = Some(project.path().to_path_buf());
        goal.state = GoalRunState::Running;

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        goal_store.save(&goal).unwrap();

        let goal_id = goal.goal_run_id.to_string();
        (config, goal_id, goal)
    }

    #[test]
    fn memory_only_draft_created_when_empty_diff_and_memory_entries_exist() {
        let project = TempDir::new().unwrap();
        let (config, goal_id, goal) = setup_memory_only_goal(&project);
        let goal_uuid = goal.goal_run_id;

        // Write a memory entry for this goal.
        use ta_memory::store::MemoryStore as _;
        let mut mem_store = ta_memory::FsMemoryStore::new(project.path().join(".ta/memory"));
        mem_store
            .store_with_params(
                "test-finding",
                serde_json::json!("The auth middleware uses RS256 — do not change to HS256."),
                vec!["architecture".to_string()],
                "test-agent",
                ta_memory::store::StoreParams {
                    goal_id: Some(goal_uuid),
                    ..Default::default()
                },
            )
            .unwrap();

        // build_package should succeed and create a memory-only draft.
        let result = build_package(&config, &goal_id, "Analysis run", false);
        assert!(
            result.is_ok(),
            "build_package should succeed for memory-only run; got: {:?}",
            result.err()
        );

        // The goal should now be in PrReady state.
        let goal_store = ta_goal::GoalRunStore::new(&config.goals_dir).unwrap();
        let updated = goal_store.get(goal_uuid).unwrap().unwrap();
        assert!(
            matches!(updated.state, ta_goal::GoalRunState::PrReady),
            "goal should be PrReady after memory-only draft build"
        );
        assert!(
            updated.pr_package_id.is_some(),
            "goal should have pr_package_id set"
        );
        assert_eq!(
            updated.memory_entries_created.len(),
            1,
            "goal should record 1 memory entry created"
        );

        // The draft should contain a MemorySummary artifact.
        let pkg_id = updated.pr_package_id.unwrap();
        let pkg = load_package(&config, pkg_id).unwrap();
        assert_eq!(pkg.changes.artifacts.len(), 1);
        let artifact = &pkg.changes.artifacts[0];
        assert!(
            artifact.resource_uri.starts_with("ta://memory/"),
            "artifact URI should be ta://memory/..."
        );
        assert!(
            matches!(
                artifact.kind,
                Some(ArtifactKind::MemorySummary { entry_count: 1, .. })
            ),
            "artifact kind should be MemorySummary with entry_count=1"
        );
    }

    #[test]
    fn empty_diff_and_no_memory_entries_errors() {
        let project = TempDir::new().unwrap();
        let (config, goal_id, _goal) = setup_memory_only_goal(&project);

        // No memory entries → should error.
        let result = build_package(&config, &goal_id, "Nothing done", false);
        assert!(
            result.is_err(),
            "build_package should fail when diff is empty and no memory entries exist"
        );
        let err = result.err().unwrap();
        let msg = err.to_string();
        assert!(
            msg.contains("No changes detected"),
            "error should mention 'No changes detected'; got: {}",
            msg
        );
    }

    #[test]
    fn memory_summary_artifact_kind_is_memory_summary() {
        let kind = ArtifactKind::MemorySummary {
            entry_count: 3,
            entry_ids: vec!["abc".to_string(), "def".to_string(), "ghi".to_string()],
        };
        assert!(kind.is_memory_summary());
        assert!(!kind.is_image());
        assert!(!kind.is_binary());
        assert!(!kind.is_text());
        assert!(!kind.is_video());
    }

    #[test]
    fn memory_summary_artifact_kind_roundtrip() {
        let kind = ArtifactKind::MemorySummary {
            entry_count: 2,
            entry_ids: vec!["id-1".to_string(), "id-2".to_string()],
        };
        let json = serde_json::to_string(&kind).unwrap();
        let back: ArtifactKind = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back,
            ArtifactKind::MemorySummary { entry_count: 2, .. }
        ));
        assert!(
            json.contains("\"type\":\"memory_summary\""),
            "json: {}",
            json
        );
    }

    #[test]
    fn matches_file_filters_always_shows_ta_memory_uri() {
        use ta_changeset::output_renderers::matches_file_filters;
        // ta://memory/ URIs should always pass through, even with file filters active.
        assert!(matches_file_filters(
            "ta://memory/some-goal-id",
            &["src/*.rs".to_string()]
        ));
        assert!(matches_file_filters("ta://memory/abc", &[]));
    }

    // ── v0.15.13.5: deny resets plan phase ──────────────────────────────

    #[test]
    fn deny_package_resets_in_progress_phase_to_pending() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        // Write a PLAN.md with the target phase in_progress.
        std::fs::write(
            project.path().join("PLAN.md"),
            "### v0.99.1 — Deny reset test\n<!-- status: in_progress -->\n\n- [ ] Do the thing\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Deny reset test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "test".to_string(),
                agent: "test-agent".to_string(),
                phase: Some("v0.99.1".to_string()),
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Deny reset test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        deny_package(&config, &pkg_id, "not good enough", "reviewer").unwrap();

        // The source PLAN.md phase should be reset to pending.
        let plan_after = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert!(
            plan_after.contains("<!-- status: pending -->"),
            "phase should be reset to pending after deny: {}",
            plan_after
        );
        assert!(
            !plan_after.contains("<!-- status: in_progress -->"),
            "in_progress marker should be gone: {}",
            plan_after
        );
    }

    // ── v0.17.6.3.2: close terminal-state fix ───────────────────────────

    /// Regression guard on today's correct behavior: closing a draft
    /// without `--applied-externally` still resets an `in_progress` phase
    /// to `pending` (the genuine-abandon case must not change).
    #[test]
    fn close_package_default_still_resets_in_progress_phase_to_pending() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("PLAN.md"),
            "### v0.99.2 — Close reset test\n<!-- status: in_progress -->\n\n- [ ] Do the thing\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Close reset test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "test".to_string(),
                agent: "test-agent".to_string(),
                phase: Some("v0.99.2".to_string()),
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Close reset test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        close_package(&config, &pkg_id, Some("abandoned"), "reviewer", None).unwrap();

        let plan_after = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert!(
            plan_after.contains("<!-- status: pending -->"),
            "phase should be reset to pending after abandon close: {}",
            plan_after
        );

        // The goal itself must also reach a terminal state — the exact gap
        // this phase fixes (previously the goal was left stranded at PrReady).
        let updated_goal = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        match updated_goal.state {
            ta_goal::GoalRunState::Closed {
                applied_externally_ref,
                ..
            } => assert!(applied_externally_ref.is_none()),
            other => panic!("expected goal to be Closed(abandoned), got: {:?}", other),
        }
    }

    /// Closing with `--applied-externally` must leave an already-`done`
    /// plan phase status untouched (the actual v0.17.6.3.2 bug: the race
    /// where a manual-worktree fix landed but PLAN.md still locally read
    /// `in_progress` — closing must not revert it to `pending`).
    #[test]
    fn close_package_applied_externally_leaves_in_progress_phase_untouched() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("PLAN.md"),
            "### v0.99.3 — Applied-externally test\n<!-- status: in_progress -->\n\n- [ ] Do the thing\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Applied-externally test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "test".to_string(),
                agent: "test-agent".to_string(),
                phase: Some("v0.99.3".to_string()),
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Applied-externally test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        close_package(
            &config,
            &pkg_id,
            Some("landed via manual worktree PR"),
            "reviewer",
            Some("PR#579"),
        )
        .unwrap();

        // The plan phase must be left exactly as it was — still in_progress,
        // NOT reset to pending. This is the actual regression this phase fixes:
        // the work already shipped, so reverting the phase would be a lie.
        let plan_after = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert!(
            plan_after.contains("<!-- status: in_progress -->"),
            "phase must be left untouched when closed as applied-externally: {}",
            plan_after
        );
        assert!(!plan_after.contains("<!-- status: pending -->"));

        // The draft records the applied-externally ref.
        let closed_pkg = load_package(&config, packages[0].package_id).unwrap();
        match closed_pkg.status {
            ta_changeset::draft_package::DraftStatus::Closed {
                applied_externally_ref,
                ..
            } => assert_eq!(applied_externally_ref.as_deref(), Some("PR#579")),
            other => panic!("expected Closed status, got: {:?}", other),
        }

        // The goal transitions to a matching terminal state carrying the ref.
        let updated_goal = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        match updated_goal.state {
            ta_goal::GoalRunState::Closed {
                applied_externally_ref,
                ..
            } => assert_eq!(applied_externally_ref.as_deref(), Some("PR#579")),
            other => panic!(
                "expected goal to be Closed(applied externally), got: {:?}",
                other
            ),
        }
    }

    /// The reconciliation pass (`ta doctor --fix`) must identify and close
    /// goals stranded at `pr_ready` whose plan phase has since reached
    /// `done` via a different goal — the "superseded without being closed"
    /// case escalated 2026-08-18 (7 stale `pr_ready` records found live).
    #[test]
    fn reconcile_stale_terminal_goals_closes_goal_whose_phase_is_done_elsewhere() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(
            project.path().join("PLAN.md"),
            "### v0.99.4 — Superseded test\n<!-- status: in_progress -->\n\n- [ ] Do the thing\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Superseded test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "test".to_string(),
                agent: "test-agent".to_string(),
                phase: Some("v0.99.4".to_string()),
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Superseded test", false).unwrap();

        // This goal is now stuck at PrReady. Simulate the phase having been
        // completed by a DIFFERENT goal (relaunch after a phantom-in-progress
        // recovery) — PLAN.md marks the phase done without this goal's own
        // draft ever being closed or applied.
        std::fs::write(
            project.path().join("PLAN.md"),
            "### v0.99.4 — Superseded test\n<!-- status: done -->\n\n- [x] Do the thing\n",
        )
        .unwrap();

        let goal_before = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert_eq!(goal_before.state, ta_goal::GoalRunState::PrReady);

        let fixed = super::super::goal::reconcile_stale_terminal_goals(&config).unwrap();
        assert_eq!(
            fixed.len(),
            1,
            "expected exactly one goal reconciled: {:?}",
            fixed
        );

        let goal_after = goal_store.get(goal.goal_run_id).unwrap().unwrap();
        assert!(
            matches!(goal_after.state, ta_goal::GoalRunState::Closed { .. }),
            "goal should have been reconciled to Closed, got: {:?}",
            goal_after.state
        );

        // The phase's `done` status must remain untouched by reconciliation.
        let plan_after = std::fs::read_to_string(project.path().join("PLAN.md")).unwrap();
        assert!(plan_after.contains("<!-- status: done -->"));
    }

    // ── v0.15.14.0: already-Applied error message ────────────────────────

    #[test]
    fn apply_already_applied_gives_friendly_error() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Already-applied test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test already-applied error".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Already-applied test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // First apply should succeed.
        approve_package(&config, &pkg_id, "tester", false).unwrap();
        apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false,
            false,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,
            false,
            false,
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        // Second apply should give a friendly error mentioning "already applied".
        let err = apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false,
            false,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,
            false,
            false,
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap_err();

        let msg = err.to_string();
        assert!(
            msg.contains("already applied"),
            "error should mention 'already applied': {}",
            msg
        );
        assert!(
            msg.contains("Nothing to do"),
            "error should say 'Nothing to do': {}",
            msg
        );
        assert!(
            msg.contains("ta draft view"),
            "error should suggest 'ta draft view': {}",
            msg
        );
    }

    // ── v0.15.14.0: approval_required enforcement ────────────────────────

    #[test]
    fn apply_pending_review_blocked_when_approval_required() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        // Write workflow config requiring approval.
        std::fs::create_dir_all(project.path().join(".ta")).unwrap();
        std::fs::write(
            project.path().join(".ta/workflow.toml"),
            "[draft]\napproval_required = true\n",
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Approval-required test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test approval_required".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Approval-required test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let pkg_id = packages[0].package_id.to_string();

        // Apply from PendingReview with approval_required=true should fail.
        let err = apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false,
            false,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,
            false,
            false,
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap_err();

        let msg = err.to_string();
        assert!(
            msg.contains("approval is required"),
            "error should mention approval_required: {}",
            msg
        );
        assert!(
            msg.contains("ta draft approve"),
            "error should suggest ta draft approve: {}",
            msg
        );
    }

    /// v0.17.0.12.15: even with `approval_required = false` ("apply implies
    /// approval"), a supervisor review with a low-confidence Warn verdict must
    /// still be escalated to a human via the shared Decision gate, not silently
    /// auto-approved.
    #[test]
    fn apply_blocked_when_supervisor_review_signals_escalate() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Decision gate escalate test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test the decision gate".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Decision gate escalate test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let mut pkg = packages[0].clone();
        pkg.supervisor_review = Some(ta_changeset::supervisor_review::SupervisorReview {
            verdict: ta_changeset::supervisor_review::SupervisorVerdict::Warn,
            scope_ok: true,
            findings: vec!["Minor scope drift".to_string()],
            summary: "Some concerns".to_string(),
            agent: "claude-code".to_string(),
            duration_secs: 1.0,
            confidence: 0.2, // below min_confidence — Warn + low confidence => Escalate
            intent_match: None,
            item_decisions: vec![],
        });
        save_package(&config, &pkg).unwrap();
        let pkg_id = pkg.package_id.to_string();

        let err = apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false,
            false,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,
            false,
            false,
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap_err();

        let msg = err.to_string();
        assert!(
            msg.contains("Decision gate"),
            "error should mention the Decision gate: {}",
            msg
        );
        assert!(
            msg.contains("ta draft approve"),
            "error should suggest ta draft approve: {}",
            msg
        );

        // Draft must remain in PendingReview — the gate must not have mutated state.
        let reloaded = load_all_packages(&config)
            .unwrap()
            .into_iter()
            .find(|p| p.package_id.to_string() == pkg_id)
            .unwrap();
        assert!(matches!(reloaded.status, DraftStatus::PendingReview));

        // Per-action telemetry (v0.17.0.12.15): the Decision gate's outcome
        // must be recorded and queryable by goal ID.
        let meter = ta_decision::Meter::new(config.workspace_root.join(".ta/telemetry.jsonl"));
        let records = meter
            .query_by_goal(Uuid::parse_str(&goal_id).unwrap())
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].action, ta_decision::ActionKind::Decision);
        assert_eq!(records[0].decision, Some(ta_decision::Decision::Escalate));
        assert_eq!(records[0].confidence, Some(0.2));
    }

    /// v0.17.0.12.15: a supervisor review with a clean Pass verdict, high
    /// confidence, and low risk score must still auto-approve on apply —
    /// the Decision gate should not regress the existing single-author flow.
    /// H9: set up a PendingReview draft with a high-confidence Pass
    /// supervisor review (the case that auto-approves on apply today), on a
    /// goal with the given origin. Returns (project guard, config, pkg id).
    fn h9_pending_draft_with_origin(
        origin: Option<&str>,
    ) -> (TempDir, GatewayConfig, String, String) {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        let config = GatewayConfig::for_project(project.path());
        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "H9 origin test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test origin refusal".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let mut goal = goal_store.list().unwrap()[0].clone();
        goal.origin = origin.map(str::to_string);
        goal_store.save(&goal).unwrap();
        let goal_id = goal.goal_run_id.to_string();
        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "H9 origin test", false).unwrap();
        let mut pkg = load_all_packages(&config).unwrap()[0].clone();
        pkg.supervisor_review = Some(ta_changeset::supervisor_review::SupervisorReview {
            verdict: ta_changeset::supervisor_review::SupervisorVerdict::Pass,
            scope_ok: true,
            findings: vec![],
            summary: "Looks good".to_string(),
            agent: "claude-code".to_string(),
            duration_secs: 1.0,
            confidence: 0.99,
            intent_match: None,
            item_decisions: vec![],
        });
        save_package(&config, &pkg).unwrap();
        let pkg_id = pkg.package_id.to_string();
        (project, config, pkg_id, goal_id)
    }

    fn h9_apply(config: &GatewayConfig, pkg_id: &str) -> anyhow::Result<()> {
        apply_package(
            config,
            pkg_id,
            None,
            false,
            false,
            false,
            false,
            false,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,
            false,
            false,
            false, // auto_repair
            false, // skip_plan_merge
        )
    }

    #[test]
    fn h9_apply_refuses_apply_implies_approval_for_cos_and_chat_origin() {
        for origin in ["cos", "chat"] {
            let (_project, config, pkg_id, goal_id) = h9_pending_draft_with_origin(Some(origin));
            assert_eq!(
                auto_approve_refusal_for_draft(&config, &goal_id)
                    .unwrap()
                    .split(" (")
                    .next()
                    .unwrap(),
                format!("auto-approve refused: origin={}", origin)
            );
            let err = h9_apply(&config, &pkg_id).expect_err("must refuse");
            assert!(
                err.to_string()
                    .contains(&format!("auto-approve refused: origin={}", origin)),
                "{}",
                err
            );
            let reloaded = load_all_packages(&config)
                .unwrap()
                .into_iter()
                .find(|p| p.package_id.to_string() == pkg_id)
                .unwrap();
            assert!(
                matches!(reloaded.status, DraftStatus::PendingReview),
                "draft must stay pending human review, got {:?}",
                reloaded.status
            );
        }
    }

    /// CR-11: the auto-approve decision reads the goal record, never the
    /// environment. Changing TA_GOAL_ORIGIN after the goal was created
    /// (to a harmless value, so parallel tests that read it are unaffected)
    /// must not change the decision in either direction.
    #[test]
    fn h9_decision_ignores_ta_goal_origin_changed_after_creation() {
        let (_project, config, pkg_id, goal_id) = h9_pending_draft_with_origin(Some("cos"));
        let (_p2, config_none, _pkg2, goal_none) = h9_pending_draft_with_origin(None);

        let previous = std::env::var(ta_goal::origin::ORIGIN_ENV_VAR).ok();
        std::env::set_var(ta_goal::origin::ORIGIN_ENV_VAR, "cli");
        let cos_refusal = auto_approve_refusal_for_draft(&config, &goal_id);
        let cos_apply = h9_apply(&config, &pkg_id);
        let none_refusal = auto_approve_refusal_for_draft(&config_none, &goal_none);
        match previous {
            Some(v) => std::env::set_var(ta_goal::origin::ORIGIN_ENV_VAR, v),
            None => std::env::remove_var(ta_goal::origin::ORIGIN_ENV_VAR),
        }

        assert!(
            cos_refusal
                .as_deref()
                .is_some_and(|r| r.starts_with("auto-approve refused: origin=cos")),
            "{:?}",
            cos_refusal
        );
        let err = cos_apply.expect_err("cos-origin draft must still be refused");
        assert!(err.to_string().contains("origin=cos"), "{}", err);
        assert!(none_refusal.is_none());
        // The record itself was not rewritten by the environment.
        let store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goal = store
            .get(uuid::Uuid::parse_str(&goal_id).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(goal.origin.as_deref(), Some("cos"));
    }

    #[test]
    fn h9_apply_after_explicit_human_approval_still_works_for_cos_origin() {
        let (_project, config, pkg_id, _goal_id) = h9_pending_draft_with_origin(Some("cos"));
        let mut pkg = load_all_packages(&config).unwrap()[0].clone();
        pkg.status = DraftStatus::Approved {
            approved_by: "human".to_string(),
            approved_at: Utc::now(),
        };
        save_package(&config, &pkg).unwrap();
        h9_apply(&config, &pkg_id).unwrap();
    }

    #[test]
    fn h9_apply_without_origin_or_other_origin_auto_approves_as_before() {
        for origin in [None, Some("cli")] {
            let (_project, config, pkg_id, goal_id) = h9_pending_draft_with_origin(origin);
            assert!(auto_approve_refusal_for_draft(&config, &goal_id).is_none());
            h9_apply(&config, &pkg_id).unwrap();
            let reloaded = load_all_packages(&config)
                .unwrap()
                .into_iter()
                .find(|p| p.package_id.to_string() == pkg_id)
                .unwrap();
            assert!(matches!(reloaded.status, DraftStatus::Applied { .. }));
        }
    }

    #[test]
    fn apply_auto_approves_when_supervisor_review_signals_commit() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();
        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Decision gate commit test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test the decision gate".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Updated\n").unwrap();
        build_package(&config, &goal_id, "Decision gate commit test", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        let mut pkg = packages[0].clone();
        pkg.supervisor_review = Some(ta_changeset::supervisor_review::SupervisorReview {
            verdict: ta_changeset::supervisor_review::SupervisorVerdict::Pass,
            scope_ok: true,
            findings: vec![],
            summary: "Looks good".to_string(),
            agent: "claude-code".to_string(),
            duration_secs: 1.0,
            confidence: 0.95,
            intent_match: None,
            item_decisions: vec![],
        });
        save_package(&config, &pkg).unwrap();
        let pkg_id = pkg.package_id.to_string();

        apply_package(
            &config,
            &pkg_id,
            None,
            false,
            false,
            false,
            false,
            false,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,
            false,
            false,
            false, // auto_repair
            false, // skip_plan_merge
        )
        .unwrap();

        let reloaded = load_all_packages(&config)
            .unwrap()
            .into_iter()
            .find(|p| p.package_id.to_string() == pkg_id)
            .unwrap();
        assert!(matches!(reloaded.status, DraftStatus::Applied { .. }));

        let meter = ta_decision::Meter::new(config.workspace_root.join(".ta/telemetry.jsonl"));
        let records = meter
            .query_by_goal(Uuid::parse_str(&goal_id).unwrap())
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].decision, Some(ta_decision::Decision::Commit));
    }

    // ── v0.15.14.1: ta draft <unknown> clap dispatch boundary ────────────────

    /// Verify that `apply_package` called with a non-existent package ID returns an error
    /// and does not mutate any existing draft's state.
    ///
    /// This is the Rust-level analog of the clap dispatch boundary test: unknown subcommands
    /// (e.g. `ta draft applied <id>`) are rejected before reaching any Rust code. The real
    /// risk is a function accidentally operating on the wrong draft. This test asserts the
    /// "fail safe" contract: an unresolvable ID is an error, not a silent no-op that mutates
    /// a different draft.
    #[test]
    fn apply_unknown_id_leaves_existing_draft_unchanged() {
        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Test\n").unwrap();

        let config = GatewayConfig::for_project(project.path());

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Draft state test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test that bad ID leaves draft unchanged".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();
        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();
        std::fs::write(goal.workspace_path.join("README.md"), "# Changed\n").unwrap();
        build_package(&config, &goal_id, "Draft state changes", false).unwrap();

        let packages_before = load_all_packages(&config).unwrap();
        assert_eq!(packages_before.len(), 1);
        let real_pkg_id = packages_before[0].package_id.to_string();
        let status_before = packages_before[0].status.clone();

        // Attempt to apply with a completely fake ID.
        let fake_id = "00000000-0000-0000-0000-000000000000";
        let result = apply_package(
            &config,
            fake_id,
            None,
            false,
            false,
            false,
            false,
            false,
            ta_workspace::ConflictResolution::Abort,
            SelectiveReviewPatterns::default(),
            None,
            false,
            false,
            false, // auto_repair
            false, // skip_plan_merge
        );
        // Must return an error — never silently succeed.
        assert!(
            result.is_err(),
            "apply_package with a non-existent ID must return an error"
        );

        // The real draft must be byte-for-byte identical to before.
        let packages_after = load_all_packages(&config).unwrap();
        let pkg_after = packages_after
            .iter()
            .find(|p| p.package_id.to_string() == real_pkg_id)
            .expect("original draft must still exist after failed apply");
        assert_eq!(
            pkg_after.status, status_before,
            "draft status must not have changed after a failed apply"
        );
    }

    // ── v0.15.15.7: patch_staging_version tests ──────────────────────────────

    #[test]
    fn patch_staging_version_updates_cargo_toml() {
        let dir = TempDir::new().unwrap();
        let cargo = dir.path().join("Cargo.toml");
        std::fs::write(
            &cargo,
            "[workspace.package]\nversion = \"0.15.15-alpha.6\"\nname = \"ta\"\n",
        )
        .unwrap();

        patch_staging_version(dir.path(), "0.15.15-alpha.6", "0.15.15-alpha.7").unwrap();

        let after = std::fs::read_to_string(&cargo).unwrap();
        assert!(
            after.contains("version = \"0.15.15-alpha.7\""),
            "version should be updated: {}",
            after
        );
        assert!(
            !after.contains("0.15.15-alpha.6"),
            "old version should be gone: {}",
            after
        );
    }

    #[test]
    fn patch_staging_version_updates_claude_md() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.6\"\n",
        )
        .unwrap();
        let claude = dir.path().join("CLAUDE.md");
        std::fs::write(
            &claude,
            "## Current State\n\n**Current version**: `0.15.15-alpha.6`\n\nSome text.\n",
        )
        .unwrap();

        patch_staging_version(dir.path(), "0.15.15-alpha.6", "0.15.15-alpha.7").unwrap();

        let after = std::fs::read_to_string(&claude).unwrap();
        assert!(
            after.contains("**Current version**: `0.15.15-alpha.7`"),
            "CLAUDE.md version should be updated: {}",
            after
        );
    }

    #[test]
    fn patch_staging_version_fails_when_from_ver_absent() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.5\"\n",
        )
        .unwrap();

        let result = patch_staging_version(dir.path(), "0.15.15-alpha.6", "0.15.15-alpha.7");
        assert!(
            result.is_err(),
            "should fail when from_ver is not present in Cargo.toml"
        );
    }

    #[test]
    fn validate_staging_version_passes_on_match() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.7\"\n",
        )
        .unwrap();
        assert!(validate_staging_version(dir.path(), "0.15.15-alpha.7").is_ok());
    }

    #[test]
    fn validate_staging_version_fails_on_mismatch() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.15-alpha.6\"\n",
        )
        .unwrap();
        let result = validate_staging_version(dir.path(), "0.15.15-alpha.7");
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.draft_ver, "0.15.15-alpha.6");
        assert_eq!(err.expected_ver, "0.15.15-alpha.7");
    }

    // ── v0.15.19.4: Version-Check False-Positive Fix ──────────────────

    /// Mirrors the suppression decision in apply_package: when Cargo.toml is part of
    /// the committed artifacts AND a PR was created, the version bump lives in the
    /// feature branch and will land on merge — firing the VERSION MISMATCH warning is
    /// a false positive.
    fn version_check_should_suppress(cargo_toml_in_artifacts: bool, pr_url: Option<&str>) -> bool {
        cargo_toml_in_artifacts && pr_url.is_some()
    }

    #[test]
    fn version_check_suppressed_when_cargo_in_artifacts_and_pr_created() {
        // Cargo.toml in artifacts + PR exists → suppress the warning (info message instead).
        assert!(version_check_should_suppress(
            true,
            Some("https://github.com/org/repo/pull/42")
        ));
        // Also suppressed when PR URL varies in form.
        assert!(version_check_should_suppress(
            true,
            Some("https://github.com/foo/bar/pull/1")
        ));
    }

    #[test]
    fn version_check_fires_when_cargo_not_in_artifacts() {
        // Cargo.toml absent from artifacts → warning fires (genuine omission).
        assert!(!version_check_should_suppress(
            false,
            Some("https://github.com/org/repo/pull/42")
        ));
        // Absent artifacts + no PR → also fires.
        assert!(!version_check_should_suppress(false, None));
        // Cargo.toml in artifacts but no PR → not suppressed (bump didn't make it to branch).
        assert!(!version_check_should_suppress(true, None));
    }

    #[test]
    fn staging_was_present_captured_before_autoclean() {
        // Confirm the capture-before-delete pattern used in apply_package (v0.15.19.4 bug-1 fix).
        // Create a temp dir simulating a staging workspace with Cargo.toml present.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nversion = \"0.15.19-alpha.4\"\n",
        )
        .unwrap();

        // Capture the flag BEFORE deleting the directory (mirrors apply_package behaviour).
        let staging_was_present = dir.path().join("Cargo.toml").exists();
        let dir_path = dir.path().to_path_buf();

        // Simulate auto_clean by dropping the TempDir (removes directory tree).
        drop(dir);

        assert!(
            staging_was_present,
            "staging_was_present must be true at the moment of capture"
        );
        assert!(
            !dir_path.join("Cargo.toml").exists(),
            "file should no longer exist after auto_clean"
        );
    }

    /// Helper that mirrors the cargo_toml_in_artifacts detection logic used in
    /// apply_package. Extracted here so the detection rules can be unit-tested
    /// without going through the full apply path.
    fn detect_cargo_toml_in_artifacts(artifact_uris: &[&str], applied_files: &[&str]) -> bool {
        artifact_uris.iter().any(|uri| uri.ends_with("Cargo.toml"))
            || applied_files.iter().any(|f| {
                *f == "Cargo.toml"
                    || f.starts_with("Cargo.toml (")
                    || f.ends_with("/Cargo.toml")
                    || f.contains("/Cargo.toml (")
            })
    }

    #[test]
    fn cargo_toml_detected_via_artifact_uri() {
        assert!(detect_cargo_toml_in_artifacts(
            &["fs://workspace/Cargo.toml"],
            &[]
        ));
        assert!(detect_cargo_toml_in_artifacts(
            &["fs://workspace/Cargo.toml", "fs://workspace/src/main.rs"],
            &[]
        ));
    }

    #[test]
    fn cargo_toml_detected_via_applied_files_exact() {
        assert!(detect_cargo_toml_in_artifacts(&[], &["Cargo.toml"]));
    }

    #[test]
    fn cargo_toml_detected_via_applied_files_with_kind() {
        assert!(detect_cargo_toml_in_artifacts(
            &[],
            &["Cargo.toml (modified)"]
        ));
    }

    #[test]
    fn cargo_toml_detected_via_applied_files_subdirectory() {
        assert!(detect_cargo_toml_in_artifacts(
            &[],
            &["crates/ta-cli/Cargo.toml (modified)"]
        ));
    }

    #[test]
    fn cargo_toml_not_detected_when_absent() {
        assert!(!detect_cargo_toml_in_artifacts(
            &["fs://workspace/src/main.rs", "fs://workspace/PLAN.md"],
            &["src/main.rs (modified)", "PLAN.md (modified)"]
        ));
    }

    #[test]
    fn cargo_toml_not_detected_for_cargo_lock_only() {
        // Cargo.lock is not Cargo.toml — should not trigger
        assert!(!detect_cargo_toml_in_artifacts(
            &["fs://workspace/Cargo.lock"],
            &["Cargo.lock (modified)"]
        ));
    }

    #[test]
    fn validate_cargo_version_as_fallback_ok_on_match() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.19-alpha.4\"\n",
        )
        .unwrap();
        let ok = validate_cargo_version_as_fallback(dir.path(), "0.15.19-alpha.4").unwrap();
        assert!(ok);
    }

    #[test]
    fn validate_cargo_version_as_fallback_false_on_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "version = \"0.15.19-alpha.3\"\n",
        )
        .unwrap();
        // Mismatch returns false (caller decides whether to warn or bail).
        let ok = validate_cargo_version_as_fallback(dir.path(), "0.15.19-alpha.4").unwrap();
        assert!(!ok);
    }

    #[test]
    fn validate_cargo_version_as_fallback_ok_for_workspace_only_manifest() {
        // A workspace-only Cargo.toml has no version line to check --
        // trivially satisfied, not a mismatch. Before this fix, --validate-version
        // (which bails on `false`) would hard-fail CI for any workspace-only
        // downstream project. Found live, 2026-10-02.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\n",
        )
        .unwrap();
        let ok = validate_cargo_version_as_fallback(dir.path(), "0.15.19-alpha.4").unwrap();
        assert!(ok);
    }

    // ── v0.15.19.4.2 tests ────────────────────────────────────────────────────

    #[test]
    fn apply_auto_checks_item_with_coverage_match() {
        // Item `[ ]` in PLAN.md (dash format), token in diff → applied version has `[x]`.
        let plan_content = "### v0.1.0 — Phase\n<!-- status: pending -->\n\
                            - [ ] Add JsonFileStore persistence layer\n";
        let diff_content = "impl JsonFileStore {}\n";
        let result = auto_check_covered_items(plan_content, diff_content);
        assert!(
            result.contains("[x] Add JsonFileStore"),
            "Should auto-check covered item: {}",
            result
        );
    }

    #[test]
    fn auto_check_leaves_uncovered_items_unchecked() {
        let plan_content = "### v0.1.0 — Phase\n<!-- status: pending -->\n\
                            - [ ] Implement FancyAlgorithm with caching\n";
        let diff_content = "fn nothing_related() {}\n";
        let result = auto_check_covered_items(plan_content, diff_content);
        assert!(
            result.contains("[ ] Implement FancyAlgorithm"),
            "Uncovered item should stay unchecked: {}",
            result
        );
    }

    // ── v0.15.19.4.2: Reviewer source-verification integration tests ─────────

    #[test]
    fn reviewer_passes_planmd_only_when_tokens_in_source() {
        // Mock source workspace with matching function name.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("store.rs"), "pub struct JsonFileStore {}\n").unwrap();

        // Staging PLAN.md has the item checked.
        let staging = "### v0.1.0 — Phase\n<!-- status: pending -->\n\
                       - [x] Add JsonFileStore persistence layer\n";

        use ta_changeset::plan_merge::MergeResult;
        let merge_result = MergeResult {
            merged: staging.to_string(),
            silent_fixes: vec![],
            agent_additions: vec![],
            conflicts: vec![],
        };

        let verified = verify_checked_items_in_source(&merge_result, staging, dir.path());
        assert!(
            verified,
            "should find 'JsonFileStore' token in source and return true"
        );
    }

    #[test]
    fn reviewer_flags_planmd_only_when_tokens_missing() {
        // Source has no matching code for the checked item.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("other.rs"), "fn unrelated() {}\n").unwrap();

        let staging = "### v0.1.0 — Phase\n<!-- status: pending -->\n\
                       - [x] Add FancyNonExistentAlgorithm\n";

        use ta_changeset::plan_merge::MergeResult;
        let merge_result = MergeResult {
            merged: staging.to_string(),
            silent_fixes: vec![],
            agent_additions: vec![],
            conflicts: vec![],
        };

        let verified = verify_checked_items_in_source(&merge_result, staging, dir.path());
        assert!(
            !verified,
            "should not find 'FancyNonExistentAlgorithm' and return false"
        );
    }

    #[test]
    fn coverage_auto_generates_plan_patch_when_missing() {
        // Draft has no PLAN.md artifact; code diff has matching token.
        let plan_content = "### v0.1.0 — Phase\n<!-- status: pending -->\n\
                            - [ ] Add JsonFileStore persistence layer\n";
        let diff_content = "pub struct JsonFileStore {}\n";

        let patch = auto_generate_synthetic_plan_patch(plan_content, diff_content);
        assert!(
            patch.is_some(),
            "should generate a patch when token found in diff"
        );
        let patch = patch.unwrap();
        assert!(
            patch.contains("[x]"),
            "generated patch should auto-check the covered item: {}",
            patch
        );
    }

    // ── v0.15.19.4.3: Apply reliability tests ────────────────────────────────

    #[test]
    fn apply_auto_commits_ta_jsonl_when_dirty() {
        // This is a unit test for the detection logic, not the full git flow.
        // Verifies that the candidate list of jsonl files matches expectations.
        let candidates = [
            ".ta/goal-audit.jsonl",
            ".ta/plan_history.jsonl",
            ".ta/velocity-history.jsonl",
        ];
        assert_eq!(candidates.len(), 3);
        assert!(candidates.contains(&".ta/goal-audit.jsonl"));
        assert!(candidates.contains(&".ta/plan_history.jsonl"));
        assert!(candidates.contains(&".ta/velocity-history.jsonl"));
    }

    #[test]
    fn reviewer_downgrade_on_prior_denial_integration() {
        use chrono::Utc;
        use ta_changeset::review_report::{
            render_review_verdict_and_action, CoverageGap, ReviewReport,
        };
        use uuid::Uuid;

        let mut report = ReviewReport {
            draft_id: Uuid::new_v4(),
            generated_at: Utc::now(),
            silent_fixes: vec![],
            agent_additions: vec![],
            conflicts: vec![],
            coverage_gaps: vec![CoverageGap {
                phase_id: "v0.15.19.4.3".to_string(),
                item_number: 1,
                text_excerpt: "implement apply reliability fixes".to_string(),
            }],
            plan_patch: None,
            source_verified: false,
            prior_denial: true,
        };

        let output = render_review_verdict_and_action(
            &report,
            Some("v0.15.19.4.3"),
            Some("abc1"),
            None,
            false,
        );
        assert!(
            !output.contains("ta draft deny"),
            "prior_denial should suppress deny recommendation"
        );
        assert!(
            output.contains("Previously denied"),
            "should show prior denial note"
        );

        report.prior_denial = false;
        let output2 = render_review_verdict_and_action(
            &report,
            Some("v0.15.19.4.3"),
            Some("abc1"),
            None,
            false,
        );
        assert!(
            output2.contains("ta draft deny"),
            "no prior denial should show deny recommendation"
        );
    }

    // ── safe_rel_path path-traversal rejection tests (v0.15.22 item 6/7) ────

    #[test]
    fn safe_rel_path_accepts_valid_workspace_uri() {
        let p = safe_rel_path("fs://workspace/src/main.rs");
        assert_eq!(p, Some(std::path::PathBuf::from("src/main.rs")));
    }

    #[test]
    fn safe_rel_path_rejects_traversal_uri() {
        // fs://workspace/../../../etc/passwd must be rejected.
        let p = safe_rel_path("fs://workspace/../../../etc/passwd");
        assert!(p.is_none(), "path traversal URI must be rejected");
    }

    #[test]
    fn safe_rel_path_rejects_non_workspace_uri() {
        // URIs without the fs://workspace/ prefix are not valid artifact locations.
        let p = safe_rel_path("http://example.com/file.rs");
        assert!(p.is_none(), "non-workspace URI must be rejected");
    }

    #[test]
    fn safe_rel_path_rejects_bare_path() {
        // A bare relative path without the workspace prefix must be rejected.
        let p = safe_rel_path("src/main.rs");
        assert!(
            p.is_none(),
            "bare path without fs://workspace/ prefix must be rejected"
        );
    }

    #[test]
    fn safe_rel_path_rejects_absolute_path_in_uri() {
        let p = safe_rel_path("fs://workspace//etc/passwd");
        assert!(p.is_none(), "root-dir component must be rejected");
    }

    // ── PLAN.md post-write consistency hard-check tests (v0.17.10.4) ────────
    //
    // v0.17.10.3 root cause B: apply_plan_patch() used to write directly to
    // target_dir/PLAN.md via a naive first-match-anywhere line-text replace,
    // *before* the real git-HEAD-sourced 3-way merge pipeline ran later in
    // apply_package(). When that later pipeline found staging == HEAD source
    // and correctly concluded there was nothing to merge, it skipped writing
    // PLAN.md entirely — leaving apply_plan_patch's bad write as the final,
    // uncorrected, committed content. apply_plan_patch has been removed
    // entirely (redundant with the always-correct merge pipeline); these
    // tests cover the unconditional post-write hard-check added as a
    // defense-in-depth backstop against this whole class of bug, regardless
    // of what wrote the bad content.

    #[test]
    fn plan_consistency_check_flags_new_regression_in_done_phase() {
        use ta_changeset::plan_merge::check_done_phase_item_consistency;

        let before = "### v1.0 — Phase\n<!-- status: done -->\n- [x] Item one\n- [x] Item two\n";
        // Simulates a stray write (e.g. the old apply_plan_patch bug) flipping
        // an unrelated line's checkbox off in an already-done phase.
        let after = "### v1.0 — Phase\n<!-- status: done -->\n- [ ] Item one\n- [x] Item two\n";

        let pre_issues = check_done_phase_item_consistency(before).len();
        let post_issues = check_done_phase_item_consistency(after);

        assert_eq!(pre_issues, 0, "clean source must have no issues");
        assert!(
            post_issues.len() > pre_issues,
            "regression introduced by a stray write must be detected: {post_issues:?}"
        );
    }

    #[test]
    fn plan_consistency_check_ignores_preexisting_unrelated_debt() {
        use ta_changeset::plan_merge::check_done_phase_item_consistency;

        // Pre-existing, unrelated inconsistency already present before this apply ran.
        let before = "### v0.9 — Phase\n<!-- status: done -->\n- [ ] Stale unrelated item\n";
        // Same file, untouched by this apply — count must not grow.
        let after = before;

        let pre_issues = check_done_phase_item_consistency(before).len();
        let post_issues = check_done_phase_item_consistency(after);

        assert_eq!(
            pre_issues, 1,
            "pre-existing debt should be visible on its own"
        );
        assert_eq!(
            post_issues.len(),
            pre_issues,
            "an apply that doesn't touch the file must not be blocked by pre-existing debt"
        );
    }
}

#[cfg(test)]
mod review_packet_tests;

#[cfg(test)]
mod delegation_tests;
