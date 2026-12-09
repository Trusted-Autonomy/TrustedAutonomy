// budget_source.rs — where a goal's business-metric budget comes from.
//
// The budget (`ta_policy::business_budget::BudgetGuardrails`: metric, total,
// per-action cap, soft threshold) and its ledger are OPERATOR state. The
// gateway resolves them itself, from state the agent does not author:
//
//   goal id (staging path, `TA_GOAL_ID`, or the gateway's own session record)
//     -> `<project>/.ta/goals/<id>.json`           (`team_session_id`, stamped by `ta run`)
//     -> `<project>/.ta/team-sessions/<sid>/state.json` (`config.budget`, stamped by `ta team-session start`)
//     -> ledger `<project>/.ta/team-sessions/<sid>/budget-ledger.jsonl`
//
// All of it is read under the REAL project root, never the staging copy the
// agent works in. The agent supplies only what it cannot be asked for
// elsewhere: the amount of the action (and a label). Nothing it sends can
// change the guardrails, the total or where the ledger lives.
//
// Fail closed: when a budget is declared for the goal's session, enforcement
// is mandatory. If the budget cannot be resolved (missing or corrupt session
// state, an unidentifiable caller while a budgeted session is active) the
// action is refused with a message that says what to fix.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rmcp::ErrorData as McpError;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use ta_goal::GoalRunStore;
use ta_policy::business_budget::{team_session_ledger_path, BudgetGuardrails};

use crate::server::GatewayState;

/// The budget resolved for one goal from operator-owned state.
#[derive(Debug, Clone)]
pub struct ResolvedBudget {
    pub guardrails: BudgetGuardrails,
    /// Computed by the gateway; never supplied by a caller.
    pub ledger_path: PathBuf,
    pub session_id: String,
}

/// What the goal's operator state says about a budget.
#[derive(Debug, Clone)]
pub enum BudgetSource {
    /// No session budget applies to this goal: the call proceeds as before and
    /// the response says `budget: not_configured`.
    NotConfigured,
    /// A budget is declared: enforcement is mandatory.
    Declared(ResolvedBudget),
}

fn default_action_label() -> String {
    "unlabeled action".to_string()
}

/// The part of a budgeted call the agent still supplies. It deliberately has
/// no guardrails, ledger path or total: unknown keys are rejected, so a call
/// written for the old shape fails loudly instead of being silently ignored.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetActionParams {
    /// Amount this action consumes, in the session budget's metric units.
    /// Required when the goal's session declares a budget (use 0 for an action
    /// that spends nothing); a missing, non-numeric or negative amount is
    /// refused. When the workflow sets `budget.amount_field`, the gateway reads
    /// the amount from the action payload and this value must equal it.
    #[serde(default)]
    pub action_amount: Option<f64>,
    /// Short description of the action, recorded in the ledger. Free text from
    /// the agent: treat it as untrusted.
    #[serde(default = "default_action_label")]
    pub action_label: String,
}

/// Where the amount charged to the budget came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmountSource {
    /// Read by the gateway from the action payload (`budget.amount_field`).
    Payload,
    /// The agent's own declaration (no `amount_field` configured).
    Declared,
}

impl AmountSource {
    fn as_str(self) -> &'static str {
        match self {
            AmountSource::Payload => "payload",
            AmountSource::Declared => "agent_declared",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedAmount {
    pub amount: f64,
    pub source: AmountSource,
}

/// What a call reports about the budget, as the response's `budget` field.
#[derive(Debug, Clone)]
pub enum BudgetReport {
    /// The goal's session declares no budget.
    NotConfigured,
    /// The call never reached the budget check (dry run, review capture, rate
    /// limit, rules refusal, ...).
    NotConsulted,
    /// The budget was enforced for this call.
    Enforced {
        session_id: String,
        metric: String,
        amount: f64,
        amount_source: AmountSource,
    },
}

impl BudgetReport {
    pub fn enforced(resolved: &ResolvedBudget, amount: &ResolvedAmount) -> Self {
        BudgetReport::Enforced {
            session_id: resolved.session_id.clone(),
            metric: resolved.guardrails.metric.clone(),
            amount: amount.amount,
            amount_source: amount.source,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        match self {
            BudgetReport::NotConfigured => serde_json::json!("not_configured"),
            BudgetReport::NotConsulted => serde_json::json!("not_consulted"),
            BudgetReport::Enforced {
                session_id,
                metric,
                amount,
                amount_source,
            } => serde_json::json!({
                "status": "enforced",
                "session": session_id,
                "metric": metric,
                "amount": amount,
                "amount_source": amount_source.as_str(),
            }),
        }
    }
}

/// Adds the `budget` report to a tool result whose first content item is a
/// JSON object. Anything else (a plain-text timeout message, ...) is left
/// untouched.
pub fn attach_report(
    mut result: rmcp::model::CallToolResult,
    report: &BudgetReport,
) -> rmcp::model::CallToolResult {
    use rmcp::model::{Content, RawContent};
    let Some(first) = result.content.first() else {
        return result;
    };
    let RawContent::Text(text) = &first.raw else {
        return result;
    };
    let Ok(serde_json::Value::Object(mut obj)) = serde_json::from_str(&text.text) else {
        return result;
    };
    obj.insert("budget".into(), report.to_json());
    if let Ok(content) = Content::json(serde_json::Value::Object(obj)) {
        result.content[0] = content;
    }
    result
}

/// Agent free text bound for the ledger: control characters become spaces,
/// and the length is capped.
pub fn clean_label(raw: &str) -> String {
    const MAX_CHARS: usize = 200;
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        default_action_label()
    } else {
        cleaned.to_string()
    }
}

// ── Resolution ───────────────────────────────────────────────────────────

/// The minimal slice of a team session's `state.json` the gateway reads. The
/// full type lives in `ta-daemon`, which depends on this crate.
#[derive(Debug, Deserialize)]
struct SessionStateView {
    #[serde(default)]
    status: Option<String>,
    config: SessionConfigView,
}

#[derive(Debug, Deserialize)]
struct SessionConfigView {
    #[serde(default)]
    budget: Option<BudgetGuardrails>,
}

fn session_state_path(project_root: &Path, session_id: &str) -> PathBuf {
    project_root
        .join(".ta")
        .join("team-sessions")
        .join(session_id)
        .join("state.json")
}

fn is_plain_session_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains(['/', '\\', '\0'])
        && !id.contains("..")
}

fn load_session(project_root: &Path, session_id: &str) -> Result<SessionStateView, String> {
    let path = session_state_path(project_root, session_id);
    let raw = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "could not read team session '{session_id}' state at {} ({e}). The goal is linked \
             to this session, so whether a business-metric budget applies cannot be told. \
             Restore the session's state.json (`ta team-session status {session_id}`) or stop \
             the session, then retry",
            path.display()
        )
    })?;
    serde_json::from_str(&raw).map_err(|e| {
        format!(
            "team session '{session_id}' state at {} is unreadable ({e}). The goal is linked to \
             this session, so whether a business-metric budget applies cannot be told. Repair \
             or restore that file, then retry",
            path.display()
        )
    })
}

fn declared(
    project_root: &Path,
    session_id: &str,
    view: SessionStateView,
) -> Result<BudgetSource, String> {
    Ok(match view.config.budget {
        Some(guardrails) => BudgetSource::Declared(ResolvedBudget {
            guardrails,
            ledger_path: team_session_ledger_path(project_root, session_id),
            session_id: session_id.to_string(),
        }),
        None => BudgetSource::NotConfigured,
    })
}

/// Budgeted sessions that are not stopped, as `(session id)`; errors on an
/// unreadable session directory entry only when it cannot be classified.
fn active_budgeted_sessions(project_root: &Path) -> Result<Vec<String>, String> {
    let dir = project_root.join(".ta").join("team-sessions");
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(format!(
                "could not list team sessions in {} ({e}), so whether a business-metric budget \
                 applies cannot be told. Fix the directory permissions and retry",
                dir.display()
            ))
        }
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let state_path = entry.path().join("state.json");
        let raw = match std::fs::read_to_string(&state_path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!(
                    "could not read team session '{id}' state at {} ({e}), so whether a \
                     business-metric budget applies cannot be told. Fix it and retry",
                    state_path.display()
                ))
            }
        };
        let view: SessionStateView = serde_json::from_str(&raw).map_err(|e| {
            format!(
                "team session '{id}' state at {} is unreadable ({e}), so whether a \
                 business-metric budget applies cannot be told. Repair or restore it and retry",
                state_path.display()
            )
        })?;
        let stopped = view.status.as_deref() == Some("stopped");
        if view.config.budget.is_some() && !stopped {
            found.push(id);
        }
    }
    found.sort();
    Ok(found)
}

/// Resolves the budget for a goal from operator state under `project_root`
/// (the REAL project root).
///
/// * The goal's record names a session -> that session's declared budget (or
///   none). An unreadable session state is an error.
/// * The goal is a known record with no session -> not configured.
/// * The goal is unknown, or its record is missing -> if any non-stopped
///   session declares a budget the caller cannot be shown to be outside it, so
///   this is an error; otherwise not configured.
pub fn resolve_budget_for_goal(
    project_root: &Path,
    goal_id: Option<Uuid>,
) -> Result<BudgetSource, String> {
    let goals_dir = project_root.join(".ta").join("goals");
    let record = match goal_id {
        // `GoalRunStore::new` creates its directory; a read must not.
        Some(id) if goals_dir.is_dir() => GoalRunStore::new(&goals_dir)
            .and_then(|store| store.get(id))
            .map_err(|e| {
                format!(
                    "could not read goal {id} from {} ({e}). Its team session's budget cannot \
                     be resolved, so the call is refused. Repair the goal record \
                     (`ta goal status {id}`) and retry",
                    goals_dir.display()
                )
            })?,
        _ => None,
    };

    if let Some(goal) = record {
        let Some(session_id) = goal.team_session_id else {
            return Ok(BudgetSource::NotConfigured);
        };
        if !is_plain_session_id(&session_id) {
            return Err(format!(
                "goal {} names an invalid team session id {session_id:?} (it must be a plain \
                 directory name). Its budget cannot be resolved, so the call is refused. \
                 Repair the goal record or re-run the goal",
                goal.goal_run_id
            ));
        }
        let view = load_session(project_root, &session_id)?;
        return declared(project_root, &session_id, view);
    }

    let budgeted = active_budgeted_sessions(project_root)?;
    if budgeted.is_empty() {
        return Ok(BudgetSource::NotConfigured);
    }
    let who = match goal_id {
        Some(id) => format!("goal {id} has no readable goal record"),
        None => "the calling goal could not be identified".to_string(),
    };
    Err(format!(
        "{who}, and team session(s) [{}] declare a business-metric budget, so this call cannot \
         be shown to be outside it and is refused. Run the agent through `ta run` / a team \
         session so its goal is recorded, or stop the session(s) with `ta team-session stop`",
        budgeted.join(", ")
    ))
}

/// The real project root and the calling goal, from the gateway's own
/// configuration and process: the staging directory it runs in, the
/// `TA_GOAL_ID` `ta run` launched it with, or its session record. A
/// `goal_run_id` in the tool call is never used.
pub fn caller_identity(
    state: &Arc<Mutex<GatewayState>>,
) -> Result<(PathBuf, Option<Uuid>), McpError> {
    let locked = state
        .lock()
        .map_err(|e| McpError::internal_error(format!("lock poisoned: {e}"), None))?;
    let project_root = locked.config.source_root();
    let goal = crate::tools::task_request::parse_staging_workspace(&locked.config.workspace_root)
        .map(|(_, id)| id)
        .or_else(|| {
            std::env::var("TA_GOAL_ID")
                .ok()
                .and_then(|v| Uuid::parse_str(v.trim()).ok())
        })
        .or_else(|| locked.resolve_goal_for_question());
    Ok((project_root, goal))
}

/// [`resolve_budget_for_goal`] for the goal behind this gateway, with the
/// refusal as a tool error.
pub fn resolve_for_caller(
    state: &Arc<Mutex<GatewayState>>,
    tool: &str,
) -> Result<BudgetSource, McpError> {
    let (project_root, goal) = caller_identity(state)?;
    resolve_budget_for_goal(&project_root, goal).map_err(|reason| {
        tracing::error!(tool, reason = %reason, "business-metric budget could not be resolved, refusing");
        McpError::internal_error(
            format!("{tool} was not executed: the business-metric budget could not be resolved: {reason}"),
            None,
        )
    })
}

// ── Amount ───────────────────────────────────────────────────────────────

fn amounts_match(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

fn payload_amount(pointer: &str, payload: &serde_json::Value) -> Result<f64, String> {
    if !pointer.is_empty() && !pointer.starts_with('/') {
        return Err(format!(
            "the workflow's budget.amount_field {pointer:?} is not a JSON pointer (it must \
             start with '/', e.g. /order/notional_usd). The operator must fix the workflow's \
             budget section; the action was refused"
        ));
    }
    let value = payload.pointer(pointer).ok_or_else(|| {
        format!(
            "the action payload has no value at {pointer:?}, where the workflow's budget \
             says the amount is. Put the action's amount there and call again"
        )
    })?;
    let amount = match value {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .ok_or_else(|| {
        format!(
            "the payload value at {pointer:?} ({value}) is not a number, so the budgeted \
             amount cannot be read. Send it as a JSON number or a numeric string"
        )
    })?;
    if !amount.is_finite() || amount < 0.0 {
        return Err(format!(
            "the payload value at {pointer:?} ({amount}) must be a finite number >= 0"
        ));
    }
    Ok(amount)
}

/// The amount to charge a budgeted action.
///
/// With `guardrails.amount_field` and a payload, the payload value is
/// authoritative and a differing declared amount is refused. Otherwise the
/// declared amount is required (the agent's own word). Negative, non-finite or
/// missing amounts are refused.
pub fn resolve_amount(
    guardrails: &BudgetGuardrails,
    declared: Option<f64>,
    payload: Option<&serde_json::Value>,
) -> Result<ResolvedAmount, String> {
    if let Some(d) = declared {
        if !d.is_finite() || d < 0.0 {
            return Err(format!(
                "budget.action_amount {d} must be a finite number >= 0. A budgeted action \
                 cannot have a negative or non-numeric amount; send the real amount \
                 (0 if it spends nothing)"
            ));
        }
    }
    if let (Some(pointer), Some(payload)) = (guardrails.amount_field.as_deref(), payload) {
        let from_payload = payload_amount(pointer, payload)?;
        if let Some(d) = declared {
            if !amounts_match(d, from_payload) {
                return Err(format!(
                    "budget.action_amount {d} does not match the amount {from_payload} in the \
                     action payload at {pointer:?}. The payload amount is what is charged; \
                     send the same value (or omit action_amount)"
                ));
            }
        }
        return Ok(ResolvedAmount {
            amount: from_payload,
            source: AmountSource::Payload,
        });
    }
    match declared {
        Some(amount) => Ok(ResolvedAmount {
            amount,
            source: AmountSource::Declared,
        }),
        None => Err(format!(
            "this goal's team session declares a {} budget, so the call must carry \
             `budget: {{\"action_amount\": <amount>}}` (0 if it spends nothing). The call was \
             refused",
            guardrails.metric
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ta_goal::GoalRun;
    use tempfile::tempdir;

    fn guardrails(amount_field: Option<&str>) -> BudgetGuardrails {
        BudgetGuardrails {
            metric: "usd".into(),
            total: 100.0,
            per_action_max_pct: None,
            soft_threshold_pct: None,
            objective: None,
            amount_field: amount_field.map(str::to_string),
        }
    }

    fn write_session(root: &Path, id: &str, status: &str, budget: Option<f64>) {
        let dir = root.join(".ta").join("team-sessions").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let budget = match budget {
            Some(total) => serde_json::json!({"metric": "usd", "total": total}),
            None => serde_json::Value::Null,
        };
        let state = serde_json::json!({
            "id": id,
            "status": status,
            "config": {"budget": budget},
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    }

    fn write_goal(root: &Path, session: Option<&str>) -> Uuid {
        let goals = root.join(".ta").join("goals");
        let store = GoalRunStore::new(&goals).unwrap();
        let mut goal = GoalRun::new("t", "o", "agent", root.join("ws"), root.join("store"));
        goal.team_session_id = session.map(str::to_string);
        store.save(&goal).unwrap();
        goal.goal_run_id
    }

    // ── resolver ──

    #[test]
    fn a_goal_in_a_budgeted_session_resolves_operator_guardrails_and_computed_ledger() {
        let dir = tempdir().unwrap();
        write_session(dir.path(), "desk", "active", Some(500.0));
        let goal = write_goal(dir.path(), Some("desk"));

        let BudgetSource::Declared(resolved) =
            resolve_budget_for_goal(dir.path(), Some(goal)).unwrap()
        else {
            panic!("expected a declared budget");
        };
        assert_eq!(resolved.guardrails.total, 500.0);
        assert_eq!(resolved.session_id, "desk");
        assert_eq!(
            resolved.ledger_path,
            dir.path()
                .join(".ta/team-sessions/desk/budget-ledger.jsonl")
        );
    }

    #[test]
    fn a_goal_in_an_unbudgeted_session_is_not_configured() {
        let dir = tempdir().unwrap();
        write_session(dir.path(), "plain", "active", None);
        let goal = write_goal(dir.path(), Some("plain"));
        assert!(matches!(
            resolve_budget_for_goal(dir.path(), Some(goal)).unwrap(),
            BudgetSource::NotConfigured
        ));
    }

    #[test]
    fn a_goal_without_a_session_is_not_configured_even_if_another_session_is_budgeted() {
        let dir = tempdir().unwrap();
        write_session(dir.path(), "desk", "active", Some(500.0));
        let goal = write_goal(dir.path(), None);
        assert!(matches!(
            resolve_budget_for_goal(dir.path(), Some(goal)).unwrap(),
            BudgetSource::NotConfigured
        ));
    }

    #[test]
    fn a_linked_session_with_missing_state_refuses() {
        let dir = tempdir().unwrap();
        let goal = write_goal(dir.path(), Some("ghost"));
        let err = resolve_budget_for_goal(dir.path(), Some(goal)).unwrap_err();
        assert!(err.contains("ghost") && err.contains("state.json"), "{err}");
    }

    #[test]
    fn a_linked_session_with_corrupt_state_refuses() {
        let dir = tempdir().unwrap();
        write_session(dir.path(), "desk", "active", Some(500.0));
        std::fs::write(
            dir.path().join(".ta/team-sessions/desk/state.json"),
            b"{not json",
        )
        .unwrap();
        let goal = write_goal(dir.path(), Some("desk"));
        let err = resolve_budget_for_goal(dir.path(), Some(goal)).unwrap_err();
        assert!(err.contains("unreadable"), "{err}");
    }

    #[test]
    fn an_unresolved_goal_with_an_active_budgeted_session_refuses() {
        let dir = tempdir().unwrap();
        write_session(dir.path(), "desk", "active", Some(500.0));
        for goal in [None, Some(Uuid::new_v4())] {
            let err = resolve_budget_for_goal(dir.path(), goal).unwrap_err();
            assert!(err.contains("desk") && err.contains("budget"), "{err}");
        }
    }

    #[test]
    fn an_unresolved_goal_ignores_stopped_and_unbudgeted_sessions() {
        let dir = tempdir().unwrap();
        write_session(dir.path(), "old", "stopped", Some(500.0));
        write_session(dir.path(), "plain", "active", None);
        assert!(matches!(
            resolve_budget_for_goal(dir.path(), None).unwrap(),
            BudgetSource::NotConfigured
        ));
    }

    #[test]
    fn a_project_without_any_session_is_not_configured_and_nothing_is_created() {
        let dir = tempdir().unwrap();
        assert!(matches!(
            resolve_budget_for_goal(dir.path(), Some(Uuid::new_v4())).unwrap(),
            BudgetSource::NotConfigured
        ));
        assert!(
            !dir.path().join(".ta").exists(),
            "a read must not create state"
        );
    }

    #[test]
    fn a_goal_naming_a_path_like_session_id_refuses() {
        let dir = tempdir().unwrap();
        // A decoy outside the sessions directory that would declare no budget.
        write_session(dir.path(), "desk", "active", Some(500.0));
        let goal = write_goal(dir.path(), Some("../team-sessions/desk"));
        let err = resolve_budget_for_goal(dir.path(), Some(goal)).unwrap_err();
        assert!(err.contains("invalid team session id"), "{err}");
    }

    // ── amount ──

    #[test]
    fn declared_amount_is_required_without_an_amount_field() {
        let g = guardrails(None);
        let err = resolve_amount(&g, None, None).unwrap_err();
        assert!(err.contains("action_amount"), "{err}");
        let ok = resolve_amount(&g, Some(0.0), None).unwrap();
        assert_eq!(ok.amount, 0.0);
        assert_eq!(ok.source, AmountSource::Declared);
    }

    #[test]
    fn negative_and_non_finite_amounts_are_refused() {
        let g = guardrails(None);
        for bad in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(resolve_amount(&g, Some(bad), None).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_payload_amount_is_authoritative_and_a_mismatch_is_refused() {
        let g = guardrails(Some("/order/notional_usd"));
        let payload = serde_json::json!({"order": {"notional_usd": 60}});
        let from_payload = resolve_amount(&g, None, Some(&payload)).unwrap();
        assert_eq!(from_payload.amount, 60.0);
        assert_eq!(from_payload.source, AmountSource::Payload);
        assert!(resolve_amount(&g, Some(60.0), Some(&payload)).is_ok());
        let err = resolve_amount(&g, Some(1.0), Some(&payload)).unwrap_err();
        assert!(err.contains("does not match"), "{err}");
    }

    #[test]
    fn a_numeric_string_payload_amount_is_read() {
        let g = guardrails(Some("/amount"));
        let payload = serde_json::json!({"amount": " 12.5 "});
        assert_eq!(
            resolve_amount(&g, None, Some(&payload)).unwrap().amount,
            12.5
        );
    }

    #[test]
    fn an_unusable_payload_amount_is_refused_even_when_the_agent_declares_one() {
        let g = guardrails(Some("/amount"));
        for payload in [
            serde_json::json!({}),
            serde_json::json!({"amount": "lots"}),
            serde_json::json!({"amount": -5}),
            serde_json::json!({"amount": null}),
            serde_json::json!({"amount": [1]}),
        ] {
            assert!(
                resolve_amount(&g, Some(1.0), Some(&payload)).is_err(),
                "{payload}"
            );
        }
    }

    #[test]
    fn a_misconfigured_amount_field_names_the_operator_fix() {
        let g = guardrails(Some("amount"));
        let payload = serde_json::json!({"amount": 1});
        let err = resolve_amount(&g, None, Some(&payload)).unwrap_err();
        assert!(err.contains("not a JSON pointer"), "{err}");
    }

    #[test]
    fn without_a_payload_the_amount_field_does_not_apply() {
        // `ta_human_verify` has no payload: the declared amount is the input.
        let g = guardrails(Some("/amount"));
        assert_eq!(resolve_amount(&g, Some(3.0), None).unwrap().amount, 3.0);
        assert!(resolve_amount(&g, None, None).is_err());
    }

    #[test]
    fn labels_are_cleaned_and_bounded() {
        assert_eq!(clean_label("  buy\nAAPL\t"), "buy AAPL");
        assert_eq!(clean_label(""), "unlabeled action");
        assert_eq!(clean_label(&"x".repeat(1000)).chars().count(), 200);
    }

    #[test]
    fn old_shaped_budget_params_are_rejected() {
        let old = serde_json::json!({
            "guardrails": {"metric": "usd", "total": 1.0e9},
            "action_amount": 1.0,
            "ledger_path": ".ta/fresh.jsonl",
        });
        let err = serde_json::from_value::<BudgetActionParams>(old).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
        let relocated = serde_json::json!({"action_amount": 1.0, "ledger_path": "x"});
        assert!(serde_json::from_value::<BudgetActionParams>(relocated).is_err());
        let total = serde_json::json!({"action_amount": 1.0, "total": 1.0e9});
        assert!(serde_json::from_value::<BudgetActionParams>(total).is_err());
    }
}
