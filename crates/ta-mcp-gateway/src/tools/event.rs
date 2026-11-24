// tools/event.rs — Event query MCP tool handler (v0.9.4).
//
// Provides `ta_event_subscribe` for orchestrator agents to query events
// without polling. Uses the file-based event store for reliable event
// retrieval with filtering by type, goal, and time range.
//
// Design: synchronous query-based (not streaming) because MCP tool calls
// are request-response. The orchestrator calls this tool when it needs to
// check for events since a given timestamp, avoiding repeated identical polls.

use std::sync::{Arc, Mutex};

use rmcp::model::*;
use rmcp::ErrorData as McpError;
use schemars::JsonSchema;
use serde::Deserialize;

use ta_events::{EventStore, FsEventStore};

use crate::server::GatewayState;

/// Parameters for `ta_event_subscribe`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct EventSubscribeParams {
    /// Action: "query" (get events matching filter), "latest" (most recent events),
    /// or "watch" (events since a timestamp — use for polling-free orchestration).
    pub action: String,
    /// Filter by event type names (e.g., ["goal_completed", "goal_failed", "draft_built"]).
    #[serde(default)]
    pub event_types: Option<Vec<String>>,
    /// Filter by goal ID.
    #[serde(default)]
    pub goal_id: Option<String>,
    /// ISO 8601 timestamp — return events after this time.
    /// For "watch" action, this is the cursor: pass the timestamp of the last
    /// event you received to get only new events.
    #[serde(default)]
    pub since: Option<String>,
    /// Maximum number of events to return (default: 20).
    #[serde(default)]
    pub limit: Option<usize>,
}

pub fn handle_event_subscribe(
    state: &Arc<Mutex<GatewayState>>,
    params: EventSubscribeParams,
) -> Result<CallToolResult, McpError> {
    let state = state
        .lock()
        .map_err(|e| McpError::internal_error(format!("lock poisoned: {}", e), None))?;

    let events_dir = state.config.workspace_root.join(".ta").join("events");
    let event_store = FsEventStore::new(&events_dir);

    // A filter the caller supplied but we cannot read must fail the call: ignoring
    // it would return every goal's events while the caller believes the result is
    // scoped.
    let goal_id = params
        .goal_id
        .as_deref()
        .map(|s| {
            s.parse::<uuid::Uuid>().map_err(|e| {
                McpError::invalid_params(
                    format!(
                        "goal_id '{s}' is not a valid goal UUID ({e}). Pass the goal_run_id \
                         returned by ta_goal_start, or omit goal_id to query all goals."
                    ),
                    None,
                )
            })
        })
        .transpose()?;
    let since = params
        .since
        .as_deref()
        .map(|s| {
            chrono::DateTime::parse_from_rfc3339(s)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .map_err(|e| {
                    McpError::invalid_params(
                        format!(
                            "since '{s}' is not an RFC 3339 timestamp ({e}). Pass the cursor \
                             from a previous call or a time like 2026-01-01T00:00:00Z."
                        ),
                        None,
                    )
                })
        })
        .transpose()?;

    match params.action.as_str() {
        "query" | "watch" => {
            let filter = ta_events::store::EventQueryFilter {
                event_types: params.event_types.unwrap_or_default(),
                goal_id,
                since,
                until: None,
                limit: Some(params.limit.unwrap_or(20)),
            };

            let events = event_store
                .query(&filter)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?;

            let items: Vec<serde_json::Value> = events
                .iter()
                .map(|env| {
                    serde_json::json!({
                        "id": env.id.to_string(),
                        "timestamp": env.timestamp.to_rfc3339(),
                        "event_type": env.event_type,
                        "goal_id": env.payload.goal_id().map(|id| id.to_string()),
                        "payload": serde_json::to_value(&env.payload).unwrap_or_default(),
                    })
                })
                .collect();

            // Include the latest timestamp as a cursor for the next "watch" call.
            let cursor = events.last().map(|e| e.timestamp.to_rfc3339());

            let response = serde_json::json!({
                "count": items.len(),
                "events": items,
                "cursor": cursor,
                "message": if items.is_empty() {
                    "No events match the filter. Use 'since' with the last cursor to watch for new events."
                } else {
                    "Pass the 'cursor' value as 'since' in the next call to get only newer events."
                },
            });
            Ok(CallToolResult::success(vec![Content::json(response)
                .map_err(|e| {
                    McpError::internal_error(e.to_string(), None)
                })?]))
        }
        "latest" => {
            let limit = params.limit.unwrap_or(10);
            let filter = ta_events::store::EventQueryFilter {
                event_types: params.event_types.unwrap_or_default(),
                goal_id,
                since,
                until: None,
                limit: Some(limit),
            };

            let events = event_store
                .query(&filter)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?;

            // Take the last N events (most recent).
            let recent: Vec<serde_json::Value> = events
                .iter()
                .rev()
                .take(limit)
                .map(|env| {
                    serde_json::json!({
                        "id": env.id.to_string(),
                        "timestamp": env.timestamp.to_rfc3339(),
                        "event_type": env.event_type,
                        "goal_id": env.payload.goal_id().map(|id| id.to_string()),
                        "payload": serde_json::to_value(&env.payload).unwrap_or_default(),
                    })
                })
                .collect();

            let response = serde_json::json!({
                "count": recent.len(),
                "events": recent,
            });
            Ok(CallToolResult::success(vec![Content::json(response)
                .map_err(|e| {
                    McpError::internal_error(e.to_string(), None)
                })?]))
        }
        _ => Err(McpError::invalid_params(
            format!(
                "unknown action '{}'. Expected: query, watch, latest",
                params.action
            ),
            None,
        )),
    }
}

#[cfg(test)]
mod tests {
    use ta_events::{EventEnvelope, EventStore, FsEventStore, SessionEvent};
    use tempfile::tempdir;

    /// Helper: create an FsEventStore in a temp dir and emit lifecycle events.
    fn setup_events_dir() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempdir().unwrap();
        let events_dir = dir.path().join(".ta").join("events");
        (dir, events_dir)
    }

    #[test]
    fn end_to_end_lifecycle_events() {
        let (_dir, events_dir) = setup_events_dir();
        let store = FsEventStore::new(&events_dir);

        let goal_id = uuid::Uuid::new_v4();
        let draft_id = uuid::Uuid::new_v4();

        // 1. Emit GoalStarted.
        let started = SessionEvent::GoalStarted {
            goal_id,
            title: "Fix auth bug".into(),
            agent_id: "claude-code".into(),
            phase: Some("v0.9.4.1".into()),
        };
        store.append(&EventEnvelope::new(started)).unwrap();

        // 2. Emit GoalCompleted.
        let completed = SessionEvent::GoalCompleted {
            goal_id,
            title: "Fix auth bug".into(),
            duration_secs: Some(120),
        };
        store.append(&EventEnvelope::new(completed)).unwrap();

        // 3. Emit DraftBuilt.
        let built = SessionEvent::DraftBuilt {
            goal_id,
            draft_id,
            artifact_count: 5,
            title: String::new(),
        };
        store.append(&EventEnvelope::new(built)).unwrap();

        // Query all events for this goal.
        let filter = ta_events::store::EventQueryFilter {
            goal_id: Some(goal_id),
            ..Default::default()
        };
        let results = store.query(&filter).unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].event_type, "goal_started");
        assert_eq!(results[1].event_type, "goal_completed");
        assert_eq!(results[2].event_type, "draft_built");

        // Query by event type.
        let filter = ta_events::store::EventQueryFilter {
            event_types: vec!["goal_completed".into(), "goal_failed".into()],
            goal_id: Some(goal_id),
            ..Default::default()
        };
        let results = store.query(&filter).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].event_type, "goal_completed");

        // Query by event types + draft_built.
        let filter = ta_events::store::EventQueryFilter {
            event_types: vec!["draft_built".into()],
            goal_id: Some(goal_id),
            ..Default::default()
        };
        let results = store.query(&filter).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].event_type, "draft_built");
    }

    #[test]
    fn cursor_based_watch_pattern() {
        let (_dir, events_dir) = setup_events_dir();
        let store = FsEventStore::new(&events_dir);

        let goal_id = uuid::Uuid::new_v4();

        // Emit initial event.
        let started = SessionEvent::GoalStarted {
            goal_id,
            title: "Task A".into(),
            agent_id: "claude-code".into(),
            phase: None,
        };
        store.append(&EventEnvelope::new(started)).unwrap();

        // First query with no `since` — gets all events.
        let filter = ta_events::store::EventQueryFilter::default();
        let results = store.query(&filter).unwrap();
        assert_eq!(results.len(), 1);

        // Capture the cursor (timestamp of last event).
        let cursor = results.last().unwrap().timestamp;

        // v0.9.5.1: Query with exact cursor — `since` is now strictly-after (>),
        // so passing the last event's timestamp returns 0 events (no +1ms needed).
        let filter = ta_events::store::EventQueryFilter {
            since: Some(cursor),
            ..Default::default()
        };
        let results = store.query(&filter).unwrap();
        assert!(
            results.is_empty(),
            "cursor-exclusive: should not re-fetch the last event"
        );

        // Emit a new event.
        // Small delay to ensure timestamp is after cursor.
        std::thread::sleep(std::time::Duration::from_millis(10));
        let completed = SessionEvent::GoalCompleted {
            goal_id,
            title: "Task A".into(),
            duration_secs: Some(60),
        };
        store.append(&EventEnvelope::new(completed)).unwrap();

        // Query with the same cursor — should get only the new event.
        let filter = ta_events::store::EventQueryFilter {
            since: Some(cursor),
            ..Default::default()
        };
        let results = store.query(&filter).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].event_type, "goal_completed");
    }

    #[test]
    fn goal_failed_events_persisted() {
        let (_dir, events_dir) = setup_events_dir();
        let store = FsEventStore::new(&events_dir);

        let goal_id = uuid::Uuid::new_v4();

        // Emit GoalStarted then GoalFailed.
        store
            .append(&EventEnvelope::new(SessionEvent::GoalStarted {
                goal_id,
                title: "Failing task".into(),
                agent_id: "test".into(),
                phase: None,
            }))
            .unwrap();

        store
            .append(&EventEnvelope::new(SessionEvent::GoalFailed {
                goal_id,
                error: "Agent exited with status 1".into(),
                exit_code: Some(1),
            }))
            .unwrap();

        // Query failure events.
        let filter = ta_events::store::EventQueryFilter {
            event_types: vec!["goal_failed".into()],
            ..Default::default()
        };
        let results = store.query(&filter).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].payload.goal_id(), Some(goal_id));
    }

    /// Two goals' events in one workspace, and a state rooted there.
    fn two_goal_state() -> (
        tempfile::TempDir,
        std::sync::Arc<std::sync::Mutex<crate::server::GatewayState>>,
        uuid::Uuid,
        uuid::Uuid,
    ) {
        let dir = tempdir().unwrap();
        let store = FsEventStore::new(dir.path().join(".ta").join("events"));
        let (a, b) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        for (goal_id, title) in [(a, "goal a"), (b, "goal b")] {
            store
                .append(&EventEnvelope::new(SessionEvent::GoalStarted {
                    goal_id,
                    title: title.into(),
                    agent_id: "test".into(),
                    phase: None,
                }))
                .unwrap();
        }
        let mut config = crate::config::GatewayConfig::for_project(dir.path());
        config.credential_vault_use_keychain = false;
        let state = crate::server::GatewayState::new(config).unwrap();
        (dir, std::sync::Arc::new(std::sync::Mutex::new(state)), a, b)
    }

    fn subscribe(
        state: &std::sync::Arc<std::sync::Mutex<crate::server::GatewayState>>,
        action: &str,
        goal_id: &str,
    ) -> Result<serde_json::Value, rmcp::ErrorData> {
        let result = super::handle_event_subscribe(
            state,
            super::EventSubscribeParams {
                action: action.into(),
                event_types: None,
                goal_id: Some(goal_id.into()),
                since: None,
                limit: None,
            },
        )?;
        let text = match &result.content[0].raw {
            rmcp::model::RawContent::Text(t) => t.text.clone(),
            other => panic!("unexpected content: {other:?}"),
        };
        Ok(serde_json::from_str(&text).unwrap())
    }

    #[test]
    fn latest_with_a_goal_id_returns_only_that_goals_events() {
        let (_dir, state, a, _b) = two_goal_state();
        let response = subscribe(&state, "latest", &a.to_string()).unwrap();
        let events = response["events"].as_array().unwrap();
        assert_eq!(events.len(), 1, "{response}");
        assert_eq!(events[0]["goal_id"], a.to_string());
    }

    #[test]
    fn a_goal_id_that_is_not_a_uuid_is_rejected_not_ignored() {
        let (_dir, state, _a, _b) = two_goal_state();
        for action in ["query", "watch", "latest"] {
            let err = subscribe(&state, action, "not-a-goal-id")
                .expect_err("an unparsable goal_id must not widen the query");
            assert!(err.message.contains("goal_id"), "{action}: {}", err.message);
        }
    }

    #[test]
    fn a_since_that_is_not_rfc3339_is_rejected_not_ignored() {
        let (_dir, state, a, _b) = two_goal_state();
        let err = super::handle_event_subscribe(
            &state,
            super::EventSubscribeParams {
                action: "query".into(),
                event_types: None,
                goal_id: Some(a.to_string()),
                since: Some("yesterday".into()),
                limit: None,
            },
        )
        .expect_err("an unparsable since must not widen the query");
        assert!(err.message.contains("since"), "{}", err.message);
    }
}
