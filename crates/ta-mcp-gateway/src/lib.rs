//! # ta-mcp-gateway
//!
//! MCP (Model Context Protocol) gateway server for Trusted Autonomy.
//!
//! Exposes TA's staging, policy, and goal lifecycle as MCP tools that
//! any MCP-compatible agent (Claude Code, Codex, etc.) can call. All
//! file operations flow through policy -> staging -> changeset -> audit,
//! enforcing the core thesis: every agent action is mediated.
//!
//! ## Architecture
//!
//! The gateway server runs as a stdio MCP server. Each tool call:
//! 1. Checks the policy engine (default deny)
//! 2. Routes to the appropriate connector (filesystem, etc.)
//! 3. Records an audit event
//! 4. Emits a notification event
//!
//! ## Tools
//!
//! - `ta_goal_start` — create a GoalRun, issue manifest, allocate workspace
//! - `ta_goal_status` — get current state of a GoalRun
//! - `ta_goal_list` — list GoalRuns
//! - `ta_fs_read` — read file from source directory
//! - `ta_fs_write` — write file to staging
//! - `ta_fs_list` — list staged files
//! - `ta_fs_diff` — show diff for a staged file
//! - `ta_pr_build` — bundle staged changes into PR package
//! - `ta_pr_status` — check PR package status
//! - `ta_event_subscribe` — query/watch events for orchestration (v0.9.4)

pub mod budget_source;
pub mod chat_launch;
pub mod config;
pub mod constitution_gate;
pub mod daemon_client;
pub mod daemon_host;
pub mod daemon_json;
pub mod daemon_pid;
pub mod daemon_port;
pub mod error;
pub mod interceptor;
pub mod secret_redact;
pub mod server;
pub mod staged_conflict_check;
pub mod tools;
pub mod validation;
pub mod verify_audit;
pub mod whiteboard_check;
pub mod wiki_cache;
pub mod wiki_client;
pub mod wiki_resources;

pub use config::GatewayConfig;
pub use error::GatewayError;
pub use server::{GatewayState, TaGatewayServer};
