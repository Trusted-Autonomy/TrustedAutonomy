// tools/draft.rs — Draft/PR package MCP tool handlers.

use std::sync::{Arc, Mutex};

use chrono::Utc;
use rmcp::model::*;
use rmcp::ErrorData as McpError;

use ta_goal::{GoalRunState, TaEvent};
use ta_policy::auto_approve::{self, DraftInfo};

use crate::server::{DraftToolParams, GatewayState, GoalIdParams, PrBuildParams};
use crate::validation::parse_uuid;

pub fn handle_pr_build(
    state: &Arc<Mutex<GatewayState>>,
    params: PrBuildParams,
) -> Result<CallToolResult, McpError> {
    let mut state = state
        .lock()
        .map_err(|e| McpError::internal_error(format!("lock poisoned: {}", e), None))?;
    let goal_run_id = parse_uuid(&params.goal_run_id)?;

    let goal = state
        .goal_store
        .get(goal_run_id)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .ok_or_else(|| {
            McpError::invalid_params(format!("goal not found: {}", goal_run_id), None)
        })?;

    // Task 4b review fix (redesign): a paired cost-experiment shadow goal's
    // draft must never sit at `PrReady` waiting for a human review that will
    // never come, and its `GoalRun` must never be closed from here (see the
    // module-level doc comment on `shadow_experiment_no_review_response`).
    // Bail out before doing any of the real PR-package work: there is
    // nothing here for the shadow arm to gain from it.
    if goal.auto_cancel_after_draft {
        return shadow_experiment_no_review_response(goal_run_id);
    }

    let connector = state.connectors.get(&goal_run_id).ok_or_else(|| {
        McpError::invalid_params(
            format!("no active connector for goal: {}", goal_run_id),
            None,
        )
    })?;

    let mut pr_package = connector
        .build_pr_package(&goal.title, &goal.objective, &params.summary, &params.title)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;

    // Merge external actions captured for review into the PR package (v0.13.4).
    // Agents that called ta_external_action with policy=review have their captured
    // actions stored in state.pending_actions. Include them here so they surface
    // in `ta draft view` alongside file changes.
    if let Some(actions) = state.pending_actions.get(&goal_run_id) {
        pr_package
            .changes
            .pending_actions
            .extend(actions.iter().cloned());
    }

    // Populate design alternatives if provided (v0.9.5).
    if let Some(alts) = &params.alternatives {
        pr_package.summary.alternatives_considered = alts
            .iter()
            .map(|a| ta_changeset::DesignAlternative {
                option: a.option.clone(),
                rationale: a.rationale.clone(),
                chosen: a.chosen,
            })
            .collect();
    }

    let package_id = pr_package.package_id;

    let mut updated_goal = goal;
    updated_goal.pr_package_id = Some(package_id);

    state
        .save_pr_package(pr_package)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;

    // Transition goal to PrReady.
    updated_goal
        .transition(GoalRunState::PrReady)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;
    state
        .goal_store
        .save(&updated_goal)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;

    state.event_dispatcher.dispatch(&TaEvent::PrReady {
        goal_run_id,
        pr_package_id: package_id,
        summary: params.summary,
        timestamp: Utc::now(),
    });

    // Emit DraftBuilt event to FsEventStore (v0.9.4.1).
    {
        use ta_events::{EventEnvelope, EventStore, FsEventStore};
        let events_dir = state.config.workspace_root.join(".ta").join("events");
        let event_store = FsEventStore::new(&events_dir);
        let artifact_count = state
            .pr_packages
            .get(&package_id)
            .map(|p| p.changes.artifacts.len())
            .unwrap_or(0);
        let event = ta_events::SessionEvent::DraftBuilt {
            goal_id: goal_run_id,
            draft_id: package_id,
            artifact_count,
            title: String::new(),
        };
        if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
            tracing::warn!("Failed to persist DraftBuilt event: {}", e);
        }
    }

    let response = serde_json::json!({
        "pr_package_id": package_id.to_string(),
        "goal_run_id": goal_run_id.to_string(),
        "state": "pr_ready",
        "message": "PR package built. Awaiting human review via `ta pr view` / `ta pr approve`.",
    });
    Ok(CallToolResult::success(vec![Content::json(response)
        .map_err(|e| {
            McpError::internal_error(e.to_string(), None)
        })?]))
}

/// Response returned instead of the normal `PrReady` flow when an MCP
/// draft/PR tool call is reached by a paired cost-experiment shadow goal
/// (`GoalRun.auto_cancel_after_draft`, Task 4b).
///
/// Redesigned from the previous review-fix round (which built a full
/// `close_shadow_experiment_pr_package` here that closed the goal
/// mid-session): closing a shadow goal from an MCP call can never carry real
/// token-cost data, since `GoalRun::input_tokens`/`output_tokens` are only
/// populated by `ta run` after the agent process has fully exited
/// (`apps/ta-cli/src/commands/run.rs`), which is always *after* any MCP tool
/// call the agent makes mid-session. Closing here would permanently strand
/// the goal with a zero-cost `VelocityEntry`, defeating the whole point of
/// the experiment.
///
/// Instead, this leaves the goal exactly where it is (`Running`/
/// `Finalizing`, not terminal) and tells the agent no review is needed. The
/// CLI's post-agent-exit flow (`ta run` -> `ta draft build` ->
/// `apps/ta-cli/src/commands/draft.rs`'s `auto_cancel_shadow_experiment_goal`)
/// is the sole place that ever closes a shadow goal and records its
/// `VelocityEntry`, since it is the only call site that runs after real
/// token counts exist.
fn shadow_experiment_no_review_response(
    goal_run_id: uuid::Uuid,
) -> Result<CallToolResult, McpError> {
    let response = serde_json::json!({
        "goal_run_id": goal_run_id.to_string(),
        "shadow_experiment": true,
        "message": "this is a paired cost-experiment shadow run; no review needed, \
                     the goal will close automatically once the agent session ends",
    });
    Ok(CallToolResult::success(vec![Content::json(response)
        .map_err(|e| {
            McpError::internal_error(e.to_string(), None)
        })?]))
}

pub fn handle_pr_status(
    state: &Arc<Mutex<GatewayState>>,
    params: GoalIdParams,
) -> Result<CallToolResult, McpError> {
    let state = state
        .lock()
        .map_err(|e| McpError::internal_error(format!("lock poisoned: {}", e), None))?;
    let goal_run_id = parse_uuid(&params.goal_run_id)?;

    let goal = state
        .goal_store
        .get(goal_run_id)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .ok_or_else(|| {
            McpError::invalid_params(format!("goal not found: {}", goal_run_id), None)
        })?;

    let pr_status = if let Some(pkg_id) = goal.pr_package_id {
        if let Some(pkg) = state.pr_packages.get(&pkg_id) {
            serde_json::json!({
                "pr_package_id": pkg_id.to_string(),
                "status": format!("{:?}", pkg.status),
                "artifacts": pkg.changes.artifacts.len(),
            })
        } else {
            serde_json::json!({
                "pr_package_id": pkg_id.to_string(),
                "status": "unknown",
            })
        }
    } else {
        serde_json::json!({
            "status": "no_pr_package",
            "message": "No PR package has been built yet. Use ta_pr_build first.",
        })
    };

    let response = serde_json::json!({
        "goal_run_id": goal_run_id.to_string(),
        "goal_state": goal.state.to_string(),
        "pr": pr_status,
    });
    Ok(CallToolResult::success(vec![Content::json(response)
        .map_err(|e| {
            McpError::internal_error(e.to_string(), None)
        })?]))
}

pub fn handle_draft(
    state: &Arc<Mutex<GatewayState>>,
    params: DraftToolParams,
) -> Result<CallToolResult, McpError> {
    // `submit` may run verification commands for minutes; it manages the lock
    // itself so every other gateway call keeps being served meanwhile.
    if params.action == "submit" {
        return handle_draft_submit(state, &params);
    }
    let mut state = state
        .lock()
        .map_err(|e| McpError::internal_error(format!("lock poisoned: {}", e), None))?;

    match params.action.as_str() {
        "build" => handle_draft_build(&mut state, &params),
        "status" => handle_draft_status(&state, &params),
        "list" => handle_draft_list(&state),
        _ => Err(McpError::invalid_params(
            format!(
                "unknown action '{}'. Expected: build, submit, status, list",
                params.action
            ),
            None,
        )),
    }
}

fn handle_draft_build(
    state: &mut GatewayState,
    params: &DraftToolParams,
) -> Result<CallToolResult, McpError> {
    let goal_run_id = parse_uuid(
        params
            .goal_run_id
            .as_deref()
            .ok_or_else(|| McpError::invalid_params("goal_run_id required for build", None))?,
    )?;
    let summary = params
        .summary
        .as_deref()
        .unwrap_or("Changes from macro goal sub-task");

    let goal = state
        .goal_store
        .get(goal_run_id)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .ok_or_else(|| {
            McpError::invalid_params(format!("goal not found: {}", goal_run_id), None)
        })?;

    let connector = state.connectors.get(&goal_run_id).ok_or_else(|| {
        McpError::invalid_params(
            format!("no active connector for goal: {}", goal_run_id),
            None,
        )
    })?;

    // Bug C fix: when a plan phase is linked, use the phase's **Goal**: description
    // as `summary_why` rather than the goal's objective (which is often just a repeat
    // of the title). Fall back to objective when no phase is set or the description
    // cannot be extracted.
    let summary_why = {
        let phase_goal = goal.plan_phase.as_deref().and_then(|phase_id| {
            let plan_path = state.config.workspace_root.join("PLAN.md");
            extract_phase_goal_description(&plan_path, phase_id)
        });
        // Also detect placeholder: if objective equals the goal title exactly,
        // prefer the phase description when available.
        let obj_is_placeholder =
            goal.objective.is_empty() || goal.objective.trim() == goal.title.trim();
        match phase_goal {
            Some(desc)
                if !desc.is_empty() && (obj_is_placeholder || !goal.objective.is_empty()) =>
            {
                desc
            }
            _ if goal.objective.is_empty() => goal.title.clone(),
            _ => goal.objective.clone(),
        }
    };
    let mut pr_package = connector
        .build_pr_package(&goal.title, &goal.objective, summary, &summary_why)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;

    // Merge external actions captured for review (v0.13.4).
    if let Some(actions) = state.pending_actions.get(&goal_run_id) {
        pr_package
            .changes
            .pending_actions
            .extend(actions.iter().cloned());
    }

    let package_id = pr_package.package_id;
    state
        .save_pr_package(pr_package)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;

    // Emit DraftBuilt event to FsEventStore (v0.9.4.1).
    {
        use ta_events::{EventEnvelope, EventStore, FsEventStore};
        let events_dir = state.config.workspace_root.join(".ta").join("events");
        let event_store = FsEventStore::new(&events_dir);
        let artifact_count = state
            .pr_packages
            .get(&package_id)
            .map(|p| p.changes.artifacts.len())
            .unwrap_or(0);
        let event = ta_events::SessionEvent::DraftBuilt {
            goal_id: goal_run_id,
            draft_id: package_id,
            artifact_count,
            title: String::new(),
        };
        if let Err(e) = event_store.append(&EventEnvelope::new(event)) {
            tracing::warn!("Failed to persist DraftBuilt event: {}", e);
        }
    }

    let response = serde_json::json!({
        "draft_id": package_id.to_string(),
        "goal_run_id": goal_run_id.to_string(),
        "status": "built",
        "message": "Draft built. Call ta_draft with action: 'submit' to send for review.",
    });
    Ok(CallToolResult::success(vec![Content::json(response)
        .map_err(|e| {
            McpError::internal_error(e.to_string(), None)
        })?]))
}

/// Lines added plus removed across the draft's file artifacts, measured by
/// comparing each file in the goal's staging copy with the source project.
/// Auto-approval size limits (`max_lines_changed`) are checked against this.
/// A path that cannot be a plain relative path is not read.
fn measure_lines_changed(
    pkg: &ta_changeset::DraftPackage,
    goal: &ta_goal::GoalRun,
    project_root: &std::path::Path,
) -> usize {
    let source = goal.source_dir.as_deref().unwrap_or(project_root);
    let read = |base: &std::path::Path, rel: &std::path::Path| -> String {
        std::fs::read(base.join(rel))
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    };
    pkg.changes
        .artifacts
        .iter()
        .filter_map(|a| a.resource_uri.strip_prefix("fs://workspace/"))
        .map(std::path::Path::new)
        .filter(|rel| {
            rel.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        })
        .map(|rel| {
            ta_policy::constitution_v2::changed_lines(
                &read(source, rel),
                &read(&goal.workspace_path, rel),
            )
        })
        .sum()
}

/// Evaluate a submitted draft against the layered constitution (v2) through the
/// constitution entry point. `None` means the constitution has no v2 rule and the
/// caller applies the legacy policy decision. A constitution that fails to load or
/// a draft whose origin cannot be established returns a denial (human review).
fn constitution_gate_for_submit(
    state: &GatewayState,
    goal: &ta_goal::GoalRun,
    pkg_id: uuid::Uuid,
    policy: &ta_policy::PolicyDocument,
) -> Option<auto_approve::AutoApproveDecision> {
    use crate::constitution_gate as gate;
    let root = &state.config.workspace_root;
    let pkg = state.pr_packages.get(&pkg_id)?;
    let workflow = ta_submit::WorkflowConfig::load_or_default(&root.join(".ta/workflow.toml"));
    let draft_id = pkg_id.to_string();
    let funnel = gate::load_funnel(root, &workflow, &draft_id);
    let stored = gate::cache_lookup(root);
    let params = gate::GateParams {
        project_root: root,
        draft_id: draft_id.clone(),
        goal_id: goal.goal_run_id,
        goal_origin: goal.origin.clone(),
        agent_id: goal.agent_id.clone(),
        plan_phase: goal.plan_phase.clone(),
        lines_changed: measure_lines_changed(pkg, goal, root),
        policy,
    };
    let mut outcome = gate::run_gate(&params, pkg, &funnel, None, &stored);
    // Only a draft the evaluator actually looked at (not an H9 refusal) is worth
    // an independent conversation review.
    let looked_at = outcome
        .record
        .as_ref()
        .is_some_and(|r| r.evaluation.is_some());
    if looked_at {
        if let Ok(views) = &funnel {
            if let Some(review) = gate::run_conversation_review(
                root,
                &workflow,
                pkg,
                goal.goal_run_id,
                &goal.agent_id,
                views,
                &stored,
            ) {
                outcome = gate::run_gate(&params, pkg, &funnel, Some(&review), &stored);
            }
        }
    }
    if let Some(record) = &outcome.record {
        gate::record_gate(root, record);
    }
    outcome.decision
}

/// Everything `submit` needs after the verification commands ran.
struct SubmitPrepared {
    goal: ta_goal::GoalRun,
    goal_run_id: uuid::Uuid,
    pkg_id: uuid::Uuid,
    artifact_count: usize,
    decision: Option<auto_approve::AutoApproveDecision>,
    auto_apply: bool,
    git_commit: bool,
    /// Present only when auto-approve was granted and the policy requires
    /// verification commands.
    verify_plan: Option<VerifyPlan>,
}

enum SubmitStep {
    Respond(CallToolResult),
    Continue(Box<SubmitPrepared>),
}

/// Owned copy of everything the verification commands need, so they can run with
/// the gateway state lock released.
struct VerifyPlan {
    conditions: ta_policy::document::AutoApproveConditions,
    staging: std::path::PathBuf,
    project_root: std::path::PathBuf,
    state_dir: Option<std::path::PathBuf>,
    user_home: Option<std::path::PathBuf>,
    env: std::collections::HashMap<String, String>,
    goal_id: String,
}

fn lock_state(
    state: &Arc<Mutex<GatewayState>>,
) -> Result<std::sync::MutexGuard<'_, GatewayState>, McpError> {
    state
        .lock()
        .map_err(|e| McpError::internal_error(format!("lock poisoned: {}", e), None))
}

/// `ta_draft` submit in three steps: decide under the lock, run the verification
/// commands with the lock released, then record the outcome under the lock again.
fn handle_draft_submit(
    state_arc: &Arc<Mutex<GatewayState>>,
    params: &DraftToolParams,
) -> Result<CallToolResult, McpError> {
    let mut guard = lock_state(state_arc)?;
    let prepared = match submit_prepare(&mut guard, params)? {
        SubmitStep::Respond(response) => return Ok(response),
        SubmitStep::Continue(prepared) => *prepared,
    };
    let verification = match prepared.verify_plan.as_ref() {
        Some(plan) => {
            drop(guard);
            let result = run_verification(plan, ta_runtime::verify_sandbox::detect_provider());
            guard = lock_state(state_arc)?;
            Some(result)
        }
        None => None,
    };
    submit_finish(&mut guard, prepared, verification)
}

fn submit_prepare(
    state: &mut GatewayState,
    params: &DraftToolParams,
) -> Result<SubmitStep, McpError> {
    let goal_run_id = parse_uuid(
        params
            .goal_run_id
            .as_deref()
            .ok_or_else(|| McpError::invalid_params("goal_run_id required for submit", None))?,
    )?;

    let mut goal = state
        .goal_store
        .get(goal_run_id)
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .ok_or_else(|| {
            McpError::invalid_params(format!("goal not found: {}", goal_run_id), None)
        })?;

    // Task 4b review fix (redesign): `ta_draft` with action:"submit" is a
    // third path that reaches the same `Running -> PrReady` transition as
    // `ta_pr_build` (see `shadow_experiment_no_review_response`'s doc comment
    // for why a shadow goal must never be closed or advanced toward PrReady
    // from here). Bail out before touching state or dispatching any event.
    if goal.auto_cancel_after_draft {
        return shadow_experiment_no_review_response(goal_run_id).map(SubmitStep::Respond);
    }

    let goal_id_str = goal_run_id.to_string();
    let package_id = goal.pr_package_id.or_else(|| {
        state
            .pr_packages
            .values()
            .filter(|p| p.goal.goal_id == goal_id_str)
            .max_by_key(|p| p.created_at)
            .map(|p| p.package_id)
    });

    match package_id {
        Some(pkg_id) => {
            if goal.state == GoalRunState::Running {
                goal.pr_package_id = Some(pkg_id);
                goal.transition(GoalRunState::PrReady)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?;
                state
                    .goal_store
                    .save(&goal)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?;
            }

            state.event_dispatcher.dispatch(&TaEvent::PrReady {
                goal_run_id,
                pr_package_id: pkg_id,
                summary: "Macro goal draft submitted for review".to_string(),
                timestamp: Utc::now(),
            });

            let artifact_count = state
                .pr_packages
                .get(&pkg_id)
                .map(|p| p.changes.artifacts.len())
                .unwrap_or(0);

            // v0.10.15: --require-review bypasses auto-approve entirely.
            let require_review = params.require_review.unwrap_or(false);

            // v0.9.8.1: Check auto-approval before routing to ReviewChannel.
            let auto_approve_decision = if require_review {
                tracing::info!(
                    draft_id = %pkg_id,
                    goal_id = %goal_run_id,
                    "auto-approve skipped: require_review flag set"
                );
                None
            } else {
                let policy_path = state.config.workspace_root.join(".ta/policy.yaml");
                let policy_doc: Option<ta_policy::PolicyDocument> =
                    std::fs::read_to_string(&policy_path)
                        .ok()
                        .and_then(|content| serde_yaml::from_str(&content).ok());

                // Constitution v2 rules go first: they are consulted through the
                // one constitution entry point, and when the constitution has no
                // v2 rule the legacy policy.yaml decision below stands unchanged.
                let default_doc = ta_policy::PolicyDocument::default();
                let gate = constitution_gate_for_submit(
                    state,
                    &goal,
                    pkg_id,
                    policy_doc.as_ref().unwrap_or(&default_doc),
                );
                if let Some(decision) = gate {
                    Some(decision)
                } else if let Some(doc) = policy_doc {
                    let changed_paths: Vec<String> = state
                        .pr_packages
                        .get(&pkg_id)
                        .map(|p| {
                            p.changes
                                .artifacts
                                .iter()
                                .map(|a| a.resource_uri.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    let lines_changed = state
                        .pr_packages
                        .get(&pkg_id)
                        .map(|p| measure_lines_changed(p, &goal, &state.config.workspace_root))
                        .unwrap_or(0);
                    let draft_info = DraftInfo {
                        changed_paths,
                        lines_changed,
                        plan_phase: goal.plan_phase.clone(),
                        agent_id: goal.agent_id.clone(),
                        origin: goal.origin.clone(),
                    };
                    Some(auto_approve::should_auto_approve_draft(&draft_info, &doc))
                } else {
                    None
                }
            };

            let (auto_apply, git_commit, verify_plan) = match &auto_approve_decision {
                Some(auto_approve::AutoApproveDecision::Approved { .. }) => {
                    approved_submit_settings(state, &goal)
                }
                _ => (false, false, None),
            };

            Ok(SubmitStep::Continue(Box::new(SubmitPrepared {
                goal,
                goal_run_id,
                pkg_id,
                artifact_count,
                decision: auto_approve_decision,
                auto_apply,
                git_commit,
                verify_plan,
            })))
        }
        None => {
            let response = serde_json::json!({
                "error": "no_draft",
                "message": "No draft package found. Call ta_draft with action: 'build' first.",
            });
            Ok(SubmitStep::Respond(CallToolResult::success(vec![
                Content::json(response)
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?,
            ])))
        }
    }
}

/// `(auto_apply, git_commit, verification plan)` for a draft the policy approved.
/// Uses the agent-merged config, so a per-agent override can only tighten.
fn approved_submit_settings(
    state: &GatewayState,
    goal: &ta_goal::GoalRun,
) -> (bool, bool, Option<VerifyPlan>) {
    let root = &state.config.workspace_root;
    let policy_path = root.join(".ta/policy.yaml");
    let Some(doc) = std::fs::read_to_string(&policy_path).ok().and_then(|c| {
        match serde_yaml::from_str::<ta_policy::PolicyDocument>(&c) {
            Ok(doc) => Some(doc),
            Err(e) => {
                tracing::warn!(
                    path = %policy_path.display(),
                    error = %e,
                    "the policy file could not be read, so this draft cannot be auto-approved \
                     and goes to human review; fix the entry named in the error \
                     (verify_allow_hosts entries must be host names, never `*`)"
                );
                None
            }
        }
    }) else {
        return (false, false, None);
    };
    let cfg = auto_approve::effective_draft_config(&doc, &goal.agent_id).into_owned();
    let conditions = cfg.conditions;
    if !conditions.require_tests_pass && !conditions.require_clean_clippy {
        return (cfg.auto_apply, cfg.git_commit, None);
    }
    let env = crate::chat_launch::read_env(root);
    let plan = VerifyPlan {
        conditions,
        staging: goal.workspace_path.clone(),
        project_root: root.clone(),
        state_dir: env.state_dir.clone(),
        user_home: env.home.clone(),
        env: std::env::vars().collect(),
        goal_id: goal.goal_run_id.to_string(),
    };
    (cfg.auto_apply, cfg.git_commit, Some(plan))
}

/// Run the test and lint commands the policy requires. `Ok` carries the audit
/// reasons; `Err` the reason auto-approve is declined (the draft then goes to
/// human review). Commands run inside the OS sandbox of `provider`; with no usable
/// sandbox nothing runs and the draft is declined, unless the owner set
/// `verify_unsandboxed`.
fn run_verification(
    plan: &VerifyPlan,
    provider: ta_runtime::SandboxProvider,
) -> Result<Vec<String>, String> {
    use ta_runtime::verify_sandbox::{run_sandboxed, run_unsandboxed, VerifyRequest};

    let c = &plan.conditions;
    let mut reasons = Vec::new();
    let steps = [
        (c.require_tests_pass, &c.test_command, "require_tests_pass"),
        (
            c.require_clean_clippy,
            &c.lint_command,
            "require_clean_clippy",
        ),
    ];
    for (required, command, label) in steps {
        if !required {
            continue;
        }
        let req = VerifyRequest {
            command,
            staging: &plan.staging,
            project_root: &plan.project_root,
            state_dir: plan.state_dir.as_deref(),
            user_home: plan.user_home.as_deref(),
            inherited_env: &plan.env,
            allow_hosts: &c.verify_allow_hosts,
            limits: ta_runtime::verify_sandbox::VerifyLimits::new(
                std::time::Duration::from_secs(c.verify_idle_timeout_secs.max(1)),
                std::time::Duration::from_secs(c.verify_max_secs.max(1)),
            ),
            prefetch: c.verify_prefetch,
            goal_id: &plan.goal_id,
        };
        tracing::info!(
            command = command.as_str(),
            step = label,
            idle_timeout_secs = req.limits.idle_timeout.as_secs(),
            max_secs = req.limits.max_duration.as_secs(),
            sandboxed = !c.verify_unsandboxed,
            goal_id = plan.goal_id.as_str(),
            "auto-approve verification starting; the command is stopped only after the idle \
             limit without progress (or the absolute ceiling)"
        );
        let (outcome, mode) = if c.verify_unsandboxed {
            tracing::warn!(
                command = command.as_str(),
                "verify_unsandboxed is set: running agent-written code from the draft \
                 WITHOUT the OS sandbox, with the daemon's full environment and network"
            );
            (run_unsandboxed(&req), "UNSANDBOXED")
        } else {
            (run_sandboxed(&req, provider.clone()), "sandboxed")
        };
        if outcome.passed() {
            reasons.push(format!("{label}: '{command}' passed ({mode})"));
        } else {
            let why = outcome.failure_reason(command);
            tracing::warn!(
                command = command.as_str(),
                reason = why.as_str(),
                "auto-approve verification did not pass"
            );
            return Err(format!("{label}: {why}"));
        }
    }
    Ok(reasons)
}

/// Record the outcome: auto-approve (with the verification reasons) or fall
/// through to human review.
fn submit_finish(
    state: &mut GatewayState,
    prepared: SubmitPrepared,
    verification: Option<Result<Vec<String>, String>>,
) -> Result<CallToolResult, McpError> {
    let SubmitPrepared {
        goal,
        goal_run_id,
        pkg_id,
        artifact_count,
        decision: mut auto_approve_decision,
        auto_apply,
        git_commit,
        verify_plan: _,
    } = prepared;
    let mut verification_reasons = Vec::new();
    match verification {
        Some(Ok(reasons)) => verification_reasons = reasons,
        Some(Err(blocker)) => {
            tracing::info!(
                draft_id = %pkg_id,
                "auto-approve denied: verification commands did not pass"
            );
            auto_approve_decision = Some(auto_approve::AutoApproveDecision::Denied {
                blockers: vec![blocker],
            });
        }
        None => {}
    }

    if let Some(auto_approve::AutoApproveDecision::Approved { ref mut reasons }) =
        auto_approve_decision
    {
        reasons.extend(verification_reasons);
        {
            // Auto-approved by policy — skip ReviewChannel.
            state.event_dispatcher.dispatch(&TaEvent::PrApproved {
                goal_run_id,
                pr_package_id: pkg_id,
                approved_by: "policy:auto".to_string(),
                timestamp: Utc::now(),
            });
            state
                .event_dispatcher
                .dispatch(&TaEvent::draft_auto_approved(
                    &pkg_id.to_string(),
                    goal_run_id,
                    reasons.clone(),
                    auto_apply,
                ));

            // v0.10.15 Item 8: Write audit trail entry for auto-approved draft.
            {
                let agent_id = state.resolve_agent_id();
                let reasoning = ta_audit::DecisionReasoning {
                    alternatives: vec![ta_audit::Alternative {
                        description: "Route to human review".to_string(),
                        score: None,
                        rejected_reason: "All auto-approve conditions met".to_string(),
                    }],
                    rationale: format!("Auto-approved: {}", reasons.join("; ")),
                    applied_principles: vec!["auto-approve-policy".to_string()],
                };
                let mut audit_event =
                    ta_audit::AuditEvent::new(&agent_id, ta_audit::AuditAction::AutoApproval)
                        .with_target(format!("draft://{}", pkg_id))
                        .with_caller_mode(state.caller_mode.as_str())
                        .with_goal_run_id(goal_run_id)
                        .with_reasoning(reasoning)
                        .with_metadata(serde_json::json!({
                            "draft_id": pkg_id.to_string(),
                            "reasons": reasons,
                            "auto_apply": auto_apply,
                        }));
                if let Err(e) = state.audit_log.append(&mut audit_event) {
                    tracing::warn!("failed to write auto-approval audit entry: {}", e);
                }
            }

            tracing::info!(
                draft_id = %pkg_id,
                goal_id = %goal_run_id,
                "Draft auto-approved by policy: {:?}",
                reasons,
            );

            if goal.is_macro {
                if let Ok(Some(mut g)) = state.goal_store.get(goal_run_id) {
                    if g.state == GoalRunState::PrReady {
                        let _ = g.transition(GoalRunState::Running);
                        let _ = state.goal_store.save(&g);
                    }
                }
            }

            // v0.10.15 Item 5: Auto-apply if configured.
            // Copies staged files from the goal's staging directory to the source.
            let mut auto_applied = false;
            if auto_apply {
                let target_dir = state.config.workspace_root.clone();
                let staging_dir = goal.workspace_path.clone();
                if let Some(pkg) = state.pr_packages.get(&pkg_id) {
                    let mut applied_count = 0;
                    for artifact in &pkg.changes.artifacts {
                        let bare_path = artifact
                            .resource_uri
                            .strip_prefix("fs://workspace/")
                            .unwrap_or(&artifact.resource_uri);
                        let staged_path = staging_dir.join(bare_path);
                        let target_path = target_dir.join(bare_path);
                        if staged_path.exists() {
                            if let Some(parent) = target_path.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            if std::fs::copy(&staged_path, &target_path).is_ok() {
                                applied_count += 1;
                            }
                        }
                    }
                    tracing::info!(
                        draft_id = %pkg_id,
                        files = applied_count,
                        git_commit = git_commit,
                        "auto-apply: applied {} files to {}",
                        applied_count,
                        target_dir.display()
                    );
                    auto_applied = applied_count > 0;
                }
            }

            let mut response = serde_json::json!({
                "draft_id": pkg_id.to_string(),
                "goal_run_id": goal_run_id.to_string(),
                "status": "auto_approved",
                "decision": "approved",
                "approved_by": "policy:auto",
                "reasons": reasons,
                "message": "Draft auto-approved by policy. All conditions met.",
            });
            if auto_applied {
                response["auto_applied"] = serde_json::json!(true);
            }
            return Ok(CallToolResult::success(vec![Content::json(response)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?]));
        }
    }

    // Not auto-approved, so a person decides. This connection can neither ask
    // for that decision nor receive it: the gateway's stdin and stdout are the
    // MCP transport, and nothing here waits on a review channel. The draft is
    // already `PendingReview` on disk (`.ta/pr_packages/<id>.json`) and `PrReady`
    // went to the event log above, which is where `ta draft approve`, the Studio
    // and the Wayfinder attention queue find it.
    if let Some(auto_approve::AutoApproveDecision::Denied { ref blockers }) = auto_approve_decision
    {
        tracing::info!(
            draft_id = %pkg_id,
            "Draft auto-approval denied, leaving it pending for human review: {:?}",
            blockers,
        );
    }
    tracing::info!(
        draft_id = %pkg_id,
        goal_id = %goal_run_id,
        artifacts = artifact_count,
        "Draft submitted; pending human review"
    );

    let mut response = serde_json::json!({
        "draft_id": pkg_id.to_string(),
        "goal_run_id": goal_run_id.to_string(),
        "status": "pending_human_review",
        "decision": "pending",
        "artifacts": artifact_count,
        "how_to_approve": format!(
            "A person approves this outside this connection: run `ta draft approve {pkg_id}` in a \
             terminal, or approve it in the Studio or from the Wayfinder attention queue."
        ),
        "message": "Draft submitted and waiting for human review. This call does not wait for a \
                    decision and nothing on this connection can approve the draft. Use ta_draft \
                    with action: 'status' to check on it.",
    });
    // Observability: say why auto-approve did not apply (e.g. H9's
    // "auto-approve refused: origin=cos"), not only that it didn't.
    if let Some(auto_approve::AutoApproveDecision::Denied { ref blockers }) = auto_approve_decision
    {
        response["auto_approve_blockers"] = serde_json::json!(blockers);
    }
    Ok(CallToolResult::success(vec![Content::json(response)
        .map_err(|e| {
            McpError::internal_error(e.to_string(), None)
        })?]))
}

/// A draft as it stands now: its status, artifact count and goal.
struct DraftSnapshot {
    status: String,
    artifacts: usize,
    goal_id: String,
}

/// Look a draft up as it stands now. `.ta/pr_packages/<id>.json` is
/// authoritative: a person approves, denies or applies a draft from another
/// process (`ta draft approve`, the Studio, the daemon), which rewrites that
/// file but not this server's in-memory copy. The in-memory copy answers only
/// when the file is missing or unreadable.
fn draft_snapshot(state: &GatewayState, id: uuid::Uuid) -> Option<DraftSnapshot> {
    let path = state.config.pr_packages_dir.join(format!("{id}.json"));
    let on_disk = std::fs::read_to_string(&path).ok().and_then(|json| {
        serde_json::from_str::<ta_changeset::draft_package::DraftPackage>(&json).ok()
    });
    let pkg = match on_disk.as_ref() {
        Some(pkg) => pkg,
        None => state.pr_packages.get(&id)?,
    };
    Some(DraftSnapshot {
        status: format!("{:?}", pkg.status),
        artifacts: pkg.changes.artifacts.len(),
        goal_id: pkg.goal.goal_id.clone(),
    })
}

fn handle_draft_status(
    state: &GatewayState,
    params: &DraftToolParams,
) -> Result<CallToolResult, McpError> {
    let draft_id = parse_uuid(
        params
            .draft_id
            .as_deref()
            .or(params.goal_run_id.as_deref())
            .ok_or_else(|| {
                McpError::invalid_params("draft_id or goal_run_id required for status", None)
            })?,
    )?;

    if let Some(snapshot) = draft_snapshot(state, draft_id) {
        let response = serde_json::json!({
            "draft_id": draft_id.to_string(),
            "status": snapshot.status,
            "artifacts": snapshot.artifacts,
        });
        Ok(CallToolResult::success(vec![Content::json(response)
            .map_err(|e| {
                McpError::internal_error(e.to_string(), None)
            })?]))
    } else if let Ok(Some(goal)) = state.goal_store.get(draft_id) {
        let pr_status = if let Some(pkg_id) = goal.pr_package_id {
            if let Some(snapshot) = draft_snapshot(state, pkg_id) {
                serde_json::json!({
                    "draft_id": pkg_id.to_string(),
                    "status": snapshot.status,
                    "artifacts": snapshot.artifacts,
                })
            } else {
                serde_json::json!({ "status": "unknown" })
            }
        } else {
            serde_json::json!({
                "status": "no_draft",
                "message": "No draft built yet.",
            })
        };
        Ok(CallToolResult::success(vec![Content::json(pr_status)
            .map_err(|e| {
                McpError::internal_error(e.to_string(), None)
            })?]))
    } else {
        Err(McpError::invalid_params(
            format!("not found: {}", draft_id),
            None,
        ))
    }
}

fn handle_draft_list(state: &GatewayState) -> Result<CallToolResult, McpError> {
    // v0.9.5.1: Merge in-memory packages with on-disk packages.
    // Drafts built by a different process (e.g., `ta run --headless` subprocess)
    // only exist on disk — the orchestrator's in-memory map won't have them.
    let mut seen_ids = std::collections::HashSet::new();
    let mut packages: Vec<serde_json::Value> = Vec::new();
    for id in state.pr_packages.keys() {
        if let Some(snapshot) = draft_snapshot(state, *id) {
            seen_ids.insert(*id);
            packages.push(serde_json::json!({
                "draft_id": id.to_string(),
                "status": snapshot.status,
                "artifacts": snapshot.artifacts,
                "goal_id": snapshot.goal_id,
            }));
        }
    }

    // Scan disk for packages not already in memory.
    let disk_dir = state.config.pr_packages_dir.clone();
    if disk_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&disk_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "json") {
                    if let Ok(json) = std::fs::read_to_string(&path) {
                        if let Ok(pkg) =
                            serde_json::from_str::<ta_changeset::draft_package::DraftPackage>(&json)
                        {
                            if !seen_ids.contains(&pkg.package_id) {
                                packages.push(serde_json::json!({
                                    "draft_id": pkg.package_id.to_string(),
                                    "status": format!("{:?}", pkg.status),
                                    "artifacts": pkg.changes.artifacts.len(),
                                    "goal_id": &pkg.goal.goal_id,
                                    "source": "disk",
                                }));
                            }
                        }
                    }
                }
            }
        }
    }

    let response = serde_json::json!({ "drafts": packages, "count": packages.len() });
    Ok(CallToolResult::success(vec![Content::json(response)
        .map_err(|e| {
            McpError::internal_error(e.to_string(), None)
        })?]))
}

// ── Bug C fix helper ──────────────────────────────────────────────────────────

/// Extract the `**Goal**:` description for a given plan phase ID from PLAN.md.
///
/// Searches for the phase section header (e.g. `### v0.13.1.2 —`), then looks
/// for the first `**Goal**:` line within that section. Returns `None` when the
/// file cannot be read, the phase is not found, or no `**Goal**:` line exists.
fn extract_phase_goal_description(plan_path: &std::path::Path, phase_id: &str) -> Option<String> {
    let content = std::fs::read_to_string(plan_path).ok()?;

    // Find the line that introduces the section for this phase.
    // Phase headers look like: `### v0.13.1.2 — Release Completeness...`
    let phase_header_marker = format!("### {}", phase_id);
    let phase_start = content
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains(&phase_header_marker))
        .map(|(i, _)| i)?;

    // Scan forward from the phase header until we hit the next `###` section
    // or end of file, looking for a `**Goal**:` line.
    for line in content.lines().skip(phase_start + 1) {
        // Stop at the next phase header.
        if line.starts_with("### ") {
            break;
        }
        // Match `**Goal**: <description>` (with or without leading whitespace).
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("**Goal**:") {
            let desc = rest.trim().to_string();
            if !desc.is_empty() {
                return Some(desc);
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_phase_goal_description_finds_goal_line() {
        let plan = "\
### v0.13.1.2 — Release Completeness & Cross-Platform Launch Fix
<!-- status: pending -->
**Goal**: Fix two classes of critical bugs: missing ta-daemon and silent PR failure.

#### Items
1. [ ] Item one
";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PLAN.md");
        std::fs::write(&path, plan).unwrap();
        let result = extract_phase_goal_description(&path, "v0.13.1.2");
        assert_eq!(
            result,
            Some(
                "Fix two classes of critical bugs: missing ta-daemon and silent PR failure."
                    .to_string()
            )
        );
    }

    #[test]
    fn extract_phase_goal_description_stops_at_next_section() {
        let plan = "\
### v0.13.1.2 — Phase A
<!-- status: pending -->

### v0.13.2 — Phase B
**Goal**: This is phase B's goal.
";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PLAN.md");
        std::fs::write(&path, plan).unwrap();
        // Phase A has no **Goal** line — should return None.
        let result = extract_phase_goal_description(&path, "v0.13.1.2");
        assert_eq!(result, None);
    }

    #[test]
    fn extract_phase_goal_description_returns_none_for_missing_phase() {
        let plan = "### v0.13.2 — Some Phase\n**Goal**: Something.\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PLAN.md");
        std::fs::write(&path, plan).unwrap();
        let result = extract_phase_goal_description(&path, "v0.99.0");
        assert_eq!(result, None);
    }

    // ── Task 4b review-fix: shadow goals never transition via MCP ──────────

    use ta_goal::GoalRun;

    fn make_state(root: &std::path::Path) -> std::sync::Arc<std::sync::Mutex<GatewayState>> {
        let mut config = crate::config::GatewayConfig::for_project(root);
        config.credential_vault_use_keychain = false;
        let state = GatewayState::new(config).expect("state init failed");
        std::sync::Arc::new(std::sync::Mutex::new(state))
    }

    /// Insert a `GoalRun` directly into `state`'s goal store, tagged as a
    /// paired cost-experiment shadow goal (`auto_cancel_after_draft: true`).
    fn make_shadow_goal(state: &GatewayState, root: &std::path::Path) -> uuid::Uuid {
        let mut goal = GoalRun::new(
            "Shadow goal",
            "Shadow objective",
            "claude-code",
            root.join(".ta/staging/shadow"),
            root.join(".ta/goals"),
        );
        goal.auto_cancel_after_draft = true;
        let goal_run_id = goal.goal_run_id;
        state.goal_store.save(&goal).unwrap();
        goal_run_id
    }

    /// Returns whether `.ta/events.jsonl` contains a `pr_ready` event.
    /// The file may not exist at all if nothing was ever dispatched.
    fn events_log_contains_pr_ready(root: &std::path::Path) -> bool {
        let events_log = root.join(".ta").join("events.jsonl");
        match std::fs::read_to_string(&events_log) {
            Ok(content) => content.contains("\"pr_ready\""),
            Err(_) => false,
        }
    }

    #[test]
    fn pr_build_on_shadow_goal_does_not_transition_or_dispatch_pr_ready() {
        let dir = tempfile::tempdir().unwrap();
        let state_arc = make_state(dir.path());
        let goal_run_id = {
            let state = state_arc.lock().unwrap();
            make_shadow_goal(&state, dir.path())
        };

        let params = PrBuildParams {
            goal_run_id: goal_run_id.to_string(),
            title: "Shadow draft".to_string(),
            summary: "Shadow changes".to_string(),
            alternatives: None,
        };

        let result = handle_pr_build(&state_arc, params).unwrap();
        assert!(!result.is_error.unwrap_or(false));

        // The response tells the agent this is a shadow run needing no review.
        let text = format!("{:?}", result.content);
        assert!(
            text.contains("shadow_experiment"),
            "response should flag shadow_experiment: {text}"
        );
        assert!(
            text.contains("no review needed"),
            "response should explain no review is needed: {text}"
        );

        // The goal itself must never have moved off its original state:
        // `ta_pr_build` must not transition a shadow goal toward PrReady,
        // let alone close it.
        let state = state_arc.lock().unwrap();
        let goal = state.goal_store.get(goal_run_id).unwrap().unwrap();
        assert_eq!(
            goal.state,
            GoalRunState::Created,
            "shadow goal's state must be left untouched by ta_pr_build"
        );
        assert!(goal.pr_package_id.is_none());

        // No PrReady event should have been dispatched.
        assert!(
            !events_log_contains_pr_ready(dir.path()),
            "ta_pr_build must not dispatch a PrReady event for a shadow goal"
        );
    }

    #[test]
    fn draft_submit_on_shadow_goal_does_not_transition_or_dispatch_pr_ready() {
        let dir = tempfile::tempdir().unwrap();
        let state_arc = make_state(dir.path());
        let goal_run_id = {
            let state = state_arc.lock().unwrap();
            make_shadow_goal(&state, dir.path())
        };

        let params = DraftToolParams {
            action: "submit".to_string(),
            goal_run_id: Some(goal_run_id.to_string()),
            summary: None,
            draft_id: None,
            require_review: None,
        };

        let result = handle_draft(&state_arc, params).unwrap();
        assert!(!result.is_error.unwrap_or(false));

        let text = format!("{:?}", result.content);
        assert!(
            text.contains("shadow_experiment"),
            "response should flag shadow_experiment: {text}"
        );
        assert!(
            text.contains("no review needed"),
            "response should explain no review is needed: {text}"
        );

        let state = state_arc.lock().unwrap();
        let goal = state.goal_store.get(goal_run_id).unwrap().unwrap();
        assert_eq!(
            goal.state,
            GoalRunState::Created,
            "shadow goal's state must be left untouched by ta_draft submit"
        );

        assert!(
            !events_log_contains_pr_ready(dir.path()),
            "ta_draft submit must not dispatch a PrReady event for a shadow goal"
        );
    }

    /// Submit a draft whose only change is `content` at `a.txt`, under a policy
    /// that auto-approves drafts changing at most `max_lines` lines. Returns the
    /// submit response JSON.
    fn submit_with_line_limit(content: &str, max_lines: usize) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let state_arc = make_state(dir.path());
        let mut doc = ta_policy::PolicyDocument::default();
        doc.defaults.auto_approve.drafts.enabled = true;
        doc.defaults
            .auto_approve
            .drafts
            .conditions
            .max_lines_changed = Some(max_lines);
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta/policy.yaml"),
            serde_yaml::to_string(&doc).unwrap(),
        )
        .unwrap();
        let goal_run_id = {
            let mut state = state_arc.lock().unwrap();
            let goal = state.start_goal("t", "o", "test-agent").unwrap();
            state
                .connectors
                .get_mut(&goal.goal_run_id)
                .unwrap()
                .write_patch("a.txt", content.as_bytes())
                .unwrap();
            goal.goal_run_id
        };
        for action in ["build", "submit"] {
            let result = handle_draft(
                &state_arc,
                DraftToolParams {
                    action: action.to_string(),
                    goal_run_id: Some(goal_run_id.to_string()),
                    summary: Some("line limit".to_string()),
                    draft_id: None,
                    require_review: None,
                },
            )
            .unwrap_or_else(|e| panic!("ta_draft {action} failed: {}", e.message));
            if action == "submit" {
                let text = match &result.content[0].raw {
                    rmcp::model::RawContent::Text(t) => t.text.clone(),
                    other => panic!("unexpected content: {other:?}"),
                };
                return serde_json::from_str(&text).unwrap();
            }
        }
        unreachable!()
    }

    #[test]
    fn draft_over_max_lines_changed_is_not_auto_approved() {
        let big: String = (0..40).map(|i| format!("line {i}\n")).collect();
        let response = submit_with_line_limit(&big, 5);
        assert_ne!(response["status"], "auto_approved", "{response}");
        assert_eq!(response["status"], "pending_human_review", "{response}");
        assert!(
            response["auto_approve_blockers"]
                .to_string()
                .contains("max_lines_changed"),
            "the refusal must name the limit: {response}"
        );
    }

    #[test]
    fn draft_within_max_lines_changed_is_still_auto_approved() {
        let response = submit_with_line_limit("one\ntwo\n", 5);
        assert_eq!(response["status"], "auto_approved", "{response}");
    }

    /// Call `ta_draft` and return the JSON it answered with.
    fn draft_call(
        state_arc: &std::sync::Arc<std::sync::Mutex<GatewayState>>,
        action: &str,
        goal_run_id: Option<uuid::Uuid>,
        draft_id: Option<uuid::Uuid>,
    ) -> serde_json::Value {
        let result = handle_draft(
            state_arc,
            DraftToolParams {
                action: action.to_string(),
                goal_run_id: goal_run_id.map(|id| id.to_string()),
                summary: Some("pending".to_string()),
                draft_id: draft_id.map(|id| id.to_string()),
                require_review: None,
            },
        )
        .unwrap_or_else(|e| panic!("ta_draft {action} failed: {}", e.message));
        let text = match &result.content[0].raw {
            rmcp::model::RawContent::Text(t) => t.text.clone(),
            other => panic!("unexpected content: {other:?}"),
        };
        serde_json::from_str(&text).unwrap()
    }

    /// Build and submit a draft in a project with no policy, so nothing can
    /// auto-approve it. `config_yaml` is written to `.ta/config.yaml` first when
    /// given. Returns the project dir (kept alive), the state, the goal and the
    /// submit response.
    fn submit_with_no_policy(
        config_yaml: Option<&str>,
    ) -> (
        tempfile::TempDir,
        std::sync::Arc<std::sync::Mutex<GatewayState>>,
        uuid::Uuid,
        serde_json::Value,
    ) {
        let dir = tempfile::tempdir().unwrap();
        if let Some(yaml) = config_yaml {
            std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
            std::fs::write(dir.path().join(".ta/config.yaml"), yaml).unwrap();
        }
        let state_arc = make_state(dir.path());
        let goal_run_id = {
            let mut state = state_arc.lock().unwrap();
            let goal = state.start_goal("t", "o", "test-agent").unwrap();
            state
                .connectors
                .get_mut(&goal.goal_run_id)
                .unwrap()
                .write_patch("a.txt", b"one\n")
                .unwrap();
            goal.goal_run_id
        };
        draft_call(&state_arc, "build", Some(goal_run_id), None);
        let submitted = draft_call(&state_arc, "submit", Some(goal_run_id), None);
        (dir, state_arc, goal_run_id, submitted)
    }

    #[test]
    fn a_draft_the_policy_does_not_approve_is_pending_human_review_and_says_how_to_approve() {
        let (dir, _state, goal_run_id, submitted) = submit_with_no_policy(None);
        assert_eq!(submitted["status"], "pending_human_review", "{submitted}");
        assert_eq!(submitted["decision"], "pending", "{submitted}");
        assert_eq!(
            submitted["goal_run_id"],
            goal_run_id.to_string(),
            "{submitted}"
        );
        let draft_id = submitted["draft_id"].as_str().unwrap().to_string();
        let how = submitted["how_to_approve"].as_str().unwrap();
        assert!(
            how.contains(&format!("ta draft approve {draft_id}")),
            "{how}"
        );
        assert!(how.contains("Studio"), "{how}");
        assert!(how.contains("Wayfinder attention queue"), "{how}");
        // The draft waits on disk, where the CLI, Studio and attention queue read it.
        let on_disk = dir.path().join(format!(".ta/pr_packages/{draft_id}.json"));
        assert!(matches!(
            ta_changeset::read_draft_status(&on_disk),
            Some(ta_changeset::DraftStatus::PendingReview)
        ));
    }

    /// `channels.review` in `.ta/config.yaml` picks how a terminal flow collects a
    /// decision. The MCP server used to build that channel, so `type: auto-approve`
    /// approved every draft the policy had not approved, with no policy check and
    /// no verification. It must not be able to decide anything.
    #[test]
    fn a_configured_auto_approve_review_channel_cannot_approve_a_draft_over_mcp() {
        let (_dir, _state, _goal, submitted) =
            submit_with_no_policy(Some("channels:\n  review:\n    type: auto-approve\n"));
        assert_eq!(submitted["status"], "pending_human_review", "{submitted}");
        assert_eq!(submitted["decision"], "pending", "{submitted}");
    }

    /// A person approves with `ta draft approve`, the Studio or the daemon: another
    /// process rewrites `.ta/pr_packages/<id>.json`. `ta_draft status` and `list`
    /// must report that, not the copy this server cached when it built the draft,
    /// or an agent polling for the decision would wait forever.
    #[test]
    fn status_and_list_report_an_approval_made_by_another_process() {
        let (dir, state_arc, _goal, submitted) = submit_with_no_policy(None);
        let draft_id: uuid::Uuid = submitted["draft_id"].as_str().unwrap().parse().unwrap();
        let status = draft_call(&state_arc, "status", None, Some(draft_id));
        assert_eq!(status["status"], "PendingReview", "{status}");

        let path = dir.path().join(format!(".ta/pr_packages/{draft_id}.json"));
        let mut pkg: ta_changeset::DraftPackage =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        pkg.status = ta_changeset::DraftStatus::Approved {
            approved_by: "human:test".to_string(),
            approved_at: Utc::now(),
        };
        std::fs::write(&path, serde_json::to_string_pretty(&pkg).unwrap()).unwrap();

        let status = draft_call(&state_arc, "status", None, Some(draft_id));
        assert!(
            status["status"].as_str().unwrap().starts_with("Approved"),
            "status still reports the cached copy: {status}"
        );
        let listed = draft_call(&state_arc, "list", None, None);
        let entry = listed["drafts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["draft_id"] == draft_id.to_string())
            .unwrap_or_else(|| panic!("draft missing from list: {listed}"));
        assert!(
            entry["status"].as_str().unwrap().starts_with("Approved"),
            "list still reports the cached copy: {entry}"
        );
    }

    // ── Verification commands: lock, timeout, sandbox ───────────────────────

    /// A shell command that creates `started` in its working directory (the
    /// staging copy) and then runs `unix_rest` under `sh -c` or `win_rest` under
    /// `cmd.exe /C` (the shell the verifier uses on each host). `ping -n N`
    /// stands in for `sleep N-1`: `timeout` refuses redirected stdin.
    fn started_then(unix_rest: &str, win_rest: &str) -> String {
        if cfg!(windows) {
            format!("type nul > started && {win_rest}")
        } else {
            format!("touch started; {unix_rest}")
        }
    }

    /// A command that creates the file `path` and exits 0.
    fn touch_command(path: &std::path::Path) -> String {
        if cfg!(windows) {
            format!("type nul > \"{}\"", path.display())
        } else {
            format!("touch {}", path.display())
        }
    }

    /// Submit a draft under auto-approve with `require_tests_pass` and the given
    /// conditions applied. `on_started` runs on the calling thread once the
    /// test command has created `<workspace>/started`, while submit is still
    /// running on another thread.
    fn submit_with_verification(
        configure: impl FnOnce(&mut ta_policy::document::AutoApproveConditions),
        on_started: impl FnOnce(&std::sync::Arc<std::sync::Mutex<GatewayState>>),
    ) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let state_arc = make_state(dir.path());
        let mut doc = ta_policy::PolicyDocument::default();
        doc.defaults.auto_approve.drafts.enabled = true;
        let conditions = &mut doc.defaults.auto_approve.drafts.conditions;
        conditions.require_tests_pass = true;
        configure(conditions);
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta/policy.yaml"),
            serde_yaml::to_string(&doc).unwrap(),
        )
        .unwrap();
        let goal_run_id = {
            let mut state = state_arc.lock().unwrap();
            let goal = state.start_goal("t", "o", "test-agent").unwrap();
            state
                .connectors
                .get_mut(&goal.goal_run_id)
                .unwrap()
                .write_patch("a.txt", b"one\n")
                .unwrap();
            goal.goal_run_id
        };
        let call = |action: &str| {
            handle_draft(
                &state_arc,
                DraftToolParams {
                    action: action.to_string(),
                    goal_run_id: Some(goal_run_id.to_string()),
                    summary: Some("verify".to_string()),
                    draft_id: None,
                    require_review: None,
                },
            )
            .unwrap_or_else(|e| panic!("ta_draft {action} failed: {}", e.message))
        };
        call("build");
        let staging = {
            let state = state_arc.lock().unwrap();
            state
                .goal_store
                .get(goal_run_id)
                .unwrap()
                .unwrap()
                .workspace_path
        };
        let submitter = state_arc.clone();
        let handle = std::thread::spawn(move || {
            handle_draft(
                &submitter,
                DraftToolParams {
                    action: "submit".to_string(),
                    goal_run_id: Some(goal_run_id.to_string()),
                    summary: None,
                    draft_id: None,
                    require_review: None,
                },
            )
            .unwrap()
        });
        let started = staging.join("started");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !started.exists() && std::time::Instant::now() < deadline && !handle.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if started.exists() {
            on_started(&state_arc);
        }
        let result = handle.join().unwrap();
        let text = match &result.content[0].raw {
            rmcp::model::RawContent::Text(t) => t.text.clone(),
            other => panic!("unexpected content: {other:?}"),
        };
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn verification_commands_run_without_holding_the_state_lock() {
        let lock_was_free = std::sync::atomic::AtomicBool::new(false);
        let response = submit_with_verification(
            |c| {
                c.test_command = started_then("sleep 2", "ping -n 3 127.0.0.1 >nul");
                c.verify_unsandboxed = true;
            },
            |state| {
                // The test command is mid-run: another gateway call must get in.
                lock_was_free.store(
                    state.try_lock().is_ok(),
                    std::sync::atomic::Ordering::SeqCst,
                );
            },
        );
        assert!(
            lock_was_free.load(std::sync::atomic::Ordering::SeqCst),
            "the gateway state lock was held while the verification command ran"
        );
        assert_eq!(response["status"], "auto_approved", "{response}");
    }

    #[test]
    fn silent_verification_command_is_stopped_after_the_idle_limit_and_says_why() {
        let started = std::time::Instant::now();
        let response = submit_with_verification(
            |c| {
                c.test_command = started_then("sleep 30", "ping -n 31 127.0.0.1 >nul");
                c.verify_unsandboxed = true;
                c.verify_idle_timeout_secs = 1;
            },
            |_| {},
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(15));
        assert_ne!(response["status"], "auto_approved", "{response}");
        let blockers = response["auto_approve_blockers"].to_string();
        assert!(blockers.contains("no progress for 1s"), "{blockers}");
        assert!(blockers.contains("verify_idle_timeout_secs"), "{blockers}");
    }

    #[test]
    fn verification_command_that_never_stops_printing_hits_the_ceiling() {
        let started = std::time::Instant::now();
        let response = submit_with_verification(
            |c| {
                c.test_command = started_then(
                    "while true; do echo busy; sleep 0.1; done",
                    "for /L %i in (1,1,1000) do (@echo busy & @ping -n 2 127.0.0.1 >nul)",
                );
                c.verify_unsandboxed = true;
                c.verify_idle_timeout_secs = 60;
                c.verify_max_secs = 1;
            },
            |_| {},
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(15));
        assert_ne!(response["status"], "auto_approved", "{response}");
        let blockers = response["auto_approve_blockers"].to_string();
        assert!(blockers.contains("verify_max_secs"), "{blockers}");
        assert!(blockers.contains("busy"), "{blockers}");
    }

    #[test]
    fn failing_verification_command_declines_auto_approve() {
        let response = submit_with_verification(
            |c| {
                c.test_command = if cfg!(windows) {
                    "echo broken-test-output & exit 1".to_string()
                } else {
                    "echo broken-test-output; exit 1".to_string()
                };
                c.verify_unsandboxed = true;
            },
            |_| {},
        );
        assert_ne!(response["status"], "auto_approved", "{response}");
        let blockers = response["auto_approve_blockers"].to_string();
        assert!(blockers.contains("broken-test-output"), "{blockers}");
    }

    fn plan_for(
        dir: &std::path::Path,
        configure: impl FnOnce(&mut ta_policy::document::AutoApproveConditions),
    ) -> VerifyPlan {
        let staging = dir.join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let mut conditions = ta_policy::document::AutoApproveConditions {
            require_tests_pass: true,
            ..Default::default()
        };
        configure(&mut conditions);
        VerifyPlan {
            conditions,
            staging,
            project_root: dir.join("proj"),
            state_dir: None,
            user_home: None,
            env: std::collections::HashMap::from([(
                "PATH".to_string(),
                if cfg!(windows) {
                    std::env::var("PATH").unwrap_or_default()
                } else {
                    "/usr/bin:/bin".to_string()
                },
            )]),
            goal_id: "g1".to_string(),
        }
    }

    #[test]
    fn without_a_sandbox_verification_is_declined_and_nothing_runs() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let plan = plan_for(dir.path(), |c| {
            c.test_command = touch_command(&marker);
        });
        let err = run_verification(&plan, ta_runtime::SandboxProvider::None).unwrap_err();
        assert!(err.contains("no usable OS sandbox"), "{err}");
        assert!(err.contains("verify_unsandboxed"), "{err}");
        assert!(!marker.exists(), "the command ran without a sandbox");
    }

    #[test]
    fn unsandboxed_opt_out_runs_the_command_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let plan = plan_for(dir.path(), |c| {
            c.test_command = touch_command(&marker);
            c.verify_unsandboxed = true;
        });
        let reasons = run_verification(&plan, ta_runtime::SandboxProvider::None).unwrap();
        assert!(marker.exists());
        assert!(reasons[0].contains("UNSANDBOXED"), "{reasons:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sandboxed_verification_does_not_see_the_callers_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let mut plan = plan_for(dir.path(), |c| {
            c.test_command = "test \"$TA_TEST_SECRET\" = '' && echo ok > wrote".to_string();
        });
        plan.env
            .insert("TA_TEST_SECRET".to_string(), "sentinel".to_string());
        let provider = ta_runtime::verify_sandbox::detect_provider();
        match run_verification(&plan, provider) {
            Ok(reasons) => {
                assert!(reasons[0].contains("sandboxed"), "{reasons:?}");
                assert!(plan.staging.join("wrote").exists());
            }
            Err(e) if e.contains("sandbox_apply") || e.contains("Operation not permitted") => {
                assert!(
                    std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() != Ok("1"),
                    "{e}"
                );
                eprintln!("SKIP: sandbox-exec cannot run here: {e}");
            }
            Err(e) => panic!("{e}"),
        }
    }
}
