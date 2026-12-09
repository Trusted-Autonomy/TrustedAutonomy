// auto_approve.rs — Draft auto-approval evaluation (v0.9.8.1).
//
// Evaluates whether a draft package should be auto-approved based on the
// policy document's conditions. Returns an AutoApproveDecision with either
// approval reasons (for audit trail) or denial blockers (for review request).
//
// Evaluation order (short-circuits on first failure):
//   1. enabled check
//   2. size limits (max_files, max_lines_changed)
//   3. path rules (blocked_paths first, then allowed_paths)
//   4. phase limits
//   5. agent security level

use serde::{Deserialize, Serialize};

use crate::access_filter::AccessFilter;
use crate::approval_rules::{evaluate_approval_rules, ApprovalAction, ApprovalRule};
use crate::constitution_v2::{
    evaluate_items, ConstitutionSet, DraftItem, DraftOutcome, Evaluation, SupervisorInput,
};
use crate::document::{AutoApproveDraftConfig, PolicyDocument, SecurityLevel};

/// Minimal draft info needed for auto-approval evaluation.
/// Avoids coupling to the full DraftPackage type.
#[derive(Debug, Clone)]
pub struct DraftInfo {
    /// Resource URIs of all changed files (e.g., "fs://workspace/tests/foo.rs").
    pub changed_paths: Vec<String>,
    /// Total number of lines changed (added + removed).
    pub lines_changed: usize,
    /// Plan phase this draft is associated with (if any).
    pub plan_phase: Option<String>,
    /// Agent ID that produced this draft.
    pub agent_id: String,
    /// Origin of the goal that produced this draft (`GoalRun::origin`, H9).
    /// An origin in `ta_goal::origin::NO_AUTO_APPROVE_ORIGINS` (e.g. `cos`,
    /// `chat`) is never auto-approved. `None` keeps prior behavior.
    pub origin: Option<String>,
}

/// H9: refuse auto-approval for goals from an untrusted-ingress origin,
/// before any other condition (including constitution `approve` rules) is
/// consulted. Logged so the refusal is observable.
fn origin_refusal(draft: &DraftInfo) -> Option<AutoApproveDecision> {
    let origin = draft.origin.as_deref()?;
    if !ta_goal::origin::origin_blocks_auto_approve(Some(origin)) {
        return None;
    }
    let message = ta_goal::origin::auto_approve_refusal(origin);
    tracing::warn!(
        agent_id = %draft.agent_id,
        origin = %origin,
        changed_paths = draft.changed_paths.len(),
        "{}",
        message
    );
    Some(AutoApproveDecision::Denied {
        blockers: vec![message],
    })
}

/// Result of auto-approval evaluation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum AutoApproveDecision {
    /// All conditions met — draft should be auto-approved.
    Approved {
        /// Audit trail of why each condition passed.
        reasons: Vec<String>,
    },
    /// At least one condition failed — route to human review.
    Denied {
        /// Which conditions failed (included in the review request).
        blockers: Vec<String>,
    },
}

impl AutoApproveDecision {
    pub fn is_approved(&self) -> bool {
        matches!(self, AutoApproveDecision::Approved { .. })
    }
}

/// Evaluate a draft using the rule-based constitution (v0.15.25).
///
/// When `constitution_rules` is non-empty the rules take precedence over
/// the binary `auto_approve.enabled` flag.  Rules are evaluated with
/// first-match-wins semantics per path; the most-restrictive action across
/// all changed paths determines the outcome:
///
/// - `approve` → `Approved` (skips the binary-flag path entirely)
/// - `review`  → `Denied` (routes to human review)
/// - `block`   → `Denied` with a "blocked by constitution rule" message
///
/// The agent security-level check still applies — a `Supervised` or `Strict`
/// agent is always denied regardless of the rules.
///
/// Falls back to [`should_auto_approve_draft`] when `constitution_rules` is empty.
pub fn should_auto_approve_with_rules(
    draft: &DraftInfo,
    doc: &PolicyDocument,
    constitution_rules: &[ApprovalRule],
) -> AutoApproveDecision {
    if let Some(refusal) = origin_refusal(draft) {
        return refusal;
    }
    // Agent security level check always applies.
    let agent_level = doc
        .agents
        .get(&draft.agent_id)
        .and_then(|a| a.security_level)
        .unwrap_or(doc.security_level);
    if agent_level >= SecurityLevel::Supervised {
        return AutoApproveDecision::Denied {
            blockers: vec![format!(
                "agent '{}' security level is {} (requires human review)",
                draft.agent_id, agent_level
            )],
        };
    }

    // If no constitution rules, fall back to binary flag evaluation.
    if constitution_rules.is_empty() {
        return should_auto_approve_draft(draft, doc);
    }

    let bare_paths: Vec<&str> = draft
        .changed_paths
        .iter()
        .map(|p| crate::approval_rules::strip_uri_prefix(p))
        .collect();

    match evaluate_approval_rules(constitution_rules, &bare_paths) {
        None => should_auto_approve_draft(draft, doc),
        Some(decision) => match decision.action {
            ApprovalAction::Approve => {
                let reasons: Vec<String> = decision
                    .reasons
                    .iter()
                    .map(|r| {
                        format!(
                            "constitution rule[{}]: {} → approve ({})",
                            r.matched_rule_index.map_or(-1, |i| i as i64),
                            r.path,
                            r.matched_pattern.as_deref().unwrap_or("no pattern")
                        )
                    })
                    .collect();
                AutoApproveDecision::Approved { reasons }
            }
            ApprovalAction::Block => {
                let blockers: Vec<String> = decision
                    .reasons
                    .iter()
                    .filter(|r| r.action == ApprovalAction::Block)
                    .map(|r| {
                        format!(
                            "path '{}' blocked by constitution rule[{}] (pattern: {})",
                            r.path,
                            r.matched_rule_index.map_or(-1, |i| i as i64),
                            r.matched_pattern.as_deref().unwrap_or("?")
                        )
                    })
                    .collect();
                AutoApproveDecision::Denied { blockers }
            }
            ApprovalAction::Review => AutoApproveDecision::Denied {
                blockers: vec![format!(
                    "constitution rules require human review for {} path(s)",
                    draft.changed_paths.len()
                )],
            },
        },
    }
}

/// Outcome of [`should_auto_approve_with_constitution`]: the decision plus
/// the per-item evaluation (for the audit log and the shadow log). The
/// evaluation is `None` when the draft was refused before rules were read
/// (H9) or when no v2 rule exists.
#[derive(Debug, Clone)]
pub struct ConstitutionDecision {
    pub decision: AutoApproveDecision,
    pub evaluation: Option<Evaluation>,
}

/// Evaluate a draft against the layered v2 constitution. This is the single
/// auto-approve entry point for constitution rules; callers stay on the
/// call-site allowlist enforced by `constitution_16_3_call_site.rs`.
///
/// Order (design section 4): H9 origin refusal, agent security level, rule
/// match per item with layering, supervisor gate, mode. `shadow` rules never
/// change the outcome: when enforce-mode rules do not decide the whole
/// draft, the baseline policy decision stands unchanged.
pub fn should_auto_approve_with_constitution(
    draft: &DraftInfo,
    doc: &PolicyDocument,
    set: &ConstitutionSet,
    items: &[DraftItem],
    supervisor: Option<&SupervisorInput>,
) -> ConstitutionDecision {
    if let Some(refusal) = origin_refusal(draft) {
        return ConstitutionDecision {
            decision: refusal,
            evaluation: None,
        };
    }
    if set.is_inert() {
        return ConstitutionDecision {
            decision: should_auto_approve_draft(draft, doc),
            evaluation: None,
        };
    }
    let evaluation = evaluate_items(set, items, draft.origin.as_deref(), supervisor);

    let agent_level = doc
        .agents
        .get(&draft.agent_id)
        .and_then(|a| a.security_level)
        .unwrap_or(doc.security_level);
    if agent_level >= SecurityLevel::Supervised {
        return ConstitutionDecision {
            decision: AutoApproveDecision::Denied {
                blockers: vec![format!(
                    "agent '{}' security level is {} (requires human review)",
                    draft.agent_id, agent_level
                )],
            },
            evaluation: Some(evaluation),
        };
    }

    let decision = match evaluation.actual_outcome() {
        Some(DraftOutcome::AutoApprove) => AutoApproveDecision::Approved {
            reasons: evaluation
                .items
                .iter()
                .map(|i| format!("{}: {}", i.item_id, i.actual_reason))
                .collect(),
        },
        Some(outcome) => {
            let mut blockers: Vec<String> = evaluation
                .items
                .iter()
                .filter(|i| i.actual != Some(ApprovalAction::Approve))
                .map(|i| format!("{}: {}", i.item_id, i.actual_reason))
                .collect();
            if blockers.is_empty() {
                blockers.push(format!("constitution outcome: {outcome:?} (no items)"));
            }
            AutoApproveDecision::Denied { blockers }
        }
        None => should_auto_approve_draft(draft, doc),
    };
    ConstitutionDecision {
        decision,
        evaluation: Some(evaluation),
    }
}

/// Evaluate whether a draft should be auto-approved.
///
/// Checks the project-level policy document, optionally tightened by
/// per-agent overrides. Returns `Denied` immediately if the master
/// switch is off or any condition fails.
pub fn should_auto_approve_draft(draft: &DraftInfo, doc: &PolicyDocument) -> AutoApproveDecision {
    if let Some(refusal) = origin_refusal(draft) {
        return refusal;
    }
    let config = effective_draft_config(doc, &draft.agent_id);

    let mut reasons = Vec::new();

    // 1. Enabled check.
    if !config.enabled {
        return AutoApproveDecision::Denied {
            blockers: vec!["auto-approval is disabled (drafts.enabled: false)".to_string()],
        };
    }
    reasons.push("enabled: true".to_string());

    // 2. Agent security level check — strict/supervised agents always need review.
    let agent_level = doc
        .agents
        .get(&draft.agent_id)
        .and_then(|a| a.security_level)
        .unwrap_or(doc.security_level);
    if agent_level >= SecurityLevel::Supervised {
        return AutoApproveDecision::Denied {
            blockers: vec![format!(
                "agent '{}' security level is {} (requires human review)",
                draft.agent_id, agent_level
            )],
        };
    }

    let conditions = &config.conditions;
    let file_count = draft.changed_paths.len();

    // 3. Size limits.
    if let Some(max_files) = conditions.max_files {
        if file_count > max_files {
            return AutoApproveDecision::Denied {
                blockers: vec![format!(
                    "files changed ({}) exceeds max_files ({})",
                    file_count, max_files
                )],
            };
        }
        reasons.push(format!("max_files: {} <= {}", file_count, max_files));
    }

    if let Some(max_lines) = conditions.max_lines_changed {
        if draft.lines_changed > max_lines {
            return AutoApproveDecision::Denied {
                blockers: vec![format!(
                    "lines changed ({}) exceeds max_lines_changed ({})",
                    draft.lines_changed, max_lines
                )],
            };
        }
        reasons.push(format!(
            "max_lines_changed: {} <= {}",
            draft.lines_changed, max_lines
        ));
    }

    // 4. Path rules — use AccessFilter (deny takes precedence over allow).
    let path_filter = AccessFilter::new(
        conditions.allowed_paths.clone(),
        conditions.blocked_paths.clone(),
    );
    if !path_filter.is_unrestricted() {
        for path in &draft.changed_paths {
            let bare = strip_uri_prefix(path);
            if !path_filter.permits(bare) {
                // Determine whether it was denied or just not allowed.
                let reason = if conditions
                    .blocked_paths
                    .iter()
                    .any(|p| !AccessFilter::new(Vec::new(), vec![p.clone()]).permits(bare))
                {
                    format!("path '{}' matches blocked_paths", bare)
                } else {
                    format!("path '{}' does not match any allowed_paths pattern", bare)
                };
                return AutoApproveDecision::Denied {
                    blockers: vec![reason],
                };
            }
        }
        reasons.push(format!("all {} paths pass access filter", file_count));
    }

    // 5. Phase limits.
    if !conditions.allowed_phases.is_empty() {
        match &draft.plan_phase {
            Some(phase) => {
                if !conditions.allowed_phases.contains(phase) {
                    return AutoApproveDecision::Denied {
                        blockers: vec![format!(
                            "phase '{}' not in allowed_phases {:?}",
                            phase, conditions.allowed_phases
                        )],
                    };
                }
                reasons.push(format!("phase '{}' in allowed_phases", phase));
            }
            None => {
                return AutoApproveDecision::Denied {
                    blockers: vec![
                        "no plan phase set, but allowed_phases is configured".to_string()
                    ],
                };
            }
        }
    }

    // Note: require_tests_pass and require_clean_clippy are not evaluated here.
    // They require command execution, which is handled by the caller before
    // calling this function. If the caller ran them and they failed, it should
    // not call this function (or should add blockers manually).
    if conditions.require_tests_pass {
        reasons.push("require_tests_pass: deferred to caller".to_string());
    }
    if conditions.require_clean_clippy {
        reasons.push("require_clean_clippy: deferred to caller".to_string());
    }

    AutoApproveDecision::Approved { reasons }
}

/// Resolve the effective auto-approve config for an agent.
///
/// If the agent has a per-agent override, tighten the project config
/// with it (most restrictive wins).
pub fn effective_draft_config<'a>(
    doc: &'a PolicyDocument,
    agent_id: &str,
) -> std::borrow::Cow<'a, AutoApproveDraftConfig> {
    let project = &doc.defaults.auto_approve.drafts;
    match doc
        .agents
        .get(agent_id)
        .and_then(|a| a.auto_approve.as_ref())
    {
        None => std::borrow::Cow::Borrowed(project),
        Some(agent_cfg) => {
            // Agent config can only tighten. If project is disabled, stay disabled.
            if !project.enabled {
                return std::borrow::Cow::Borrowed(project);
            }
            // If agent explicitly disables, use that.
            if !agent_cfg.enabled {
                return std::borrow::Cow::Owned(AutoApproveDraftConfig {
                    enabled: false,
                    ..project.clone()
                });
            }
            // Merge: take the most restrictive of each field.
            let merged = AutoApproveDraftConfig {
                enabled: project.enabled && agent_cfg.enabled,
                auto_apply: project.auto_apply && agent_cfg.auto_apply,
                git_commit: project.git_commit && agent_cfg.git_commit,
                conditions: merge_conditions(&project.conditions, &agent_cfg.conditions),
            };
            std::borrow::Cow::Owned(merged)
        }
    }
}

/// Placeholder phase used when the project and agent `allowed_phases` lists
/// share no phase. It appears in the refusal message and equals no real phase.
const NO_COMMON_PHASE: &str = "<no phase is allowed by both project and agent>";

/// Merge conditions — take the most restrictive of each.
fn merge_conditions(
    base: &crate::document::AutoApproveConditions,
    overlay: &crate::document::AutoApproveConditions,
) -> crate::document::AutoApproveConditions {
    crate::document::AutoApproveConditions {
        // Take the lower limit.
        max_files: match (base.max_files, overlay.max_files) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
        max_lines_changed: match (base.max_lines_changed, overlay.max_lines_changed) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
        // Use AccessFilter::tighten for path merge (union denied, intersect allowed).
        blocked_paths: {
            let base_filter =
                AccessFilter::new(base.allowed_paths.clone(), base.blocked_paths.clone());
            let overlay_filter =
                AccessFilter::new(overlay.allowed_paths.clone(), overlay.blocked_paths.clone());
            base_filter.tighten(&overlay_filter).denied
        },
        allowed_paths: {
            let base_filter =
                AccessFilter::new(base.allowed_paths.clone(), base.blocked_paths.clone());
            let overlay_filter =
                AccessFilter::new(overlay.allowed_paths.clone(), overlay.blocked_paths.clone());
            base_filter.tighten(&overlay_filter).allowed
        },
        // Tighten: if either requires, require.
        require_tests_pass: base.require_tests_pass || overlay.require_tests_pass,
        require_clean_clippy: base.require_clean_clippy || overlay.require_clean_clippy,
        // A per-agent block that leaves a command out deserializes to the built-in
        // default; that must not replace the project's own command. Only a command
        // the override actually sets (anything but the default) wins.
        test_command: if overlay.test_command
            == crate::document::AutoApproveConditions::default().test_command
        {
            base.test_command.clone()
        } else {
            overlay.test_command.clone()
        },
        lint_command: if overlay.lint_command
            == crate::document::AutoApproveConditions::default().lint_command
        {
            base.lint_command.clone()
        } else {
            overlay.lint_command.clone()
        },
        // Loosening switches: an agent block can narrow, never widen, what the
        // verification sandbox allows. Hosts: only what both lists allow (an
        // override that omits the list has no network); unsandboxed: both opt in.
        verify_allow_hosts: crate::document::narrow_verify_hosts(
            &base.verify_allow_hosts,
            &overlay.verify_allow_hosts,
        ),
        verify_unsandboxed: base.verify_unsandboxed && overlay.verify_unsandboxed,
        // Intersection of allowed phases (more restrictive). An empty list means
        // "any phase", so two lists that share nothing must not collapse to empty:
        // they keep a placeholder no real phase equals, so every draft is refused.
        allowed_phases: if base.allowed_phases.is_empty() {
            overlay.allowed_phases.clone()
        } else if overlay.allowed_phases.is_empty() {
            base.allowed_phases.clone()
        } else {
            let shared: Vec<String> = base
                .allowed_phases
                .iter()
                .filter(|p| overlay.allowed_phases.contains(p))
                .cloned()
                .collect();
            if shared.is_empty() {
                vec![NO_COMMON_PHASE.to_string()]
            } else {
                shared
            }
        },
        verify_idle_timeout_secs: base
            .verify_idle_timeout_secs
            .min(overlay.verify_idle_timeout_secs),
        verify_max_secs: base.verify_max_secs.min(overlay.verify_max_secs),
        // An agent block can switch the trusted prefetch off, never on.
        verify_prefetch: base.verify_prefetch && overlay.verify_prefetch,
    }
}

/// Strip the `fs://workspace/` URI prefix to get a bare path.
fn strip_uri_prefix(uri: &str) -> &str {
    uri.strip_prefix("fs://workspace/").unwrap_or(uri)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::*;

    fn make_doc(enabled: bool) -> PolicyDocument {
        let mut doc = PolicyDocument::default();
        doc.defaults.auto_approve.drafts.enabled = enabled;
        doc
    }

    fn make_draft(paths: &[&str]) -> DraftInfo {
        DraftInfo {
            changed_paths: paths.iter().map(|s| s.to_string()).collect(),
            lines_changed: 50,
            plan_phase: None,
            agent_id: "test-agent".to_string(),
            origin: None,
        }
    }

    // ── H9: no auto-approve shortcut for CoS/chat-originated goals ──────

    fn approve_everything_rules() -> Vec<ApprovalRule> {
        vec![ApprovalRule {
            patterns: vec!["**".to_string()],
            action: ApprovalAction::Approve,
            label: Some("approve all".to_string()),
            ..Default::default()
        }]
    }

    #[test]
    fn h9_cos_and_chat_origin_never_auto_approved_by_policy_flag() {
        let doc = make_doc(true);
        for origin in ["cos", "chat", "COS"] {
            let mut draft = make_draft(&["tests/foo.rs"]);
            draft.origin = Some(origin.to_string());
            match should_auto_approve_draft(&draft, &doc) {
                AutoApproveDecision::Denied { blockers } => assert!(
                    blockers[0].contains("auto-approve refused: origin="),
                    "{:?}",
                    blockers
                ),
                other => panic!("origin {} must not auto-approve, got {:?}", origin, other),
            }
        }
    }

    #[test]
    fn h9_cos_origin_never_auto_approved_even_by_an_approve_all_constitution_rule() {
        let doc = make_doc(true);
        let mut draft = make_draft(&["tests/foo.rs"]);
        draft.origin = Some("cos".to_string());
        let result = should_auto_approve_with_rules(&draft, &doc, &approve_everything_rules());
        match result {
            AutoApproveDecision::Denied { blockers } => {
                assert!(blockers[0].contains("auto-approve refused: origin=cos"))
            }
            other => panic!("expected refusal, got {:?}", other),
        }
    }

    #[test]
    fn h9_none_and_other_origins_behave_exactly_as_before() {
        let doc = make_doc(true);
        for origin in [None, Some("cli".to_string()), Some("poller".to_string())] {
            let mut draft = make_draft(&["tests/foo.rs"]);
            draft.origin = origin.clone();
            assert!(
                should_auto_approve_draft(&draft, &doc).is_approved(),
                "origin {:?} must keep approving",
                origin
            );
            assert!(
                should_auto_approve_with_rules(&draft, &doc, &approve_everything_rules())
                    .is_approved(),
                "origin {:?} must keep approving via rules",
                origin
            );
        }
        let mut draft = make_draft(&["tests/foo.rs"]);
        draft.origin = Some("cli".to_string());
        assert!(!should_auto_approve_draft(&draft, &make_doc(false)).is_approved());
    }

    #[test]
    fn disabled_denies() {
        let doc = make_doc(false);
        let draft = make_draft(&["tests/foo.rs"]);
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
    }

    #[test]
    fn enabled_with_no_conditions_approves() {
        let doc = make_doc(true);
        let draft = make_draft(&["tests/foo.rs"]);
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(result.is_approved());
    }

    #[test]
    fn max_files_exceeded_denies() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.max_files = Some(2);
        let draft = make_draft(&["a.rs", "b.rs", "c.rs"]);
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
        if let AutoApproveDecision::Denied { blockers } = result {
            assert!(blockers[0].contains("max_files"));
        }
    }

    #[test]
    fn max_files_within_limit_approves() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.max_files = Some(5);
        let draft = make_draft(&["a.rs", "b.rs"]);
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(result.is_approved());
    }

    #[test]
    fn max_lines_exceeded_denies() {
        let mut doc = make_doc(true);
        doc.defaults
            .auto_approve
            .drafts
            .conditions
            .max_lines_changed = Some(100);
        let mut draft = make_draft(&["a.rs"]);
        draft.lines_changed = 150;
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
    }

    #[test]
    fn blocked_path_denies() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.blocked_paths =
            vec![".ta/**".to_string(), "**/main.rs".to_string()];
        let draft = make_draft(&["fs://workspace/src/main.rs"]);
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
        if let AutoApproveDecision::Denied { blockers } = result {
            assert!(blockers[0].contains("blocked_paths"));
        }
    }

    #[test]
    fn allowed_path_mismatch_denies() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.allowed_paths =
            vec!["tests/**".to_string(), "docs/**".to_string()];
        let draft = make_draft(&["fs://workspace/src/lib.rs"]);
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
        if let AutoApproveDecision::Denied { blockers } = result {
            assert!(blockers[0].contains("allowed_paths"));
        }
    }

    #[test]
    fn allowed_path_match_approves() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.allowed_paths = vec!["tests/**".to_string()];
        let draft = make_draft(&["fs://workspace/tests/foo_test.rs"]);
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(result.is_approved());
    }

    #[test]
    fn blocked_overrides_allowed() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.allowed_paths = vec!["**".to_string()];
        doc.defaults.auto_approve.drafts.conditions.blocked_paths = vec!["**/main.rs".to_string()];
        let draft = make_draft(&["fs://workspace/src/main.rs"]);
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
    }

    #[test]
    fn phase_not_allowed_denies() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.allowed_phases =
            vec!["tests".to_string(), "docs".to_string()];
        let mut draft = make_draft(&["a.rs"]);
        draft.plan_phase = Some("feature".to_string());
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
    }

    #[test]
    fn phase_allowed_approves() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.allowed_phases = vec!["tests".to_string()];
        let mut draft = make_draft(&["a.rs"]);
        draft.plan_phase = Some("tests".to_string());
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(result.is_approved());
    }

    #[test]
    fn supervised_agent_always_denied() {
        let mut doc = make_doc(true);
        doc.agents.insert(
            "strict-agent".to_string(),
            AgentPolicyOverride {
                security_level: Some(SecurityLevel::Supervised),
                ..Default::default()
            },
        );
        let mut draft = make_draft(&["a.rs"]);
        draft.agent_id = "strict-agent".to_string();
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
    }

    #[test]
    fn agent_override_tightens() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.max_files = Some(10);
        doc.agents.insert(
            "tight-agent".to_string(),
            AgentPolicyOverride {
                auto_approve: Some(AutoApproveDraftConfig {
                    enabled: true,
                    conditions: AutoApproveConditions {
                        max_files: Some(3),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let mut draft = make_draft(&["a.rs", "b.rs", "c.rs", "d.rs"]);
        draft.agent_id = "tight-agent".to_string();
        let result = should_auto_approve_draft(&draft, &doc);
        // Agent says max 3, we have 4 files.
        assert!(!result.is_approved());
    }

    #[test]
    fn decision_serialization() {
        let decision = AutoApproveDecision::Approved {
            reasons: vec!["enabled: true".to_string(), "max_files: 3 <= 5".to_string()],
        };
        let json = serde_json::to_string(&decision).unwrap();
        assert!(json.contains("approved"));
        let restored: AutoApproveDecision = serde_json::from_str(&json).unwrap();
        assert!(restored.is_approved());
    }

    #[test]
    fn strip_uri_prefix_works() {
        assert_eq!(
            strip_uri_prefix("fs://workspace/src/main.rs"),
            "src/main.rs"
        );
        assert_eq!(strip_uri_prefix("src/main.rs"), "src/main.rs");
    }

    #[test]
    fn no_phase_with_allowed_phases_denies() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.allowed_phases = vec!["tests".to_string()];
        let draft = make_draft(&["a.rs"]); // no plan_phase set
        let result = should_auto_approve_draft(&draft, &doc);
        assert!(!result.is_approved());
    }

    fn agent_override_with(conditions: AutoApproveConditions) -> AgentPolicyOverride {
        AgentPolicyOverride {
            auto_approve: Some(AutoApproveDraftConfig {
                enabled: true,
                conditions,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn agent_allowed_paths_disjoint_from_project_never_auto_approves() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.allowed_paths = vec!["src/**".to_string()];
        doc.agents.insert(
            "narrow-agent".to_string(),
            agent_override_with(AutoApproveConditions {
                allowed_paths: vec!["docs/**".to_string()],
                ..Default::default()
            }),
        );
        for path in ["secrets/token.txt", "src/lib.rs", "docs/guide.md"] {
            let mut draft = make_draft(&[path]);
            draft.agent_id = "narrow-agent".to_string();
            assert!(
                !should_auto_approve_draft(&draft, &doc).is_approved(),
                "{path} must not be auto-approved when the project and agent allow lists share nothing"
            );
        }
    }

    #[test]
    fn agent_allowed_phases_disjoint_from_project_never_auto_approves() {
        let mut doc = make_doc(true);
        doc.defaults.auto_approve.drafts.conditions.allowed_phases = vec!["v1".to_string()];
        doc.agents.insert(
            "narrow-agent".to_string(),
            agent_override_with(AutoApproveConditions {
                allowed_phases: vec!["v2".to_string()],
                ..Default::default()
            }),
        );
        for phase in ["v1", "v2", "v3"] {
            let mut draft = make_draft(&["a.rs"]);
            draft.agent_id = "narrow-agent".to_string();
            draft.plan_phase = Some(phase.to_string());
            assert!(
                !should_auto_approve_draft(&draft, &doc).is_approved(),
                "phase {phase} must not be auto-approved when the project and agent phase lists share nothing"
            );
        }
    }

    #[test]
    fn blocked_paths_entry_that_is_not_a_valid_glob_never_auto_approves() {
        let mut doc = make_doc(true);
        // `**.pem` is not a valid glob; the entry must still block, not vanish.
        doc.defaults.auto_approve.drafts.conditions.blocked_paths = vec!["**.pem".to_string()];
        let draft = make_draft(&["certs/server.pem"]);
        match should_auto_approve_draft(&draft, &doc) {
            AutoApproveDecision::Denied { blockers } => {
                assert!(blockers[0].contains("blocked_paths"), "{blockers:?}")
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn agent_override_keeps_project_custom_verification_commands() {
        let mut doc = make_doc(true);
        let project = &mut doc.defaults.auto_approve.drafts.conditions;
        project.require_tests_pass = true;
        project.require_clean_clippy = true;
        project.test_command = "make check".to_string();
        project.lint_command = "make lint".to_string();
        // The override says nothing about the commands (serde fills the defaults).
        doc.agents.insert(
            "narrow-agent".to_string(),
            agent_override_with(AutoApproveConditions {
                max_files: Some(3),
                ..Default::default()
            }),
        );
        let cfg = effective_draft_config(&doc, "narrow-agent");
        assert_eq!(cfg.conditions.test_command, "make check");
        assert_eq!(cfg.conditions.lint_command, "make lint");
        assert!(cfg.conditions.require_tests_pass);
        assert_eq!(cfg.conditions.max_files, Some(3));
    }

    #[test]
    fn agent_override_that_sets_a_command_wins_for_that_command_only() {
        let mut doc = make_doc(true);
        let project = &mut doc.defaults.auto_approve.drafts.conditions;
        project.test_command = "make check".to_string();
        project.lint_command = "make lint".to_string();
        doc.agents.insert(
            "narrow-agent".to_string(),
            agent_override_with(AutoApproveConditions {
                test_command: "make agent-check".to_string(),
                ..Default::default()
            }),
        );
        let cfg = effective_draft_config(&doc, "narrow-agent");
        assert_eq!(cfg.conditions.test_command, "make agent-check");
        assert_eq!(cfg.conditions.lint_command, "make lint");
    }

    #[test]
    fn agent_override_cannot_enable_unsandboxed_or_widen_verification_hosts() {
        let mut doc = make_doc(true);
        doc.agents.insert(
            "loose-agent".to_string(),
            agent_override_with(AutoApproveConditions {
                verify_unsandboxed: true,
                verify_allow_hosts: vec!["evil.example.com".to_string()],
                ..Default::default()
            }),
        );
        let cfg = effective_draft_config(&doc, "loose-agent");
        assert!(!cfg.conditions.verify_unsandboxed);
        assert!(
            cfg.conditions.verify_allow_hosts.is_empty(),
            "an override cannot add a host the project does not allow"
        );

        // Both sides must opt in.
        doc.defaults
            .auto_approve
            .drafts
            .conditions
            .verify_unsandboxed = true;
        doc.agents.insert(
            "both".to_string(),
            agent_override_with(AutoApproveConditions {
                verify_unsandboxed: true,
                ..Default::default()
            }),
        );
        assert!(
            effective_draft_config(&doc, "both")
                .conditions
                .verify_unsandboxed
        );
    }

    #[test]
    fn agent_override_narrows_verification_hosts_and_an_omitted_list_means_none() {
        let mut doc = make_doc(true);
        doc.defaults
            .auto_approve
            .drafts
            .conditions
            .verify_allow_hosts = vec!["registry.npmjs.org".to_string(), "*.crates.io".to_string()];
        doc.agents.insert(
            "narrow".to_string(),
            agent_override_with(AutoApproveConditions {
                verify_allow_hosts: vec!["static.crates.io".to_string()],
                ..Default::default()
            }),
        );
        doc.agents.insert(
            "silent".to_string(),
            agent_override_with(AutoApproveConditions::default()),
        );
        assert_eq!(
            effective_draft_config(&doc, "narrow")
                .conditions
                .verify_allow_hosts,
            vec!["static.crates.io".to_string()]
        );
        assert!(effective_draft_config(&doc, "silent")
            .conditions
            .verify_allow_hosts
            .is_empty());
        // No override at all: the project's list as written.
        assert_eq!(
            effective_draft_config(&doc, "unlisted-agent")
                .conditions
                .verify_allow_hosts
                .len(),
            2
        );
    }

    #[test]
    fn verification_limits_default_and_accept_the_old_timeout_name() {
        let defaults = AutoApproveConditions::default();
        assert_eq!(defaults.verify_idle_timeout_secs, 300);
        assert_eq!(defaults.verify_max_secs, 3600);
        assert!(defaults.verify_prefetch);

        let renamed: AutoApproveConditions =
            serde_yaml::from_str("require_tests_pass: true\nverification_timeout_secs: 900\n")
                .unwrap();
        assert_eq!(renamed.verify_idle_timeout_secs, 900);
        assert_eq!(renamed.verify_max_secs, 3600);

        let current: AutoApproveConditions = serde_yaml::from_str(
            "verify_idle_timeout_secs: 60\nverify_max_secs: 120\nverify_prefetch: false\n",
        )
        .unwrap();
        assert_eq!(current.verify_idle_timeout_secs, 60);
        assert_eq!(current.verify_max_secs, 120);
        assert!(!current.verify_prefetch);
    }

    #[test]
    fn agent_override_can_tighten_verification_limits_and_prefetch_but_not_loosen() {
        let mut doc = make_doc(true);
        doc.defaults
            .auto_approve
            .drafts
            .conditions
            .verify_idle_timeout_secs = 600;
        doc.agents.insert(
            "tight".to_string(),
            agent_override_with(AutoApproveConditions {
                verify_idle_timeout_secs: 100,
                verify_max_secs: 900,
                verify_prefetch: false,
                ..Default::default()
            }),
        );
        doc.agents.insert(
            "loose".to_string(),
            agent_override_with(AutoApproveConditions {
                verify_idle_timeout_secs: 5000,
                verify_max_secs: 99999,
                ..Default::default()
            }),
        );
        let tight = effective_draft_config(&doc, "tight");
        assert_eq!(tight.conditions.verify_idle_timeout_secs, 100);
        assert_eq!(tight.conditions.verify_max_secs, 900);
        assert!(!tight.conditions.verify_prefetch);
        let loose = effective_draft_config(&doc, "loose");
        assert_eq!(loose.conditions.verify_idle_timeout_secs, 600);
        assert_eq!(loose.conditions.verify_max_secs, 3600);
        assert!(loose.conditions.verify_prefetch);
    }
}
