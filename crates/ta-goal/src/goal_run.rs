// goal_run.rs — GoalRun: the top-level execution lifecycle unit.
//
// A GoalRun ties together everything needed for one unit of agent work:
// - An agent identity and capability manifest
// - A staging workspace for file changes
// - A set of ChangeSets produced by the agent
// - An eventual PR package for human review
//
// The state machine enforces a valid lifecycle:
//   Created → Configured → Running → PrReady → UnderReview
//     → Approved → Applied → Merged → Completed
//   (Applied → Completed also valid, Merged is optional post-apply state)
//   (or Failed from any state)

use std::fmt;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::GoalError;

/// The lifecycle state of a GoalRun.
///
/// In Rust, enums can carry data per variant (like `Failed { reason }`).
/// The `#[serde(tag = "state")]` attribute makes this serialize as
/// `{"state": "running"}` in JSON — clean and readable.
/// The lifecycle state of a GoalRun (v0.17.0.9: `#[non_exhaustive]` added).
///
/// Downstream crates that match on this enum must add a `_` arm. Use
/// `GoalRunState::Custom { tag }` when extending the state machine without
/// forking this crate.
#[non_exhaustive]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GoalRunState {
    /// Just created, not yet configured with manifest/workspace.
    Created,

    /// Manifest issued and workspace allocated — ready for the agent.
    Configured,

    /// Agent is actively working (making tool calls).
    Running,

    /// Agent has built a PR package — awaiting review.
    PrReady,

    /// A reviewer is looking at the PR package.
    UnderReview,

    /// The PR package has been approved.
    Approved { approved_by: String },

    /// Approved changes have been applied to the target.
    Applied,

    /// The goal's draft reached a terminal closed state without being
    /// applied through the normal review flow — either genuinely abandoned,
    /// or the underlying work shipped through an external path (a
    /// hand-merged PR/commit) that TA never applied itself (v0.17.6.3.2).
    ///
    /// `applied_externally_ref` mirrors `DraftStatus::Closed`'s distinction:
    /// `None` means abandoned, `Some(ref)` means the work landed via an
    /// external PR/commit reference. Kept on the goal (not just the draft)
    /// so goal-level views (`ta goal list`, `ta doctor`) don't need to
    /// cross-reference the draft record to know a goal is truly done.
    Closed {
        reason: Option<String>,
        applied_externally_ref: Option<String>,
    },

    /// PR/review was merged and main branch was synced (v0.12.0.1).
    /// The full run→draft→apply→merge→sync loop is complete.
    Merged,

    /// Goal completed successfully.
    Completed,

    /// Agent is mid-run and waiting for human input before continuing.
    AwaitingInput {
        interaction_id: Uuid,
        question_preview: String,
    },

    /// Agent exited cleanly; draft creation is in progress (v0.13.14).
    ///
    /// This state closes the watchdog race: the exit handler atomically
    /// writes `Finalizing` before starting the (slow) draft build, so the
    /// watchdog will not mark the goal `Failed` while the build is ongoing.
    ///
    /// The watchdog skips `Finalizing` goals unless `finalize_timeout_secs`
    /// (default 1800s) is exceeded, at which point it transitions to `Failed`
    /// with a message directing the user to `ta goal recover`.
    ///
    /// `run_pid` is the PID of the `ta run` process performing the draft build.
    /// If the watchdog can confirm this process is still alive, it extends the
    /// deadline indefinitely — the timeout only fires when the process is dead
    /// and the state is still stuck (v0.13.17).
    Finalizing {
        exit_code: i32,
        finalize_started_at: DateTime<Utc>,
        /// PID of the `ta run` process building the draft. Watchdog uses this
        /// to distinguish "still building" from "interrupted and stuck".
        #[serde(default)]
        run_pid: Option<u32>,
    },

    /// Agent wrote `work_complete` checkpoint; draft build has not started yet (v0.14.7.2).
    ///
    /// This state represents "agent finished, draft build pending". It fills the gap
    /// between `Finalizing` (draft build running) and `PrReady` (draft built).
    ///
    /// The watchdog detects `DraftPending` + dead PID as "build not started" and
    /// offers to auto-heal by running `ta draft build`.
    ///
    /// Transition path: `Running` → `DraftPending` (agent exits after `work_complete`)
    ///   → `PrReady` (after `ta draft build`).
    DraftPending {
        /// When the agent indicated work was complete.
        pending_since: DateTime<Utc>,
        /// Exit code of the agent process (0 = clean exit).
        exit_code: i32,
    },

    /// Goal failed at some point.
    Failed { reason: String },

    /// Extension state for plugins and external state machines (v0.17.0.9).
    ///
    /// Use this to attach arbitrary string tags without forking `ta-goal`.
    /// Example: `GoalRunState::Custom { tag: "waiting_for_ci".into() }`.
    ///
    /// Note: this must be a struct-like variant (named field), not a bare
    /// newtype (`Custom(String)`) — `#[serde(tag = "state")]` internal
    /// tagging cannot serialize a newtype variant wrapping a primitive like
    /// `String` (serde requires the payload to serialize as a map so the
    /// tag field can be merged in). A bare `Custom(String)` compiles fine
    /// but fails at serialization time with "cannot serialize tagged
    /// newtype variant ... containing a string" the first time it's
    /// actually persisted (v0.17.0.12.7 discovered this when adding the
    /// first real `Custom` usage — `conflict_resolution`).
    Custom { tag: String },
}

impl fmt::Display for GoalRunState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GoalRunState::Created => write!(f, "created"),
            GoalRunState::Configured => write!(f, "configured"),
            GoalRunState::Running => write!(f, "running"),
            GoalRunState::PrReady => write!(f, "pr_ready"),
            GoalRunState::UnderReview => write!(f, "under_review"),
            GoalRunState::Approved { .. } => write!(f, "approved"),
            GoalRunState::Applied => write!(f, "applied"),
            // Deliberately a single short form regardless of
            // `applied_externally_ref` — this string is used for
            // machine-comparable state matching (`ta goal purge --state
            // closed`, `GoalRunStore::list_by_state`), not just display.
            // The abandoned-vs-applied-externally distinction is surfaced
            // separately (e.g. `ta goal diagnose`), mirroring how
            // `DraftStatus::Closed`'s Display is also a fixed "closed".
            GoalRunState::Closed { .. } => write!(f, "closed"),
            GoalRunState::Merged => write!(f, "merged"),
            GoalRunState::Completed => write!(f, "completed"),
            GoalRunState::AwaitingInput { .. } => write!(f, "awaiting_input"),
            GoalRunState::Finalizing { .. } => write!(f, "finalizing"),
            GoalRunState::DraftPending { .. } => write!(f, "draft_pending"),
            GoalRunState::Failed { .. } => write!(f, "failed"),
            GoalRunState::Custom { tag } => write!(f, "custom:{}", tag),
        }
    }
}

impl GoalRunState {
    /// Check whether transitioning from this state to `next` is valid.
    ///
    /// The valid transitions form a directed graph:
    ///   Created → Configured → Running → PrReady → UnderReview
    ///     → Approved → Applied → Completed
    ///   Any state → Failed (always valid — things can break anywhere)
    pub fn can_transition_to(&self, next: &GoalRunState) -> bool {
        // Transition to Failed is always allowed.
        if matches!(next, GoalRunState::Failed { .. }) {
            return true;
        }

        // Release umbrella goal (`ta release-set start`): it is created in
        // `custom:release_open`, stays there for the life of the open release
        // and completes when the release is cut. It is deliberately not
        // Running/Configured, so the watchdog never treats it as an owner-less
        // agent run and the daemon never counts it as active work.
        if let GoalRunState::Custom { tag } = next {
            if tag == RELEASE_OPEN_TAG {
                return matches!(self, GoalRunState::Created);
            }
        }
        if let GoalRunState::Custom { tag } = self {
            if tag == RELEASE_OPEN_TAG {
                return matches!(next, GoalRunState::Completed);
            }
        }

        // v0.17.0.12.7: `Custom { tag: "conflict_resolution" }` — entered when
        // `ta draft apply` hits an unresolved shared-file merge conflict
        // (PLAN.md, CLAUDE.md, Cargo.toml, memory/*.md). Uses the `Custom`
        // extension point rather than a first-class variant, per the doc
        // comment on `GoalRunState`.
        const CONFLICT_RESOLUTION_TAG: &str = "conflict_resolution";
        if let GoalRunState::Custom { tag } = next {
            if tag == CONFLICT_RESOLUTION_TAG {
                return matches!(
                    self,
                    GoalRunState::Approved { .. }
                        | GoalRunState::PrReady
                        | GoalRunState::UnderReview
                );
            }
        }
        if let GoalRunState::Custom { tag } = self {
            if tag == CONFLICT_RESOLUTION_TAG {
                // Human resolves the conflict, then either re-applies
                // directly or sends it back for another review pass.
                return matches!(next, GoalRunState::Applied | GoalRunState::PrReady);
            }
        }

        matches!(
            (self, next),
            (GoalRunState::Created, GoalRunState::Configured)
                | (GoalRunState::Configured, GoalRunState::Running)
                | (GoalRunState::Running, GoalRunState::PrReady)
                | (GoalRunState::PrReady, GoalRunState::UnderReview)
                | (GoalRunState::UnderReview, GoalRunState::Approved { .. })
                | (GoalRunState::Approved { .. }, GoalRunState::Applied)
                // Allow direct apply from PrReady/UnderReview (ta draft apply
                // without explicit approve step).
                | (GoalRunState::PrReady, GoalRunState::Applied)
                | (GoalRunState::UnderReview, GoalRunState::Applied)
                // v0.17.6.3.2: `ta draft close` (abandoned or applied-externally)
                // transitions the goal to a matching terminal state instead of
                // leaving it stranded at whichever review state it was in.
                | (GoalRunState::PrReady, GoalRunState::Closed { .. })
                | (GoalRunState::UnderReview, GoalRunState::Closed { .. })
                | (GoalRunState::Approved { .. }, GoalRunState::Closed { .. })
                | (GoalRunState::Applied, GoalRunState::Completed)
                // PR merged and main synced (v0.12.0.1)
                | (GoalRunState::Applied, GoalRunState::Merged)
                | (GoalRunState::Merged, GoalRunState::Completed)
                // Allow going back from UnderReview to Running (denied PR, try again)
                | (GoalRunState::UnderReview, GoalRunState::Running)
                // Macro goals: allow PrReady → Running for inner-loop iteration.
                // Agent submits a sub-goal draft, then continues working on the next one.
                | (GoalRunState::PrReady, GoalRunState::Running)
                // Interactive mode: agent pauses for human input
                | (GoalRunState::Running, GoalRunState::AwaitingInput { .. })
                // Human responds, agent continues
                | (GoalRunState::AwaitingInput { .. }, GoalRunState::Running)
                // Agent completes from interactive state
                | (GoalRunState::AwaitingInput { .. }, GoalRunState::PrReady)
                // v0.13.14: Running → Finalizing (exit handler takes over draft creation)
                | (GoalRunState::Running, GoalRunState::Finalizing { .. })
                // Finalizing → PrReady (draft built successfully)
                | (GoalRunState::Finalizing { .. }, GoalRunState::PrReady)
                // A chat-mode session (e.g. the chief-of-staff) that made no
                // file changes has nothing to review: it completes without a
                // draft. `ta run` only takes this path for chat-mode launches.
                | (GoalRunState::Finalizing { .. }, GoalRunState::Completed)
                | (GoalRunState::Running, GoalRunState::Completed)
                // Recover: Finalizing → Running (manual recovery after timeout/interrupt)
                | (GoalRunState::Finalizing { .. }, GoalRunState::Running)
                // v0.14.7.2: Running → DraftPending (agent wrote work_complete, exited before build)
                | (GoalRunState::Running, GoalRunState::DraftPending { .. })
                // DraftPending → PrReady (draft build ran)
                | (GoalRunState::DraftPending { .. }, GoalRunState::PrReady)
                // DraftPending → Finalizing (watchdog auto-heals by starting draft build)
                | (GoalRunState::DraftPending { .. }, GoalRunState::Finalizing { .. })
                // DraftPending → Running (manual recovery / restart)
                | (GoalRunState::DraftPending { .. }, GoalRunState::Running)
                // v0.17.6.3.1: Draft Rebuild Window. `ta draft build` on a goal already
                // at `pr_ready`/`approved` re-diffs the still-live staging workspace
                // (e.g. after a reviewer hand-edits a small fix) instead of requiring a
                // fresh agent run. PrReady → PrReady is a self-loop (rebuild produces
                // another pr_ready draft); Approved → PrReady sends the new draft back
                // through review since its diff is no longer exactly what was approved.
                | (GoalRunState::PrReady, GoalRunState::PrReady)
                | (GoalRunState::Approved { .. }, GoalRunState::PrReady)
        )
    }
}

/// Post-agent phase: the agent exited and the owning `ta run` is reviewing the result.
pub const POST_AGENT_PHASE_REVIEWING: &str = "reviewing";
/// Post-agent phase: the agent exited and the owning `ta run` is building the draft.
pub const POST_AGENT_PHASE_BUILDING_DRAFT: &str = "building draft";

/// The model tier, reasoning effort and concrete model a goal was LAUNCHED with, as
/// resolved from `--profile/--tier/--effort/--model`, the plan phase, and
/// `.ta/model-profiles.toml` (see `ta_runtime::model_profile`). What the agent
/// actually ran is `GoalRun::agent_model` (reported by the runtime); this is what TA
/// asked for and whether it could deliver it, so a cost report can group by effort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ModelEffortRecord {
    /// The agent framework the mapping was resolved for.
    pub agent: String,
    /// Named profile that supplied the tier/effort, if one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Requested tier (`local|light|standard|max`); `None` when no tier was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// Requested effort (`default|low|medium|high|xhigh|max`).
    pub effort: String,
    /// Concrete model id passed to the agent; `None` means the agent's own default ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `true` only when the effort was actually handed to the agent.
    pub effort_applied: bool,
    /// How the effort was delivered: `arg`, `config`, `env`, `unsupported`, or `none`.
    pub effort_via: String,
    /// How the model was delivered: `arg`, `config`, `env`, or `none`.
    pub model_via: String,
}

/// A GoalRun — one unit of agent work from start to completion.
///
/// This is the top-level execution unit introduced by the Plan Revision doc.
/// It replaces ad-hoc goal tracking with a formal lifecycle.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GoalRun {
    /// Unique identifier for this goal run.
    pub goal_run_id: Uuid,

    /// Human-friendly tag for this goal (e.g., "shell-routing-01").
    /// Auto-generated from title on creation. The primary display ID everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,

    /// Human-readable title (e.g., "Fix authentication bug").
    pub title: String,

    /// Detailed objective describing what needs to be accomplished.
    pub objective: String,

    /// The agent working on this goal.
    pub agent_id: String,

    /// Current lifecycle state.
    pub state: GoalRunState,

    /// The capability manifest issued for this goal run.
    pub manifest_id: Uuid,

    /// Path to the staging workspace directory.
    pub workspace_path: PathBuf,

    /// Path to the change store directory.
    pub store_path: PathBuf,

    /// Path to the original source project (for overlay-based goals).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_dir: Option<PathBuf>,

    /// Optional plan phase this goal is working on (e.g., "4b").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_phase: Option<String>,

    /// Cost-experiment id this goal was assigned to at launch (e.g. "experiment-a").
    /// `None` for goals not participating in any experiment. Generic: TA core
    /// never interprets this string, only stores and threads it through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_id: Option<String>,

    /// The arm this goal was assigned within `experiment_id` (e.g. "variant-on").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_arm: Option<String>,

    /// Links this goal to its paired counterpart's goal_run_id when the
    /// experiment's paired-shadow-sampling mode assigned it. `None` for an
    /// unpaired-holdout assignment or a non-participating goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_pair_id: Option<Uuid>,

    /// The resolved config-override map for this goal's assigned arm, merged
    /// into the staging copy's effective configuration at launch time.
    /// Opaque to TA core: keys and values are entirely the experiment
    /// definition's own concern.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_overrides: Option<serde_json::Value>,

    /// Generic cost-category classification for this goal (e.g.
    /// "feature-work", "maintenance-task"), set by whatever launched it
    /// (a wake-on-demand listener's persona config, a CLI flag). `None` when
    /// unclassified. Distinct from the pre-existing `workflow_id` field and from
    /// `VelocityEntry.workflow`, which is the plain-`String` form this field is
    /// copied into at completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,

    /// Parent goal ID for follow-up goals (enables iterative refinement).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_goal_id: Option<Uuid>,

    /// Source file snapshot taken at goal start (for conflict detection).
    /// Serialized as embedded JSON — allows concurrent session conflict detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_snapshot: Option<serde_json::Value>,

    /// Whether this is a macro goal (supports inner-loop iteration with sub-goals).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_macro: bool,

    /// Parent macro goal ID for sub-goals created during a macro session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_macro_id: Option<Uuid>,

    /// IDs of sub-goals created within this macro goal session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sub_goal_ids: Vec<Uuid>,

    /// Workflow ID this goal belongs to (v0.9.8.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,

    /// Workflow stage this goal belongs to (v0.9.8.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,

    /// Workflow role this goal fulfills (v0.9.8.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,

    /// Goals whose output feeds into this one's context (v0.9.8.2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_from: Vec<Uuid>,

    /// External thread identifier for cross-channel tracking (v0.10.18).
    /// Stores the channel-specific thread/conversation ID (e.g., Discord thread ID,
    /// Slack thread_ts, email Message-ID) so replies auto-route to the same project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,

    /// Project name this goal belongs to (v0.10.18).
    /// Used for multi-project routing: replies in a goal's thread auto-resolve
    /// to this project without requiring explicit `@ta <project>` prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,

    /// Agent process ID for liveness checking (v0.11.2.4).
    /// Populated when `ta run` spawns the agent subprocess. The daemon watchdog
    /// reads this to verify the agent process is still alive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_pid: Option<u32>,

    /// PID of the `ta run` process that owns this goal.
    ///
    /// Unlike `agent_pid` (cleared when the agent exits), this stays set for the
    /// whole run, including the post-agent review and draft build. The daemon
    /// watchdog treats a live owner as proof that the goal is still being
    /// handled and does not fail it just because the agent process is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u32>,

    /// What the owning `ta run` is doing after the agent process exited:
    /// [`POST_AGENT_PHASE_REVIEWING`] or [`POST_AGENT_PHASE_BUILDING_DRAFT`].
    /// `None` while the agent is running or for goals that never ran post-agent
    /// work. Shown by `ta goal inspect`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_agent_phase: Option<String>,

    /// Whether this agent sends heartbeats to the daemon (v0.13.14).
    ///
    /// When `false` (default), the watchdog disables stale-based detection for this goal
    /// and only acts on zombie conditions (PID gone + non-zero exit). Claude Code and most
    /// agent frameworks do not send heartbeats, so this defaults to `false`.
    ///
    /// When `true`, a goal with no state update for `stale_threshold_secs` emits a
    /// `GoalStale` event. This is intended for custom agents that explicitly call
    /// `POST /api/goals/:id/heartbeat` to signal liveness.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub heartbeat_required: bool,

    /// When `true`, `ta draft build` immediately closes this goal's draft
    /// instead of leaving it at `PrReady` awaiting human review/apply.
    ///
    /// Set by a cost-experiment paired-shadow spawn (`ta run
    /// --auto-cancel-after-draft`, internal flag): the shadow arm's only
    /// purpose is to record its token cost for `ta experiment report`, it
    /// is never meant to reach a human reviewer. `false` (default) for
    /// every normal goal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_cancel_after_draft: bool,

    /// PR URL created by `ta draft apply` (v0.11.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,

    /// The PR package ID, if one has been built.
    pub pr_package_id: Option<Uuid>,

    /// Short status note written during draft-build phase (v0.13.17).
    /// Written by `ta run` at each major step: "diffing N files", "packing N artifacts".
    /// Watchdog and `ta goal status` display this so the user can see progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_note: Option<String>,

    /// VCS isolation mode active for this goal's agent (v0.13.17.3).
    ///
    /// Set by `ta run` after calling `stage_env()`. Examples:
    /// - `"isolated (git)"` — agent has its own `.git` in staging
    /// - `"inherit-read (git)"` — agent can read but not write to parent git
    /// - `"none (git)"` — all git operations blocked
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcs_isolation: Option<String>,

    /// Authenticated identity that initiated this goal (v0.14.5).
    ///
    /// Set by `ta run` from the active auth middleware. Format is the `user_id`
    /// returned by the middleware (e.g., `"alice"`, `"ci"`, `"local"`).
    /// Used in audit records and review UIs to show who triggered the goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initiated_by: Option<String>,

    /// Component that originated this goal (H9), e.g. `"cos"` when the
    /// Chief-of-Staff classified and dispatched it, `"chat"` for a chat-mode
    /// session. Set by `ta run --origin <name>` / `TA_GOAL_ORIGIN`. Goals
    /// whose origin is in `crate::origin::NO_AUTO_APPROVE_ORIGINS` are never
    /// auto-approved by any path. `None` (every pre-existing record) keeps
    /// today's behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,

    /// Review-packet provenance: who asked, what they wrote (capped, always
    /// untrusted data), the delegating role's reason and the id chain
    /// (CR-02 item 6). Set once at creation by `ta run --provenance-file`;
    /// copied onto the goal's draft and shown first in `ta show draft`.
    /// `None` (every earlier record) is unchanged behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_provenance: Option<crate::provenance::RequestProvenance>,

    /// The external-intake candidate this goal works for, WITHOUT the
    /// `#<nonce>` suffix (the nonce is a secret the goal must not be able to
    /// read back). `wayfinder-task:<task id>` for a Wayfinder task. Set once at
    /// creation by `ta run` from the provenance file's `ids.candidate_id` or the
    /// `--intake-file` record. `ta goal list/status --json` expose it as
    /// `candidate_id` (and `task_id`) so a poller can match a goal to its task
    /// without remembering anything itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<String>,

    /// Why the launch failed, when the goal ended in `Failed` because the agent
    /// could not start (see `crate::launch_failure`). Matches the
    /// `launch_failed` outcome published for the same goal. `None` for every
    /// other goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_failure: Option<crate::launch_failure::LaunchFailure>,

    /// The team session this goal was launched for (`ta run --team-session-id`),
    /// stamped once by `ta run` in the operator's own goal store and never
    /// changed. The MCP gateway reads it to find the session whose workflow
    /// declares this goal's business-metric budget: the budget's source is this
    /// record plus the session's `state.json`, never anything the agent says.
    /// `None` for a goal that is not a team-session role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_session_id: Option<String>,

    /// Memory entry IDs written during this goal run (v0.15.13.2).
    ///
    /// Populated by `ta draft build` when it detects an empty overlay diff but
    /// finds memory entries whose `goal_id` matches this goal. Used by
    /// `ta draft deny` to remove those entries from the store when the reviewer
    /// rejects the analysis results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory_entries_created: Vec<Uuid>,

    /// When this goal run was created.
    pub created_at: DateTime<Utc>,

    /// When this goal run was last updated.
    pub updated_at: DateTime<Utc>,

    // ── Token usage fields (v0.15.14.2) ──────────────────────────────
    /// Total LLM input tokens consumed during this goal's agent session.
    /// Populated by `ta run` from stream-json usage events. `0` if unavailable.
    #[serde(default, skip_serializing_if = "super::velocity::is_zero_u64_pub")]
    pub input_tokens: u64,

    /// Total LLM output tokens generated during this goal's agent session.
    #[serde(default, skip_serializing_if = "super::velocity::is_zero_u64_pub")]
    pub output_tokens: u64,

    /// Model identifier string (e.g. `"claude-sonnet-4-6"`).
    /// Populated from stream-json `system` init event.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_model: String,

    // ── Spend and origin class (v0.17.12.15) ─────────────────────────
    /// Input tokens served from the prompt cache, from the agent runtime's
    /// usage report. Most of a long goal's input; dropping it understates cost.
    #[serde(default, skip_serializing_if = "super::velocity::is_zero_u64_pub")]
    pub cache_read_input_tokens: u64,

    /// Input tokens written to the prompt cache (priced at a premium).
    #[serde(default, skip_serializing_if = "super::velocity::is_zero_u64_pub")]
    pub cache_creation_input_tokens: u64,

    /// USD cost of this goal's agent session. Exact when `cost_source` is
    /// `runtime`, an estimate when it is `table`, and `0` with `cost_source`
    /// `none` when the model has no price.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub cost_usd: f64,

    /// `true` only when `cost_usd` came from a price-table row rather than a
    /// cost the agent runtime reported.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cost_estimated: bool,

    /// Where `cost_usd` came from.
    #[serde(default)]
    pub cost_source: crate::token_cost::CostSource,

    /// Why this goal started (asked, suggested, unasked). `None` on records
    /// written before the field existed; read it with
    /// [`GoalRun::effective_origin_class`], which defaults to `unasked`.
    /// Stamped once at creation by the launcher and never changed. ACCOUNTING
    /// DATA ONLY: no approval, policy, routing or authorization decision reads
    /// it (see `crate::origin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_class: Option<crate::origin::OriginClass>,

    /// Set when the agent was stopped for exceeding `--max-tokens` or
    /// `--max-usd`. The draft built from the partial work is marked incomplete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_abort: Option<BudgetAbort>,

    // ── Start state (v0.17.12.17) ────────────────────────────────────
    /// Full SHA of `HEAD` in the source project when the goal started. Absent
    /// when the project is not a git repo (or has no commit yet). Needed to
    /// replay the goal against the same code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_commit: Option<String>,

    /// `true` when the source project had uncommitted changes to tracked files
    /// at goal start, so `start_commit` alone does not reproduce the start
    /// state. Only meaningful when `start_commit` is set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start_dirty: bool,

    /// Branch checked out at goal start. Absent for a detached `HEAD` or a
    /// non-git project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_branch: Option<String>,

    /// Contents of the `--objective-file` as read at goal start (the file can
    /// change later). Only set when that flag was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective_file_content: Option<String>,

    /// Model tier / reasoning effort / concrete model this goal was launched with.
    /// `None` on goals launched before the abstraction existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_effort: Option<ModelEffortRecord>,

    /// Release-set membership (`ta release-set`): which open release this goal
    /// started under, the drift advice recorded at start, and the hotfix
    /// reason when the goal opted out of the release. `None` when no release
    /// was open at goal start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<crate::release_set::GoalReleaseInfo>,
}

/// `GoalRunState::Custom` tag of a release umbrella goal while its release is open.
pub const RELEASE_OPEN_TAG: &str = "release_open";

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

/// Record of a per-goal ceiling that stopped the agent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
pub struct BudgetAbort {
    /// Which ceiling was hit: `max_tokens` or `max_usd`.
    pub limit: String,
    /// The configured ceiling (tokens or USD).
    pub limit_value: f64,
    /// What had been observed when the agent was stopped.
    pub observed: f64,
    /// The message printed when the agent was stopped.
    pub message: String,
}

impl GoalRun {
    /// The goal's origin class, `unasked` for records that predate the field.
    pub fn effective_origin_class(&self) -> crate::origin::OriginClass {
        self.origin_class.unwrap_or_default()
    }

    /// The candidate this goal works for, without any `#<nonce>` suffix:
    /// the recorded `candidate_id`, else the provenance file's.
    pub fn bare_candidate_id(&self) -> Option<String> {
        self.candidate_id
            .as_deref()
            .or_else(|| {
                self.request_provenance
                    .as_ref()
                    .and_then(|p| p.ids.candidate_id.as_deref())
            })
            .map(|id| id.split('#').next().unwrap_or(id).to_string())
            .filter(|id| !id.is_empty())
    }

    /// The Wayfinder task id when the candidate is `wayfinder-task:<id>`.
    pub fn task_id(&self) -> Option<String> {
        self.bare_candidate_id()
            .and_then(|c| c.strip_prefix("wayfinder-task:").map(str::to_string))
            .filter(|id| !id.is_empty())
    }

    /// The state a poller acts on, from TA's own goal state:
    /// `launching` (not yet running), `running` (the agent or its draft build is
    /// alive), `waiting_for_review` (a person must act: review, approve, answer),
    /// `failed`, or `finished`.
    pub fn poller_state(&self) -> &'static str {
        match &self.state {
            GoalRunState::Created | GoalRunState::Configured => "launching",
            GoalRunState::Running
            | GoalRunState::Finalizing { .. }
            | GoalRunState::DraftPending { .. } => "running",
            GoalRunState::PrReady
            | GoalRunState::UnderReview
            | GoalRunState::Approved { .. }
            | GoalRunState::AwaitingInput { .. } => "waiting_for_review",
            GoalRunState::Failed { .. } => "failed",
            GoalRunState::Applied
            | GoalRunState::Merged
            | GoalRunState::Completed
            | GoalRunState::Closed { .. } => "finished",
            GoalRunState::Custom { tag } if tag == "conflict_resolution" => "waiting_for_review",
            GoalRunState::Custom { .. } => "running",
        }
    }

    /// [`Self::poller_state`], corrected for a dead process: a goal in
    /// `running`/`finalizing` whose `ta run` owner and agent processes are all
    /// gone is not running any more, so it is reported `failed` instead of
    /// `running` forever. `alive` says whether a pid is a live process. A goal
    /// with no recorded pid cannot be judged and keeps its recorded state; a
    /// `DraftPending` goal is a pending finalize and stays `running`.
    pub fn poller_state_live(&self, alive: &dyn Fn(u32) -> bool) -> &'static str {
        let base = self.poller_state();
        if base == "running"
            && matches!(
                self.state,
                GoalRunState::Running | GoalRunState::Finalizing { .. }
            )
        {
            let finalize_pid = match &self.state {
                GoalRunState::Finalizing { run_pid, .. } => *run_pid,
                _ => None,
            };
            let pids: Vec<u32> = [self.owner_pid, self.agent_pid, finalize_pid]
                .into_iter()
                .flatten()
                .collect();
            if !pids.is_empty() && !pids.iter().any(|p| alive(*p)) {
                return "failed";
            }
        }
        base
    }

    /// The machine-readable fields `ta goal list --json` and `ta goal status
    /// --json` add for pollers. Additive: a flat map of plain values.
    ///
    /// `state` is the plain snake_case state name (`running`, `pr_ready`,
    /// `failed`, ...); `poller_state` is the five-value summary; `candidate_id`
    /// and `task_id` link the goal to its external-intake candidate / Wayfinder
    /// task (null when it has none); `started_at` is when the goal was created;
    /// `failure_reason` is the text of a `failed` state; `launch_failure` is the
    /// `{code, detail, fix}` of a launch that never started, null otherwise.
    pub fn machine_fields(
        &self,
        alive: &dyn Fn(u32) -> bool,
    ) -> serde_json::Map<String, serde_json::Value> {
        use serde_json::{json, Value};
        let mut m = serde_json::Map::new();
        m.insert("goal_run_id".into(), json!(self.goal_run_id.to_string()));
        m.insert("tag".into(), json!(self.display_tag()));
        m.insert("title".into(), json!(self.title));
        m.insert("state_name".into(), json!(self.state.to_string()));
        m.insert("poller_state".into(), json!(self.poller_state_live(alive)));
        m.insert("candidate_id".into(), json!(self.bare_candidate_id()));
        m.insert("task_id".into(), json!(self.task_id()));
        m.insert("started_at".into(), json!(self.created_at.to_rfc3339()));
        m.insert(
            "started_at_epoch".into(),
            json!(self.created_at.timestamp()),
        );
        m.insert("updated_at".into(), json!(self.updated_at.to_rfc3339()));
        m.insert(
            "updated_at_epoch".into(),
            json!(self.updated_at.timestamp()),
        );
        m.insert("agent_pid".into(), json!(self.agent_pid));
        let live = self.poller_state_live(alive);
        let reason = match &self.state {
            GoalRunState::Failed { reason } => Value::String(reason.clone()),
            _ if live == "failed" => Value::String(format!(
                "goal is recorded as {} but its ta run and agent processes are gone; it will not finish on its own. Inspect it with `ta goal status {}`",
                self.state, self.goal_run_id
            )),
            _ => Value::Null,
        };
        m.insert("failure_reason".into(), reason);
        m.insert(
            "launch_failure".into(),
            serde_json::to_value(&self.launch_failure).unwrap_or(Value::Null),
        );
        m
    }

    /// This goal's recorded token counts as a [`crate::token_cost::TokenUsage`].
    pub fn token_usage(&self) -> crate::token_cost::TokenUsage {
        crate::token_cost::TokenUsage {
            input: self.input_tokens,
            output: self.output_tokens,
            cache_read: self.cache_read_input_tokens,
            cache_creation: self.cache_creation_input_tokens,
        }
    }
}

/// Generate a slug from a title: lowercase, hyphens, max 30 chars.
pub fn slugify_title(title: &str) -> String {
    let slug: String = title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    // Collapse consecutive hyphens and trim leading/trailing hyphens.
    let mut collapsed = String::with_capacity(slug.len());
    let mut prev_hyphen = true; // treat start as hyphen to skip leading
    for c in slug.chars() {
        if c == '-' {
            if !prev_hyphen {
                collapsed.push(c);
            }
            prev_hyphen = true;
        } else {
            collapsed.push(c);
            prev_hyphen = false;
        }
    }
    // Trim trailing hyphen.
    let trimmed = collapsed.trim_end_matches('-');
    if trimmed.len() > 20 {
        // Don't cut mid-word: find last hyphen at or before 20 chars.
        let cut = &trimmed[..20];
        if let Some(idx) = cut.rfind('-') {
            cut[..idx].to_string()
        } else {
            cut.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

/// Sanitize a goal title: strip ANSI escapes, collapse whitespace, truncate to 500 chars.
///
/// Titles are opaque user-supplied text. This ensures stored titles are safe to
/// display and never corrupted by terminal output captured during a run.
pub fn sanitize_title(title: &str) -> String {
    // Strip ANSI/VT100 escape sequences: ESC [ ... final-byte and other ESC sequences.
    let mut s = String::with_capacity(title.len());
    let bytes = title.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            // ESC — skip escape sequence.
            i += 1;
            if i < bytes.len() {
                match bytes[i] {
                    b'[' => {
                        // CSI sequence: ESC [ ... final (0x40–0x7e)
                        i += 1;
                        while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                            i += 1;
                        }
                        i += 1; // consume final byte
                    }
                    b']' => {
                        // OSC sequence: ESC ] ... ST (ESC \ or BEL)
                        i += 1;
                        while i < bytes.len() {
                            if bytes[i] == 0x07 {
                                i += 1;
                                break;
                            }
                            if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                    }
                    _ => {
                        // Two-byte escape — skip the second byte.
                        i += 1;
                    }
                }
            }
        } else if bytes[i] < 0x20 || bytes[i] == 0x7f {
            // Replace other control characters (including newlines, tabs, CR) with space.
            s.push(' ');
            i += 1;
        } else {
            // Collect a run of normal UTF-8 bytes.
            let start = i;
            while i < bytes.len() && bytes[i] != 0x1b && bytes[i] >= 0x20 && bytes[i] != 0x7f {
                i += 1;
            }
            if let Ok(chunk) = std::str::from_utf8(&bytes[start..i]) {
                s.push_str(chunk);
            }
        }
    }

    // Collapse runs of whitespace to a single space and trim.
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");

    // Truncate to 500 chars at a character boundary with a marker.
    const MAX_CHARS: usize = 500;
    if collapsed.chars().count() > MAX_CHARS {
        let cut: String = collapsed.chars().take(MAX_CHARS).collect();
        format!("{}…", cut)
    } else {
        collapsed
    }
}

impl GoalRun {
    /// Create a new GoalRun in the Created state.
    pub fn new(
        title: impl Into<String>,
        objective: impl Into<String>,
        agent_id: impl Into<String>,
        workspace_path: PathBuf,
        store_path: PathBuf,
    ) -> Self {
        let now = Utc::now();
        let title = sanitize_title(&title.into());
        Self {
            goal_run_id: Uuid::new_v4(),
            tag: None, // Set by GoalRunStore::save_with_tag() or manually
            title,
            objective: objective.into(),
            agent_id: agent_id.into(),
            state: GoalRunState::Created,
            manifest_id: Uuid::new_v4(),
            workspace_path,
            store_path,
            source_dir: None,
            plan_phase: None,
            experiment_id: None,
            experiment_arm: None,
            experiment_pair_id: None,
            experiment_overrides: None,
            workflow: None,
            parent_goal_id: None,
            source_snapshot: None,
            is_macro: false,
            parent_macro_id: None,
            sub_goal_ids: Vec::new(),
            workflow_id: None,
            stage: None,
            role: None,
            context_from: Vec::new(),
            thread_id: None,
            project_name: None,
            agent_pid: None,
            owner_pid: None,
            post_agent_phase: None,
            heartbeat_required: false,
            auto_cancel_after_draft: false,
            pr_url: None,
            pr_package_id: None,
            progress_note: None,
            vcs_isolation: None,
            initiated_by: None,
            origin: None,
            request_provenance: None,
            candidate_id: None,
            launch_failure: None,
            team_session_id: None,
            memory_entries_created: Vec::new(),
            created_at: now,
            updated_at: now,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_input_tokens: 0,
            cache_creation_input_tokens: 0,
            cost_usd: 0.0,
            cost_estimated: false,
            cost_source: crate::token_cost::CostSource::None,
            origin_class: None,
            budget_abort: None,
            start_commit: None,
            start_dirty: false,
            start_branch: None,
            objective_file_content: None,
            model_effort: None,
            release: None,
            agent_model: String::new(),
        }
    }

    /// Return the 8-character goal shortref (first 8 hex chars of goal_run_id).
    ///
    /// The shortref is the canonical short identity for a goal across all surfaces:
    /// goal list, draft list, draft view, audit log, and PR branch/title.
    /// It is deterministic (always the same for a given goal), short enough to
    /// remember and type, and unique in practice across a project's history.
    pub fn shortref(&self) -> String {
        self.goal_run_id.to_string()[..8].to_string()
    }

    /// Approximate build time in seconds (time from creation to now, or 0).
    /// Used by draft apply to record rework seconds for parent goals.
    pub fn build_seconds_approx(&self) -> i64 {
        (chrono::Utc::now() - self.created_at).num_seconds().max(0)
    }

    /// Return the display tag, auto-deriving from title + UUID prefix if not set.
    pub fn display_tag(&self) -> String {
        if let Some(ref tag) = self.tag {
            return tag.clone();
        }
        // Fallback: slug from title + first 4 chars of UUID for uniqueness.
        let slug = slugify_title(&self.title);
        let prefix = &self.goal_run_id.to_string()[..4];
        if slug.is_empty() {
            prefix.to_string()
        } else {
            format!("{}-{}", slug, prefix)
        }
    }

    /// Transition to a new state. Returns an error if the transition is invalid.
    pub fn transition(&mut self, new_state: GoalRunState) -> Result<(), GoalError> {
        if !self.state.can_transition_to(&new_state) {
            return Err(GoalError::InvalidTransition {
                goal_run_id: self.goal_run_id,
                from: self.state.to_string(),
                to: new_state.to_string(),
            });
        }
        // The post-agent label only describes the Running -> Finalizing window;
        // any settled state (draft ready, failed, applied, ...) ends it.
        if !matches!(
            new_state,
            GoalRunState::Running
                | GoalRunState::Finalizing { .. }
                | GoalRunState::DraftPending { .. }
        ) {
            self.post_agent_phase = None;
        }
        self.state = new_state;
        self.updated_at = Utc::now();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_goal_run() -> GoalRun {
        GoalRun::new(
            "Test Goal",
            "Testing the system",
            "test-agent",
            PathBuf::from("/tmp/staging"),
            PathBuf::from("/tmp/store"),
        )
    }

    #[test]
    fn origin_defaults_to_none_and_old_records_without_it_still_load() {
        let gr = test_goal_run();
        assert_eq!(gr.origin, None);
        let json = serde_json::to_string(&gr).unwrap();
        assert!(
            !json.contains("\"origin\""),
            "None origin must not be serialized, keeping old readers happy"
        );
        let loaded: GoalRun = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.origin, None);
    }

    #[test]
    fn origin_round_trips() {
        let mut gr = test_goal_run();
        gr.origin = Some("cos".to_string());
        let loaded: GoalRun = serde_json::from_str(&serde_json::to_string(&gr).unwrap()).unwrap();
        assert_eq!(loaded.origin.as_deref(), Some("cos"));
    }

    #[test]
    fn team_session_id_round_trips_and_is_absent_when_unset() {
        let mut gr = test_goal_run();
        let json = serde_json::to_string(&gr).unwrap();
        assert!(!json.contains("team_session_id"), "{json}");
        gr.team_session_id = Some("desk-1".to_string());
        let loaded: GoalRun = serde_json::from_str(&serde_json::to_string(&gr).unwrap()).unwrap();
        assert_eq!(loaded.team_session_id.as_deref(), Some("desk-1"));
    }

    #[test]
    fn new_goal_run_starts_in_created_state() {
        let gr = test_goal_run();
        assert_eq!(gr.state, GoalRunState::Created);
        assert_eq!(gr.title, "Test Goal");
        assert_eq!(gr.agent_id, "test-agent");
        assert!(gr.pr_package_id.is_none());
    }

    #[test]
    fn valid_forward_transitions() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::UnderReview).unwrap();
        gr.transition(GoalRunState::Approved {
            approved_by: "reviewer".to_string(),
        })
        .unwrap();
        gr.transition(GoalRunState::Applied).unwrap();
        gr.transition(GoalRunState::Completed).unwrap();
    }

    #[test]
    fn invalid_transition_returns_error() {
        let mut gr = test_goal_run();
        // Can't go from Created directly to Running (must configure first).
        let result = gr.transition(GoalRunState::Running);
        assert!(matches!(result, Err(GoalError::InvalidTransition { .. })));
    }

    #[test]
    fn failed_transition_always_valid() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Failed {
            reason: "test failure".to_string(),
        })
        .unwrap();
        assert!(matches!(gr.state, GoalRunState::Failed { .. }));
    }

    #[test]
    fn can_transition_from_approved_to_conflict_resolution() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::UnderReview).unwrap();
        gr.transition(GoalRunState::Approved {
            approved_by: "reviewer".to_string(),
        })
        .unwrap();
        gr.transition(GoalRunState::Custom {
            tag: "conflict_resolution".to_string(),
        })
        .unwrap();
        assert_eq!(
            gr.state,
            GoalRunState::Custom {
                tag: "conflict_resolution".to_string()
            }
        );
    }

    /// v0.17.6.3.1: `ta draft build` rebuilding against a goal already at `pr_ready`
    /// re-transitions PrReady -> PrReady (a self-loop, not a no-op skip).
    #[test]
    fn can_rebuild_self_loop_from_pr_ready() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        assert_eq!(gr.state, GoalRunState::PrReady);
    }

    /// v0.17.6.3.1: rebuilding from `approved` sends the goal back to `pr_ready` —
    /// the rebuilt draft's diff is no longer exactly what was approved.
    #[test]
    fn can_rebuild_from_approved_back_to_pr_ready() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::UnderReview).unwrap();
        gr.transition(GoalRunState::Approved {
            approved_by: "reviewer".to_string(),
        })
        .unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        assert_eq!(gr.state, GoalRunState::PrReady);
    }

    /// A goal that has moved past the rebuild window (e.g. `applied`) must not accept
    /// a rebuild transition back to `pr_ready` — only `pr_ready`/`approved` do.
    #[test]
    fn cannot_rebuild_from_applied() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::Applied).unwrap();
        let result = gr.transition(GoalRunState::PrReady);
        assert!(matches!(result, Err(GoalError::InvalidTransition { .. })));
    }

    #[test]
    fn can_transition_from_conflict_resolution_to_applied() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::Custom {
            tag: "conflict_resolution".to_string(),
        })
        .unwrap();
        gr.transition(GoalRunState::Applied).unwrap();
        assert_eq!(gr.state, GoalRunState::Applied);
    }

    #[test]
    fn conflict_resolution_can_go_back_to_pr_ready() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::Custom {
            tag: "conflict_resolution".to_string(),
        })
        .unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        assert_eq!(gr.state, GoalRunState::PrReady);
    }

    #[test]
    fn cannot_transition_from_created_to_conflict_resolution() {
        let mut gr = test_goal_run();
        let result = gr.transition(GoalRunState::Custom {
            tag: "conflict_resolution".to_string(),
        });
        assert!(matches!(result, Err(GoalError::InvalidTransition { .. })));
    }

    #[test]
    fn unrelated_custom_tags_do_not_use_conflict_resolution_rules() {
        // A Custom tag other than "conflict_resolution" must not be reachable
        // from Created — the special-case only applies to that exact tag.
        let mut gr = test_goal_run();
        let result = gr.transition(GoalRunState::Custom {
            tag: "waiting_for_ci".to_string(),
        });
        assert!(matches!(result, Err(GoalError::InvalidTransition { .. })));
    }

    #[test]
    fn can_still_transition_to_failed_from_conflict_resolution() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::Custom {
            tag: "conflict_resolution".to_string(),
        })
        .unwrap();
        gr.transition(GoalRunState::Failed {
            reason: "could not resolve".to_string(),
        })
        .unwrap();
        assert!(matches!(gr.state, GoalRunState::Failed { .. }));
    }

    #[test]
    fn under_review_can_go_back_to_running() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::UnderReview).unwrap();
        // PR denied — agent can try again.
        gr.transition(GoalRunState::Running).unwrap();
        assert_eq!(gr.state, GoalRunState::Running);
    }

    #[test]
    fn serialization_round_trip() {
        let gr = test_goal_run();
        let json = serde_json::to_string_pretty(&gr).unwrap();
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert_eq!(gr.goal_run_id, restored.goal_run_id);
        assert_eq!(gr.title, restored.title);
        assert_eq!(gr.state, restored.state);
    }

    #[test]
    fn plan_phase_serialization_round_trip() {
        let mut gr = test_goal_run();
        gr.plan_phase = Some("4b".to_string());
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(json.contains("\"plan_phase\""));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.plan_phase, Some("4b".to_string()));
    }

    #[test]
    fn plan_phase_none_omitted_from_json() {
        let gr = test_goal_run();
        assert!(gr.plan_phase.is_none());
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(!json.contains("plan_phase"));
        // Deserializing JSON without plan_phase should produce None (backward compat).
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(restored.plan_phase.is_none());
    }

    #[test]
    fn state_display_format() {
        assert_eq!(GoalRunState::Created.to_string(), "created");
        assert_eq!(GoalRunState::Running.to_string(), "running");
        assert_eq!(GoalRunState::PrReady.to_string(), "pr_ready");
        assert_eq!(
            GoalRunState::Approved {
                approved_by: "x".to_string()
            }
            .to_string(),
            "approved"
        );
    }

    #[test]
    fn parent_goal_id_serialization_round_trip() {
        let mut gr = test_goal_run();
        let parent_id = Uuid::new_v4();
        gr.parent_goal_id = Some(parent_id);
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(json.contains("\"parent_goal_id\""));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.parent_goal_id, Some(parent_id));
    }

    #[test]
    fn macro_goal_pr_ready_to_running() {
        let mut gr = test_goal_run();
        gr.is_macro = true;
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        // Macro goals can go back to Running for inner-loop iteration.
        gr.transition(GoalRunState::Running).unwrap();
        assert_eq!(gr.state, GoalRunState::Running);
    }

    #[test]
    fn macro_goal_fields_serialization_round_trip() {
        let mut gr = test_goal_run();
        gr.is_macro = true;
        let sub_id = Uuid::new_v4();
        gr.sub_goal_ids = vec![sub_id];
        let parent_macro = Uuid::new_v4();
        gr.parent_macro_id = Some(parent_macro);

        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(json.contains("\"is_macro\""));
        assert!(json.contains("\"parent_macro_id\""));
        assert!(json.contains("\"sub_goal_ids\""));

        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(restored.is_macro);
        assert_eq!(restored.parent_macro_id, Some(parent_macro));
        assert_eq!(restored.sub_goal_ids, vec![sub_id]);
    }

    #[test]
    fn macro_fields_default_omitted_from_json() {
        let gr = test_goal_run();
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(!json.contains("is_macro"));
        assert!(!json.contains("parent_macro_id"));
        assert!(!json.contains("sub_goal_ids"));
        // Backward compat: JSON without these fields deserializes fine.
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(!restored.is_macro);
        assert!(restored.parent_macro_id.is_none());
        assert!(restored.sub_goal_ids.is_empty());
    }

    #[test]
    fn workflow_fields_serialization_round_trip() {
        let mut gr = test_goal_run();
        gr.workflow_id = Some("wf-123".to_string());
        gr.stage = Some("build".to_string());
        gr.role = Some("engineer".to_string());
        let ctx_id = Uuid::new_v4();
        gr.context_from = vec![ctx_id];

        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(json.contains("\"workflow_id\""));
        assert!(json.contains("\"stage\""));
        assert!(json.contains("\"role\""));
        assert!(json.contains("\"context_from\""));

        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.workflow_id, Some("wf-123".to_string()));
        assert_eq!(restored.stage, Some("build".to_string()));
        assert_eq!(restored.role, Some("engineer".to_string()));
        assert_eq!(restored.context_from, vec![ctx_id]);
    }

    #[test]
    fn workflow_fields_default_omitted_from_json() {
        let gr = test_goal_run();
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(!json.contains("workflow_id"));
        assert!(!json.contains("\"stage\""));
        assert!(!json.contains("\"role\""));
        assert!(!json.contains("context_from"));
        // Backward compat: JSON without these fields deserializes fine.
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(restored.workflow_id.is_none());
        assert!(restored.context_from.is_empty());
    }

    #[test]
    fn interactive_mode_transitions() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();

        // Running → AwaitingInput
        let iid = Uuid::new_v4();
        gr.transition(GoalRunState::AwaitingInput {
            interaction_id: iid,
            question_preview: "What DB?".into(),
        })
        .unwrap();

        // AwaitingInput → Running (human responded)
        gr.transition(GoalRunState::Running).unwrap();

        // Running → AwaitingInput → PrReady (agent finishes from interactive)
        gr.transition(GoalRunState::AwaitingInput {
            interaction_id: Uuid::new_v4(),
            question_preview: "Proceed?".into(),
        })
        .unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
    }

    #[test]
    fn applied_to_merged_transition_valid() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::Applied).unwrap();
        // PR merged and main synced.
        gr.transition(GoalRunState::Merged).unwrap();
        assert_eq!(gr.state, GoalRunState::Merged);
    }

    #[test]
    fn merged_to_completed_transition_valid() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        gr.transition(GoalRunState::Applied).unwrap();
        gr.transition(GoalRunState::Merged).unwrap();
        gr.transition(GoalRunState::Completed).unwrap();
        assert_eq!(gr.state, GoalRunState::Completed);
    }

    #[test]
    fn finalizing_to_completed_is_valid_for_a_chat_session_without_a_draft() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::Finalizing {
            exit_code: 0,
            finalize_started_at: chrono::Utc::now(),
            run_pid: None,
        })
        .unwrap();
        gr.transition(GoalRunState::Completed).unwrap();
        assert_eq!(gr.state, GoalRunState::Completed);
    }

    #[test]
    fn merged_state_display() {
        assert_eq!(GoalRunState::Merged.to_string(), "merged");
    }

    #[test]
    fn parent_goal_id_none_omitted_from_json() {
        let gr = test_goal_run();
        assert!(gr.parent_goal_id.is_none());
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(!json.contains("parent_goal_id"));
        // Deserializing JSON without parent_goal_id should produce None (backward compat).
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(restored.parent_goal_id.is_none());
    }

    #[test]
    fn slugify_title_basic() {
        // Titles under 20 chars slug cleanly without truncation.
        assert_eq!(slugify_title("Fix Auth Bug"), "fix-auth-bug");
    }

    #[test]
    fn slugify_title_long_truncates_at_word_boundary() {
        // "Fix Authentication Bug" → slug "fix-authentication-bug" (22 chars) →
        // capped at 20 → last hyphen before 20 is at 18 → "fix-authentication".
        assert_eq!(
            slugify_title("Fix Authentication Bug"),
            "fix-authentication"
        );
    }

    #[test]
    fn slugify_title_special_chars() {
        // "Add JWT (v2) & OAuth support!" → "add-jwt-v2-oauth-support" (24 chars)
        // → capped at 20 → "add-jwt-v2-oauth-sup" → last hyphen at 16 → "add-jwt-v2-oauth".
        assert_eq!(
            slugify_title("Add JWT (v2) & OAuth support!"),
            "add-jwt-v2-oauth"
        );
    }

    #[test]
    fn slugify_title_truncates_long_names() {
        let long = "implement-the-very-long-feature-that-needs-many-words";
        let slug = slugify_title(long);
        assert!(slug.len() <= 20, "slug len {} > 20: {}", slug.len(), slug);
    }

    #[test]
    fn display_tag_with_explicit_tag() {
        let mut gr = test_goal_run();
        gr.tag = Some("fix-auth-03".to_string());
        assert_eq!(gr.display_tag(), "fix-auth-03");
    }

    #[test]
    fn display_tag_auto_generated() {
        let gr = test_goal_run();
        let tag = gr.display_tag();
        assert!(tag.starts_with("test-goal-"), "tag: {}", tag);
        assert!(tag.len() > 4); // slug + UUID prefix
    }

    #[test]
    fn tag_field_backward_compat_deserialization() {
        // JSON without tag field should deserialize to None.
        let gr = test_goal_run();
        assert!(gr.tag.is_none());
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(!json.contains("\"tag\""));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(restored.tag.is_none());
    }

    #[test]
    fn finalizing_state_transition_from_running() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        let now = chrono::Utc::now();
        gr.transition(GoalRunState::Finalizing {
            exit_code: 0,
            finalize_started_at: now,
            run_pid: None,
        })
        .unwrap();
        assert!(matches!(
            gr.state,
            GoalRunState::Finalizing { exit_code: 0, .. }
        ));
    }

    #[test]
    fn finalizing_to_pr_ready_transition_valid() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::Finalizing {
            exit_code: 0,
            finalize_started_at: chrono::Utc::now(),
            run_pid: None,
        })
        .unwrap();
        gr.transition(GoalRunState::PrReady).unwrap();
        assert_eq!(gr.state, GoalRunState::PrReady);
    }

    #[test]
    fn finalizing_to_failed_always_valid() {
        let mut gr = test_goal_run();
        gr.transition(GoalRunState::Configured).unwrap();
        gr.transition(GoalRunState::Running).unwrap();
        gr.transition(GoalRunState::Finalizing {
            exit_code: 0,
            finalize_started_at: chrono::Utc::now(),
            run_pid: None,
        })
        .unwrap();
        gr.transition(GoalRunState::Failed {
            reason: "timeout".to_string(),
        })
        .unwrap();
        assert!(matches!(gr.state, GoalRunState::Failed { .. }));
    }

    #[test]
    fn finalizing_serialization_round_trip() {
        let mut gr = test_goal_run();
        let start = chrono::Utc::now();
        gr.state = GoalRunState::Finalizing {
            exit_code: 0,
            finalize_started_at: start,
            run_pid: None,
        };
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(json.contains("\"finalizing\""), "state tag missing");
        assert!(json.contains("\"exit_code\""));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            restored.state,
            GoalRunState::Finalizing { exit_code: 0, .. }
        ));
    }

    #[test]
    fn finalizing_display() {
        let state = GoalRunState::Finalizing {
            exit_code: 0,
            finalize_started_at: chrono::Utc::now(),
            run_pid: None,
        };
        assert_eq!(state.to_string(), "finalizing");
    }

    #[test]
    fn heartbeat_required_defaults_false() {
        let gr = test_goal_run();
        assert!(!gr.heartbeat_required);
        let json = serde_json::to_string_pretty(&gr).unwrap();
        // False value is skipped (skip_serializing_if)
        assert!(!json.contains("heartbeat_required"));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(!restored.heartbeat_required);
    }

    #[test]
    fn heartbeat_required_serialization_round_trip() {
        let mut gr = test_goal_run();
        gr.heartbeat_required = true;
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(json.contains("\"heartbeat_required\""));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(restored.heartbeat_required);
    }

    #[test]
    fn agent_pid_backward_compat_deserialization() {
        // JSON without agent_pid field should deserialize to None.
        let gr = test_goal_run();
        assert!(gr.agent_pid.is_none());
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(!json.contains("agent_pid"));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert!(restored.agent_pid.is_none());
    }

    #[test]
    fn agent_pid_serialization_round_trip() {
        let mut gr = test_goal_run();
        gr.agent_pid = Some(12345);
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(json.contains("\"agent_pid\""));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.agent_pid, Some(12345));
    }

    #[test]
    fn tag_field_serialization_round_trip() {
        let mut gr = test_goal_run();
        gr.tag = Some("my-goal-01".to_string());
        let json = serde_json::to_string_pretty(&gr).unwrap();
        assert!(json.contains("\"tag\""));
        let restored: GoalRun = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.tag, Some("my-goal-01".to_string()));
    }

    // ── sanitize_title tests ─────────────────────────────────────────────────

    #[test]
    fn title_strips_ansi_codes() {
        let raw = "\x1b[32mGreen title\x1b[0m";
        assert_eq!(sanitize_title(raw), "Green title");
    }

    #[test]
    fn title_strips_osc_ansi_codes() {
        // OSC hyperlink sequence.
        let raw = "\x1b]8;;https://example.com\x07link text\x1b]8;;\x07";
        assert_eq!(sanitize_title(raw), "link text");
    }

    #[test]
    fn title_collapses_whitespace() {
        let raw = "Fix  the\t  auth\n\nbug";
        assert_eq!(sanitize_title(raw), "Fix the auth bug");
    }

    #[test]
    fn title_collapses_mixed_control_and_whitespace() {
        let raw = "title\r\nwith\nnewlines\r";
        assert_eq!(sanitize_title(raw), "title with newlines");
    }

    #[test]
    fn title_never_exceeds_max_length() {
        let long = "x".repeat(600);
        let result = sanitize_title(&long);
        // Max 500 chars + '…' suffix
        assert!(
            result.chars().count() <= 501,
            "len={}",
            result.chars().count()
        );
        assert!(result.ends_with('…'));
    }

    #[test]
    fn title_under_limit_not_truncated() {
        let short = "Short title";
        assert_eq!(sanitize_title(short), "Short title");
        assert!(!sanitize_title(short).ends_with('…'));
    }

    #[test]
    fn title_sanitized_on_goal_run_new() {
        let gr = GoalRun::new(
            "\x1b[31mRed Title\x1b[0m  with  spaces",
            "objective",
            "agent",
            PathBuf::from("/tmp/staging"),
            PathBuf::from("/tmp/store"),
        );
        assert_eq!(gr.title, "Red Title with spaces");
    }

    #[test]
    fn title_plain_text_unchanged() {
        assert_eq!(sanitize_title("Fix auth bug"), "Fix auth bug");
    }

    #[test]
    fn new_goal_run_defaults_experiment_fields_to_none() {
        let goal = GoalRun::new(
            "title",
            "objective",
            "agent",
            PathBuf::from("/tmp/ws"),
            PathBuf::from("/tmp/store"),
        );
        assert_eq!(goal.experiment_id, None);
        assert_eq!(goal.experiment_arm, None);
        assert_eq!(goal.experiment_pair_id, None);
        assert_eq!(goal.experiment_overrides, None);
        assert_eq!(goal.workflow, None);
        assert!(!goal.auto_cancel_after_draft);
    }
}
