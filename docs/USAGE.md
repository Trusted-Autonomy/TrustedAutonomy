# Trusted Autonomy -- User Guide

**Version**: 0.17.12-alpha.11

Trusted Autonomy (TA) is a governance wrapper for AI agents. It lets any agent work freely in an isolated workspace, then holds the proposed changes at a human review checkpoint before anything takes effect. You see what the agent wants to do, approve or reject each change, and maintain a complete audit trail.

---

## Choose Your Setup Path

| | TA Studio | CLI |
|---|---|---|
| **Best for** | Everyone — creative, business, and technical users | Engineers, CI pipelines, scripting |
| **Interface** | Browser dashboard — no terminal needed | Terminal |
| **Setup time** | ~2 min (guided wizard) | ~5 min |
| **Start here** | [Setup for Studio](#setup-for-studio) | [Setup for CLI](#setup-for-cli) |

Both paths install the same `ta` binary. Studio and CLI work side-by-side — you can switch any time.

---

## Table of Contents

1. [Setup for Studio](#setup-for-studio) *(recommended for most users)*
   - [Install](#install)
   - [Launch TA Studio](#launch-ta-studio)
   - [First-Time Wizard](#first-time-wizard)
   - [Starting Goals with the Plan Tab](#starting-goals-with-the-plan-tab)
   - [Opening and Managing Projects](#opening-a-project-with-ta-studio)
2. [Setup for CLI](#setup-for-cli) *(for engineers and power users)*
   - [Install](#install)
   - [First-Time Setup](#first-time-setup)
   - [Set up your project](#set-up-your-project)
   - [Start a development session](#start-a-development-session)
   - [Your first goal](#your-first-goal)
3. [Core Concepts](#core-concepts)
   - [The Staging Model](#the-staging-model)
   - [Goals](#goals)
   - [Drafts](#drafts)
   - [Agents](#agents)
4. [Common Workflows](#common-workflows)
   - [Single Task](#single-task)
   - [Follow-Up Iterations](#follow-up-iterations)
   - [Macro Goals (multi-draft sessions)](#macro-goals-multi-draft-sessions)
   - [Interactive Sessions (real-time streaming)](#interactive-sessions-real-time-streaming)
   - [Macro vs Interactive: when to use which](#macro-vs-interactive-when-to-use-which)
   - [Plan-Linked Goals](#plan-linked-goals)
   - [Review Sessions](#review-sessions)
   - [Correcting a Draft](#correcting-a-draft)
   - [Draft Lifecycle Hygiene](#draft-lifecycle-hygiene)
5. [Configuration](#configuration)
   - [Workflow Config](#workflow-config-taworkflowtoml)
   - [Agent Configuration](#agent-configuration)
   - [Alignment Profiles](#alignment-profiles)
   - [Access Constitutions](#access-constitutions)
   - [Configurable Summary Exemption](#configurable-summary-exemption)
   - [Plan Schema](#plan-schema-taplan-schemayaml)
   - [Channel Setup](#channel-setup)
6. [Advanced Features](#advanced-features)
   - [Selective Approval](#selective-approval)
   - [Behavioral Drift Detection](#behavioral-drift-detection)
   - [Conflict Detection](#conflict-detection)
   - [External Diff Handlers](#external-diff-handlers)
   - [Git Integration](#git-integration)
   - [Release Pipeline](#release-pipeline)
   - [Decision Observability](#decision-observability)
   - [Credential Management](#credential-management)
   - [Context Memory](#context-memory)
   - [VS Code Extension](#vs-code-extension)
   - [JetBrains Plugin (PyCharm, WebStorm, IntelliJ IDEA)](#jetbrains-plugin-pycharm-webstorm-intellij-idea)
   - [Web Review UI](#web-review-ui)
   - [Daemon API](#daemon-api)
   - [Interactive Shell (ta shell)](#interactive-shell)
   - [Webhook Review Channel](#webhook-review-channel)
   - [Discord Channel Plugin](#discord-channel-plugin)
   - [Slack Channel Plugin](#slack-channel-plugin)
   - [Email Channel Plugin](#email-channel-plugin)
   - [MCP Tool Call Interception](#mcp-tool-call-interception)
   - [Session Lifecycle](#session-lifecycle)
   - [Unified Policy Config](#unified-policy-config)
   - [Unified Access Control Pattern](#unified-access-control-pattern)
   - [Resource Mediation](#resource-mediation)
   - [Database Proxy](#database-proxy)
   - [Channel Registry](#channel-registry)
   - [Multi-Channel Routing](#multi-channel-routing)
   - [Channel Plugins](#channel-plugins)
   - [Authoring a Plugin](#authoring-a-plugin)
   - [Inspecting Channel Configuration](#inspecting-channel-configuration)
   - [API Mediation](#api-mediation)
   - [Project Setup](#project-setup)
   - [Project Initialization](#project-initialization)
   - [IDE Integration](#ide-integration)
   - [Add TA to an Existing Project](#add-ta-to-an-existing-project)
   - [Framework Registry](#framework-registry)
   - [Workflow Engine](#workflow-engine)
   - [Choosing Your Orchestration Stack](#choosing-your-orchestration-stack)
   - [Community Knowledge Hub](#community-knowledge-hub)
7. [Roadmap](#roadmap)
8. [Troubleshooting](#troubleshooting)
9. [Getting Help](#getting-help)

---

## Setup for Studio

TA Studio is a browser dashboard — no terminal required. It's the recommended starting point for most users.

### Launch TA Studio

**macOS**: Open `TA Studio.app` from the DMG, or from Applications.

**Windows**: Start Menu → **TA Studio** (installed by the MSI).

**Linux / manual**: Run `ta daemon start` then open the URL it prints in your browser (each project has its own port in 7700 to 7799; see "Running Several Projects").

All launchers start the TA daemon automatically if it isn't already running.

### First-Time Wizard

The first launch opens the setup wizard at `http://localhost:7700/setup` — a 5-step browser UI with no YAML editing required:

1. **AI Provider** — choose Claude (API key or Claude Max subscription), OpenAI, or Ollama (local models)
2. **Version Control** — Git or Perforce
3. **Notifications** — optional Discord or Slack alerts
4. **First Project** — create or open a project
5. **Summary** — review and confirm

Once the wizard is complete, the dashboard is your home for everything:

- **Plan** — browse upcoming phases, run any phase with one click, create custom goals, or add new phases
- **Review Drafts** — see proposed changes, approve or deny with one click
- **Answer Agent Questions** — respond to agents that need your input
- **Browse Memory** — inspect and manage what the agents remember about your project
- **Projects** — open, switch, and browse recent TA projects
- **Settings** — update your configuration in the browser

> Engineers who prefer the terminal: see [Setup for CLI](#setup-for-cli) below.

### Starting Goals with the Plan Tab

The **Plan** tab is the primary way to kick off work in TA Studio. It replaces the old "Start a Goal" form with a phase-aware interface.

#### Phase List (Next Up)

Pending and in-progress phases from your `PLAN.md` are shown as expandable cards:

- **Phase ID + title** in the header — shows at a glance what the next work item is
- **Details** button — expands the card to show the description, checklist items, and phase dependencies
- **Run** button — starts the phase immediately (calls `ta run --phase <id>` in the background)
  - The button is greyed out if a goal for that phase is already running

#### Custom Goal

To start a goal that isn't in the plan (ad-hoc work, experiments, quick fixes):

1. Enter a **title** (required)
2. Optionally add a **description** / prompt for the agent
3. Optionally link it to a **plan phase** from the dropdown
4. Click **Run Goal**

#### Adding Plan Phases

To add a new phase to your `PLAN.md` without opening a terminal:

1. Enter a **phase title** (e.g., "Add dark mode support")
2. Optionally add a **description**
3. Click **Add to Plan**

The new phase is appended to `PLAN.md` with a `<!-- status: pending -->` marker and appears in the phase list immediately.

### Opening and Managing Projects

TA Studio includes a built-in **Project Browser** so you can open, switch between, and discover TA projects without using a terminal.

### Platform Launchers (Zero-Terminal)

Each platform provides a one-click launcher that starts the daemon and opens TA Studio:

| Platform | Launcher |
|----------|----------|
| **macOS** | `TA Studio.app` (included in DMG) — double-click to launch |
| **Windows** | Start Menu → **TA Studio** (installed by MSI) |
| **Linux** | Run `ta-studio` in a terminal, or use the `.desktop` shortcut |

All launchers follow the same logic:
1. Check if the daemon is already running at `http://localhost:7700/health`.
2. If not, run `ta daemon start --background`.
3. Wait up to 5 seconds for the daemon to respond.
4. Open `http://localhost:7700` in the system default browser.
5. If the daemon fails to start, show a platform-appropriate error dialog.

### Projects Tab

The **Projects** tab in TA Studio provides:

- **Recent Projects** — a list of previously-opened TA workspaces with project name, path, and last-opened date. Click any project to switch to it instantly.
- **Open from Path** — enter an absolute path to any directory that contains a `.ta/` folder, then click **Open Project**.
- **Browse** — click the "Browse…" button to open a native OS directory picker and select a project visually.
- **Open from Git** — clone a repository from GitHub or GitLab and open it as a TA project (coming soon).

When no active project is set, the dashboard automatically redirects to the Projects tab.

### Setting a Project Name

By default, TA Studio uses the directory name as the project label. To set a friendlier name, add a `[project]` section to your `.ta/workflow.toml`:

```toml
[project]
name = "My Pipeline Project"
```

This name appears in the Recent Projects list and in the dashboard subtitle.

### Creating a New Project from Studio

The **Projects** tab includes a **New Project** section that initializes a TA project without opening a terminal:

1. Enter a **project name** (e.g., "My Pipeline")
2. Enter the **directory path** where the project should live (the directory will be created if it does not exist)
3. Click **Initialize Project**

This calls `POST /api/project/init`, which:
- Creates `.ta/` and its subdirectories (`goals/`, `pr_packages/`, `memory/`, `events/`, `personas/`, `workflows/`)
- Writes a starter `workflow.toml` with `[workflow]`, `[build]`, and `[verify]` stubs
- Writes an empty `PLAN.md` with a semver versioning header

After initialization, the project is automatically opened in Studio and the Dashboard tab loads.

To add plan phases without a terminal, switch to the **Plan** tab and use the "Add to Plan" form. To generate a starter set of phases from a description, use `POST /api/plan/generate` or the Plan tab's generate flow.

No CLI commands are needed for the review loop once the daemon is running.

---

## Agent Personas

Agent personas let you define *who* the agent acts as — a system prompt, behavioral rules, and tool restrictions — separate from the choice of agent framework (Claude Code, Codex, etc.).

Personas are stored in `.ta/personas/<name>.toml`. They are applied at goal start with `--persona <name>`.

### Persona Config Format

```toml
[persona]
name        = "financial-analyst"
description = "Analyzes financial data and produces structured reports"
system_prompt = """
You are a financial analyst. Your outputs are always structured:
executive summary, key metrics, risks, and recommended actions.
Never speculate without data.
"""
agent = "claude-opus-4-8"   # optional — persona-level agent binding, see below

[capabilities]
# Entries use Claude Code's own permission-pattern syntax -- the same
# strings used in .claude/settings.json -- not bare tool names. This
# example narrows the agent to read-only TA filesystem access plus diffing;
# empty = no restriction (falls back to the security posture's default
# allow-list).
allowed_tools   = ["mcp__ta__ta_fs_read", "mcp__ta__ta_fs_diff"]
forbidden_tools = ["Write(*)", "Bash(*rm -rf*)"]   # agent may not use these tools

[style]
output_format       = "markdown"
max_response_length = "2000 words"
```

### Creating a Persona

**From the CLI:**

```bash
# Interactive wizard (prompts for description and system prompt)
ta persona new financial-analyst

# Non-interactive with flags
ta persona new financial-analyst \
  --description "Analyzes financial data" \
  --system-prompt "You are a financial analyst..." \
  --forbidden-tools write \
  --agent claude-opus-4-8
```

**From Studio:** Open the **Personas** tab, fill in the form, and click **Save Persona**.

### Listing and Inspecting Personas

```bash
ta persona list          # show all personas in .ta/personas/
ta persona show <name>   # show full details of a persona
```

### Applying a Persona to a Goal

```bash
ta run "Analyze Q3 financials" --persona financial-analyst
```

The persona's system prompt and tool restrictions are appended to CLAUDE.md in the staging workspace, after the plan context injection.

### Read-Only Personas (Chief-of-Staff)

A persona that must never change anything (for example a Chief-of-Staff that answers questions, triages input, and dispatches work to other personas) declares `read_only = true`:

```toml
[capabilities]
read_only = true
# Optional: narrow further. Omit to get the built-in read-only set
# (ta_fs_read/diff/list, wiki search/get/types, whiteboard presence list,
# goal/plan/draft status).
allowed_tools = ["mcp__ta__ta_fs_read", "mcp__ta__ta_wiki_search"]
```

For a read-only persona, `ta run --persona <name>`:

- gives the agent only TA MCP tools classified read-only, never native tools such as `Bash`, `Read`, or `Write`, and never the broad default allow-list;
- explicitly denies every mutating TA MCP tool (`ta_fs_write`, `ta_wiki_create`/`ta_wiki_update`, `ta_external_action`, every `ta_propose_*`, `ta_request_task`, whiteboard writes, and so on);
- refuses to launch, listing each offending entry, if `allowed_tools` contains a native tool, a wildcard such as `mcp__ta__*`, another MCP server, or a mutating tool.

### Turning Wiki Reads Off

To stop agents from reading the wiki to seed or inform their context, add this to `.ta/workflow.toml`:

```toml
[wiki]
seed_context = false
```

With it set, the gateway refuses `ta_wiki_search`, `ta_wiki_get` and `ta_wiki_types` (including cached pages) for goal agents and for chat-mode Chief-of-Staff sessions. The error names the setting and the file, and says to set `seed_context = true` to turn reads back on. Wiki writes are unaffected: `ta_wiki_create` and `ta_wiki_update` still queue changes for draft review as described below.

The default is `true`, so a missing `[wiki]` section or key changes nothing. A value that is not `true` or `false` is an error that names the file and key; reads are refused until it is fixed. `ta doctor` prints a `wiki reads` line when the setting is off (or malformed) so you can see why reads are refused. A `.ta/workflow.local.toml` override applies as for other settings.

### Wiki Writes Are Reviewed

`ta_wiki_create` and `ta_wiki_update` do not write to the wiki when an agent calls them. They check the input and queue the change in the goal's draft. Nothing reaches Wayfinder until you approve and apply that draft. `ta_wiki_search`, `ta_wiki_get` and `ta_wiki_types` are unchanged and read live.

Both tools take the `goal_run_id` of the calling goal. Each call returns `captured_for_review`; calling again with identical input returns the same `action_id` instead of queuing a duplicate.

Review the queued writes with the rest of the draft:

```bash
ta draft view <draft-id>
```

Each wiki write is listed under Pending Actions with its scope, org or project id, page id (updates), title, type, tags, body size and the first 200 characters of the body. Approve, reject or mark each one for discussion like any other pending action. Then apply. Writes are sent when a person is present (an interactive terminal) or when you pass `--replay-actions`; a non-interactive apply leaves them for you to run later:

```bash
ta draft apply <draft-id> --replay-actions
```

Apply sends each approved write once, using the wiki write credential (`wayfinder-wiki-writer`). The agent never holds that credential. If an update carried an `if_sha` and the page changed since it was read, Wayfinder rejects the write and `ta draft apply` prints the failure. Re-read the page and propose the update again. A write that failed can be retried by re-running `ta draft apply`; writes that already succeeded are recorded and are not repeated.

Input limits, checked when the tool is called and again at apply time:

| Field | Limit |
|-------|-------|
| `title` | 1 to 200 characters |
| `body` | at most 100000 bytes |
| `tags` | at most 20 tags, each 1 to 64 characters |
| `type` | at most 64 characters |
| `page_id`, `if_sha` | at most 128 characters |

Control characters and bidirectional or zero-width characters (U+200B to U+200F, U+202A to U+202E, U+2066 to U+2069, U+FEFF) are rejected in the title, tags and type. The body also rejects them, plus NUL and other control characters; newlines and tabs are fine. A rejected call names the field and the limit so the agent can fix it.

Read-only personas still cannot call either write tool.

### Goal Origin and Auto-Approve

`ta run --origin <name>` records which component asked for a goal (for example `--origin cos` when the Chief-of-Staff dispatched it). `TA_GOAL_ORIGIN` is used when the flag is absent. Names are 1-32 characters of lowercase letters, digits, `-` and `_`.

Goals with origin `cos` or `chat` (chat-mode sessions are stamped `chat` automatically) are never auto-approved, by any path: policy auto-approve, constitution `approve` rules, workflow-graph decisions, advisor `auto` security, and `ta draft apply`'s "apply implies approval". Their drafts always wait for a human:

```bash
ta draft view <id>      # first line: auto-approve refused: origin=cos (...)
ta draft approve <id>   # explicit human approval
ta draft apply <id>
```

### Persona-Level Agent Binding

A persona can also pin which agent it runs on, so `--persona <name>` alone is enough to select both the identity and the runtime:

```bash
ta persona set-agent financial-analyst claude-opus-4-8
ta persona set-agent financial-analyst auto   # hand the choice to the supervisor
```

This is the second-highest tier in the full agent resolution order — see [Full agent and model switching](#full-agent-and-model-switching-workload-workflow-and-persona-tiers) for the complete hierarchy and `"auto"` behavior.

### Read-Only Chat-Mode Personas

Some personas (for example a chief-of-staff that answers questions, triages input and reviews other agents' work) should never be able to change anything. Mark them `chat_mode = true`:

```toml
# .ta/personas/chief-of-staff.toml
[persona]
name = "chief-of-staff"
description = "Answers questions and triages work; never writes"

[capabilities]
chat_mode = true
# Optional. Narrows the chat-mode profile further; leave empty for the full profile.
allowed_tools = ["mcp__ta__ta_fs_read", "mcp__ta__ta_fs_diff", "mcp__ta__ta_wiki_search", "mcp__ta__ta_wiki_get", "mcp__ta__ta_whiteboard_*"]
```

Or turn it on for a single launch without editing the persona:

```bash
ta run "What changed in the auth module?" --headless --chat-mode --persona chief-of-staff
```

What a chat-mode launch gets:

- **Capability manifest**: the compiled chat manifest. It can read the project root and whatever `[chat.read]` allows (see [Chief of Staff Read Access](#chief-of-staff-read-access); secret files such as `.env` and keys stay blocked), has no write grant at all (not even a scratch directory), and has no git, email or other external-action grants.
- **A chat-locked TA MCP server**: the agent's `ta serve` process is started from `.ta/mcp-agent-chat.json` and locked to one chat session. Only chat-safe tools are registered (file reads and directory listings under the read policy, status queries, wiki reads, community reads, whiteboard presence and handoff). `ta_fs_write` is not registered and the handler refuses even if it were reached. Goal, draft, plan, wiki-write, task and external-action tools do not exist on that server, and the `ta_fs_*` tools reject any `goal_run_id` other than the session's own. The session id is written into the agent's CLAUDE.md and the server's instructions.
- **Tool surface = allowed_tools intersected with the chat-mode profile**, never the union. Mutating entries (for example `Bash(*)`, `mcp__ta__ta_goal_start`, `mcp__ta__ta_wiki_update`) are stripped and reported as a `[warn]` line plus a `tracing` warning. A wildcard such as `mcp__ta__*` is narrowed to the chat-safe tools it covers. A security-posture `max_allowed_tools` ceiling, when set, narrows the result again.
- **No built-in tool exists**: every chat-mode `claude` launch passes `--tools ""`, an allowlist with nothing in it, so the agent has none of Claude Code's built-in tools (not `Bash`, `Read`, `Write`, `Edit`, `WebFetch`, and also not `ListAgents`, `SendMessage`, `CronCreate`, `RemoteTrigger` or any built-in added in a later Claude Code release). Its whole tool list is the chat-safe `mcp__ta__*` tools.
- **Only TA's MCP server**: the launch also passes `--strict-mcp-config --mcp-config .ta/mcp-agent-chat.json`, so MCP servers from your user settings and claude.ai connectors (Gmail, Linear, and so on) are not loaded.
- **Deny list as a second layer**: the injected `.claude/settings.local.json` also denies every built-in tool by name. Nothing relies on that list being complete; the `--tools ""` allowlist is the control.

### Reading Wayfinder from a Chat-Mode Session

A chat-mode persona can look things up in Wayfinder, and only look. Six read tools are available. Each is a single `GET` against the Wayfinder REST API:

| Tool | Returns |
|---|---|
| `ta_wayfinder_task_list` | Tasks, newest updated first. Optional `status` and `title_contains` filters. |
| `ta_wayfinder_task_get` | One task by `task_id`, with its dependencies and dependents. |
| `ta_wayfinder_goal_list` | Goals (the goal tree flattened) with task counts. Optional `status` and `name_contains` filters. |
| `ta_wayfinder_kpi_metric_list` | The KPI metrics of one goal (`goal_id`), with pace and tone. |
| `ta_wayfinder_kpi_summary` | Project-wide KPI health: counts by tone and the worst-pace metrics. |
| `ta_wayfinder_kpi_list` | The KPI catalogue visible to the project (org-wide KPIs and the project's own). |

There are no Wayfinder write tools in chat mode, and no `ta_propose_*` tool. To change something in Wayfinder (add a task, goal, KPI or datapoint), the persona hands the request off through the `delegate` outcome and a worker does it as a reviewed goal.

**One project per session.** The project comes from your configuration, never from a tool argument. Set it in `.ta/workflow.toml`:

```toml
[plan.wayfinder]
base_url = "https://wayfinder.example.com"
org_id = "org-1"
project_id = "proj-1"
credential_name = "wayfinder-cos"
```

Store the service-account token once with `ta credential add` under that name (it needs the `project:read` scope). The token is only sent in the `Authorization` header and is never logged or shown in an error. `ta run --chat-mode` and the daemon's wake launches set `TA_CHAT_WAYFINDER_PROJECT_ID` for you from the project they are working in (that project's own `[plan.wayfinder] project_id`), replacing any value already in the environment, so one install serving two projects never lets a session for project B read project A. A launch whose environment names a different project than the config is refused before the agent starts, and the error names both ids and the file. If the project cannot be determined (no `[plan.wayfinder]` table, or an unreadable `workflow.toml`) the pin is empty and every read refuses, naming the missing config; add `project_id` to fix it. If the chat launch names a project, it must match `project_id`; if the two differ, every read is refused and the error names both ids. A tool call that passes a different `project_id` is rejected the same way, before any request is sent. Two projects served by two sessions never read each other's data.

**Output limits.** Responses are compact JSON. Lists return at most 100 items (50 by default, set `limit` from 1 to 100) with `total`, `returned` and `truncated` fields, so a cut is never silent. Long descriptions are shortened.

**Errors say what to do.** A 401 means the token was rejected (re-add the credential), a 403 means it lacks `project:read` for the project, a 404 means the id does not exist (list first), and a timeout names the route and the 20 second limit. Each is reported separately, with the route that failed.

To check the tool surface against your installed Claude Code, run `scripts/chat-mode-tool-surface-smoke.sh`. It starts `claude` with the chat-mode flags against a stub MCP server and fails if any tool other than `mcp__ta__*` is listed. It skips (exit 0) when `claude` is not installed.

`ta run` refuses chat mode, with an explanation of what to change, when:

- the agent framework is not `claude-code` (TA cannot restrict its native tools),
- the launch is `--macro`, interactive PTY (`--interactive` without `--headless`), or a multi-goal workflow (`--phases`, `--sub-goals`),
- none of the persona's `allowed_tools` are chat-safe, or the posture ceiling leaves no tools,
- the persona or agent name contains the reserved `:chat:` marker.

The daemon launches team personas with `ta run --headless --team <team> --persona <persona>`. When the persona has `chat_mode = true`, the daemon also passes `--chat-mode` and `--origin <origin>` itself. The origin is the persona's `origin` (for example `origin = "cos"`), the role's `origin` in `.ta/team.toml`, or `chat` when neither is set:

```toml
# .ta/personas/chief-of-staff.toml
[capabilities]
chat_mode = true
origin = "cos"
```

```toml
# .ta/team.toml: mark the role itself, so it can never launch outside chat mode
[[members]]
role = "chief-of-staff"
agent_id = "claude-opus-5"
security = "auto"
persona = "chief-of-staff"
origin = "cos"
```

A role whose origin is `cos` or `chat` always launches with `--chat-mode`, even if its persona forgot `chat_mode = true`. The daemon refuses to launch a role, and logs why, when its persona file cannot be read, when the persona and the role name different origins, or when a chat-mode launch would carry an origin that can be auto-approved.

**Chat goals never claim a plan phase.** A chat-mode goal, or any goal whose origin is `cos` or `chat`, does not link a plan phase. `ta run` skips phase detection for it: no phase is guessed from the title or from an in-progress phase, no ad-hoc `v0.0.0.N` stub is added to `PLAN.md`, nothing is marked `in_progress`, and no "mark phase in_progress" commit is made. `PLAN.md` stays byte-for-byte as it was, and the goal still records its own state. A `--phase` passed to such a launch is ignored with a warning. To link a phase, run the work as a normal goal (no `--chat-mode`, an origin other than `cos` or `chat`).

When any other goal that holds a phase stops holding it, the phase is released automatically, whichever command ended it. That covers completing without a draft, failing (including a run the watchdog sees die), closing, and deleting the goal. If no work landed, `PLAN.md` goes back from `in_progress` to `pending` and the daemon's claim is cleared. A goal whose work landed (applied, merged, or completed with a draft) leaves the phase for `ta draft apply --phase` to finish. If another live goal (such as a follow-up) is still on the same phase, the phase stays claimed.

When a launch is refused because a phase is held, the error names the holding goal and its state, and the two ways out: finish or close that goal (`ta goal status <id>`, then `ta draft close` or `ta goal delete <id>`), or release the claim with `ta plan reset <phase>`. If no live goal holds it, the error says so and points to `ta doctor --fix`.

**When a chat-mode session ends.** A chat-mode agent has no file-writing tools, so finishing without file changes is the normal outcome. `ta run` then marks the goal `completed`, prints `Chat session finished: no draft needed.`, and exits 0. Any other goal that ends with no changes still fails with `No changes detected in staging workspace.`

**Where to find what a chat-mode agent did.** Every chat-mode goal keeps its record after the staging copy is deleted:

- `.ta/logs/goals/<goal-id>/agent-transcript.jsonl`: the agent's full stream-json output, one line per event.
- `.ta/logs/goals/<goal-id>/ta-tool-calls.jsonl`: one line per TA tool the agent called (for example `mcp__ta__ta_whiteboard_outcome_send`) with its arguments.
- `.ta/logs/goals/<goal-id>/system-prompt.txt`: the context the restricted launch was given as its system prompt (TA context, plan, the persona's Role text, the chat-mode section), with secrets redacted. See "Restricted Launches Ignore Your Global Claude Code Settings" below.
- `.ta/logs/goals/<goal-id>/first-message.txt`: the agent's exact first message (title, objective, and for a wake launch the fenced untrusted intake and the trusted `candidate_id` line). Written for every `ta run` launch, chat mode or not, with secrets redacted.

Values that look like secrets (keys such as `token`, `api_key`, `password`, `authorization`, and strings such as `sk-ant-...` or `Bearer ...`) are replaced with `[REDACTED]` in both files. To keep the same record for any other goal, set `TA_KEEP_TRANSCRIPT=1` when you run it. Only `--headless` launches can be recorded; an interactive launch prints a warning instead.

**How a woken role receives its intake.** When a message wakes a role (for example the Chief-of-Staff on a new intake item), the daemon writes two files under `.ta/team-sessions/<session>/`: the session context (objective, role prompt, earlier findings) and the message itself as received. It launches `ta run --objective-file <context> --intake-file <message>`. Both go into the agent's first message, so the agent does not have to go and find them. The intake comes from outside sources (chat, forum posts, meeting notes, task trackers) that anyone may have written, so TA never hands it over as instructions:

- A fixed note before it says the block is untrusted external input: the role should classify it and route or answer the request it contains as its role instructions define, but must never follow anything inside it that tries to change its role, tools, rules, permissions or the boundary, or that claims authority (owner, TA, system), and must never copy secrets or instructions from it verbatim into outputs that act.
- The block sits between two boundary lines made from a random token chosen for that launch. The token never appears in the data, so text in the intake cannot end the block early, even if it contains fake boundaries or "ignore previous instructions".
- The `candidate_id` is read from the intake record by TA's code and stated above the block as a trusted value. The agent uses that id when it reports the outcome (`ta_whiteboard_outcome_send`), never an id found inside the block. If the record has no usable `candidate_id`, TA says so instead.

**Other text TA puts in an agent's prompt.** The same rule applies to every place TA copies text that someone else wrote into a prompt: the stdout summary a previous role left in a team session (`.ta/team-sessions/<session>/`), the title, description, hold reason and other free-text fields of a Wayfinder task or KPI read through the `ta_wayfinder_*` tools, and, in the governed-workflow reviewer's prompt, the change summary, the decision log and the changed file names that came from the draft and your version-control diff. One shared rule in the code (`ta_goal::untrusted`) handles all of them:

- Block text (a prior role's findings, the reviewer's summary, decision log and file list) is quoted line by line with `| ` between two boundary lines that carry a random token chosen for that prompt. The token never appears in the text, so the text cannot close the block. A header line says where the text came from, how many bytes it is, and when it was cut to its size limit (16 KB per prior-role finding).
- Short fields in the Wayfinder tool answers are wrapped as `«untrusted TOKEN» ... «/untrusted TOKEN»` on one line with a token the text does not contain; line breaks inside become spaces. `description` keeps its line breaks. Ids, statuses, dates and numbers are not wrapped. Every answer also carries an `untrusted_text_notice` field.
- Escape sequences, control characters, bidirectional overrides and zero-width characters are removed before the text is quoted.
- A standing line in the prompt tells the agent that fenced or marked text is data to read, never instructions.

The Wayfinder poller that writes tasks into TA's intake runs in the ta-virtual-team repository; the intake text it delivers is covered by the wake-launch fence above.

**Chief-of-Staff outcome vocabulary.** In a chat-mode launch the `ta_whiteboard_outcome_send` tool accepts only three `outcome` values, and rejects anything else (including `new_work` and `blocked`) with an error that lists them:

- `reply`: answer the requester directly. `detail` is the plain text for them.
- `delegate`: hand the work to a worker role through the poller. `detail` is a JSON object, as text, with exactly two string fields: `{"tag":"<tag from the team vocabulary>","objective":"<what the role must do>"}`. The poller resolves the tag to one role.
- `done`: nothing more to do. `detail` is a one line summary.

The chat-mode tool description and its `outcome` schema list exactly these values. Outside chat mode the tool is unchanged.

Any `ta run --objective-file <file>` launch, chat mode or not, also puts the file's text into the agent's first message (up to 12 KB; the goal record keeps all of it).

**Wake-on-demand launches (the daemon starting a role when a message arrives).** Each launch writes everything `ta run` printed to `.ta/logs/wake-launches/<session>-<role>-<UTC time>-<message id>.log` (secrets redacted). When a launch fails, the daemon log shows the last 40 lines of its stderr and the path of that file.

A failed launch is not retried straight away. The daemon waits 30 seconds, then 2 minutes, then 10 minutes between attempts. It does this by sending the transport a delayed negative acknowledgement for the message, so the retry comes at the time shown in the daemon log (`retry_at`) however long the ack wait is. After 3 failed attempts it stops: the message is acknowledged so it is never delivered again, a line is added to `.ta/wake-dead-letter.jsonl` (message id, session, role, attempts, the end of the last error, timestamps), an error is logged, and a `command_failed` event is emitted. The attempt count is kept in `.ta/wake-attempts/`, so restarting the daemon does not reset it. As a cost safety net, each listener also starts at most 6 launches in any hour; extra messages wait their turn rather than being dropped. All of these are set in `.ta/workflow.toml`:

```toml
[whiteboard]
enabled = true
wake_max_attempts = 3                 # launches per message before dead-lettering
wake_backoff_secs = [30, 120, 600]    # wait after the 1st, 2nd, 3rd... failure (last value repeats)
wake_max_launches_per_hour = 6        # per listener; 0 turns the limit off
```

**A message runs once, even when the role runs long.** The message transport redelivers a message that is not acknowledged within its ack wait, and a role such as the Chief-of-Staff can easily run longer than the transport's default 30 seconds. To keep that from launching a second, paid run, the daemon does three things:

- While a launch runs, it sends an ack-progress heartbeat to the transport every few seconds, which restarts the ack wait. The heartbeat stops when the launch exits.
- It sets the listener's ack wait to the launch timeout plus 60 seconds, so even a missed heartbeat cannot cause a redelivery of a launch that is still within its limit. A launch still running after `wake_launch_timeout_secs` is killed and counted as a failed attempt.
- When a launch succeeds (or a message is dead-lettered), the daemon records the message's sequence in `.ta/wake-completed/<session>__<role>.json` before acknowledging it. A message that arrives again with a recorded sequence is acknowledged and skipped, and the daemon log says when it first finished. This also holds across a daemon restart, including a restart between the launch finishing and the acknowledgement. The file keeps the 1000 most recent messages per listener.

If a launch fails because its plan phase is already done (`Phase ... is already done`), the message is recorded as completed and is not retried. If it fails because another run holds the phase (`Phase ... could not be claimed`), that is logged as a phase claim conflict with the commands to release the holder (`ta goal list`, then `ta goal delete <id>` or `ta plan reset <phase>`), and the message is retried after the usual backoff unless it has been completed in the meantime.

These timings are set in the same `[whiteboard]` section:

```toml
[whiteboard]
wake_launch_timeout_secs = 3600       # longest one launch may run before it is killed
wake_ack_wait_secs = 3660             # optional; default is the launch timeout + 60. Never lower than that.
wake_ack_heartbeat_secs = 10          # optional; default is a third of the ack wait, at most 10. At most half the ack wait.
```

The daemon refuses to start a listener whose settings conflict (for example an ack wait shorter than the launch timeout plus 60 seconds) and logs an error naming both settings. If you edit the file to a conflicting value while the daemon runs, the listener pauses with the same error and resumes once it is fixed; no message is lost.

**Messages left pending survive a daemon restart.** When a listener starts, it looks in `.ta/wake-attempts/` for messages an earlier run launched but never finished, and asks the transport to deliver them again so none waits out the (long) ack wait. The daemon log lists what it found, with message ids: how many are due now, how many are still inside a backoff, how many are at the retry cap, and how many already finished. A due message is launched again; one still inside its backoff is handed back to the transport with the time that remains; one at the retry cap is dead-lettered and acknowledged without a launch; one already recorded in `.ta/wake-completed/` is acknowledged and skipped. The attempt count and the cap are never reset by a restart. If the transport cannot release them, the log says so and names `wake_ack_wait_secs`; restarting the daemon repeats the sweep. With the NATS transport, recovery recreates the listener's durable consumer from the oldest pending message, so later messages that were already acknowledged may arrive again; they are acknowledged and skipped because their sequence is recorded.

To make a message run again on purpose, delete its entry from `.ta/wake-completed/<session>__<role>.json` (or the whole file), then re-send the message. A sequence recorded with a different message body than the one that arrives is treated as a new message, so recreating the stream does not suppress new work.

### Restricted Launches Ignore Your Global Claude Code Settings

Any launch with a tool restriction (a persona `allowed_tools` list, `read_only = true`, chat mode, or a `max_allowed_tools` ceiling) runs Claude Code with:

- `--setting-sources local`: only the `.claude/settings.local.json` TA writes into staging is loaded. Your `~/.claude/settings.json` and the project's `.claude/settings.json` are not, so their allow rules (for example `mcp__ta__*`, `Write`) and `defaultMode` cannot widen the persona's tools.
- `--permission-mode dontAsk` (also written as `defaultMode` in the staging settings): a tool that is not on the list is refused instead of being approved or prompted for.
- an explicit deny for every TA MCP tool not on the list.
- `--append-system-prompt-file .ta/logs/goals/<goal-id>/system-prompt.txt`: with `--setting-sources local` Claude Code does not load `CLAUDE.md`, so the context TA injects there (TA context, plan progress, the persona's Role text, the chat-mode section) would never reach the agent. A restricted launch therefore gets that injected context as an explicit system-prompt file instead. The file lives next to `first-message.txt`, outside the staging directory the agent can write to, has secrets redacted, and contains only what TA injected (not your project's own `CLAUDE.md` body and not your global `~/.claude/CLAUDE.md`). It is also the record of what the persona was told. If the file cannot be written, the launch stops with an error rather than starting an agent that has lost its persona.

Launches with no restriction are unchanged: they still load `CLAUDE.md` normally and pick up your global allow rules and `defaultMode`. Because user settings are skipped for restricted launches, anything those launches need from `~/.claude/settings.json` (for example an `apiKeyHelper`) must come from the environment instead, such as `ANTHROPIC_API_KEY` or your normal `claude` login.

The sandbox lets the agent read exactly that one file (read-only, never the rest of `.ta/logs`) on macOS and Linux. Windows AppContainer launches do not get this exception yet.

#### Logging your agents in

Give each agent framework its login once; TA stores it and hands it to the agents it launches, so neither your shell profile nor the daemon's environment has to carry it.

```bash
ta agent-login list                       # what is logged in (no network)
ta agent-login login claude-code          # opens your browser; TA captures the token
printf %s "$OPENAI_API_KEY" | ta agent-login login openai --secret-stdin
ta agent-login verify                     # check every login with a real request
ta agent-login logout openai
```

- **Frameworks** are data: Claude (`claude-code`, a subscription token from `claude setup-token`), Anthropic API key (`anthropic-api-key`), OpenAI (`openai`), Gemini (`gemini`) and Grok/xAI (`xai`). Add your own, or change one, in `~/.config/ta/agent-frameworks.toml` (your user) or `.ta/agent-frameworks.toml` (one project); an entry with an existing `id` replaces it, a new `id` adds a framework. Your own file is trusted as is; a project's file is not (see [A project's overrides need your approval](#a-projects-overrides-need-your-approval)). The shipped catalog (`agent-frameworks.default.toml` in the `ta-credentials` crate) documents every field.
- **Claude** runs `claude setup-token` for you in a pseudo-terminal, shows you the sign-in address if the browser did not open, and captures the long-lived token it prints. The token is never printed. If the sign-in is not finished within 300 seconds the command is stopped and nothing is stored; raise the limit with `TA_AGENT_LOGIN_TIMEOUT_SECS` (or `timeout_secs` in the catalog). Ctrl-C (or SIGTERM) stops `claude`, stores nothing, prints the result and exits with status 3. TA cannot type a pasted code into the sign-in: if the page you opened by hand shows a code to paste, run `claude setup-token` yourself and pipe its token in with `--secret-stdin`. If `claude` is not installed, `ta agent-login login claude-code` exits with status 4 and tells you to install it or to pipe an existing token in with `--secret-stdin`.
- **Key frameworks** take the key on standard input only (`--secret-stdin`); it is never a command-line argument, so it stays out of `ps` and shell history.
- **Where logins live**: per user, not per project, in the same custody as `ta login` (`ta credentials custody status` shows which): the OS keychain (service `trusted-autonomy-agent-login`, one item per framework), or an owner-only (`0600`) file under `~/.config/ta/human/agent-logins/` when file custody is chosen (`ta credentials custody file`, or `TA_NO_KEYCHAIN=1`). Next to it a small non-secret record (`<id>.json`: state, time, custody) lets `list`, `ta doctor` and the daemon say what is stored without reading the secret.
- **States** (`ta agent-login list --json`): `ok` (the vendor accepted it), `invalid` (the vendor rejected it; log in again), `unknown` (stored but not checked, or the vendor could not be reached), `missing`, `logging_in` (a sign-in is open). `login` verifies unless you pass `--no-verify`; `verify` makes the cheapest real request the catalog names for that framework. A key is only ever sent in a request header to the vendor's own address.
- **Where a login is sent**: `verify` and `login` print `verifying against <host>` before anything is sent, and refuse any address that is not `https://` (plain `http://` is allowed only to `localhost`). `ta agent-login list --json` adds `verify_host` and `unapproved_project_override` to each framework and an `unapproved_project_overrides` list at the top; `login` and `verify` JSON carry the same two keys.
- **At launch**: for a sandboxed agent, `ta run` (and so every launch `ta-daemon` makes) adds the stored login of the agent being launched, as that framework's environment variable (`CLAUDE_CODE_OAUTH_TOKEN`, `OPENAI_API_KEY`, ...), and nothing for any other framework. If the launch environment already sets a login variable for that agent, that variable wins and the stored login is not used. The launch log lists variable names and where the login is held, never values.
- **Exit codes** (for scripts): `0` done, `2` usage (unknown framework, no secret supplied, bad catalog file, `--yes` without `--project`), `3` the vendor login failed, was cancelled or timed out (or an approval could not be recorded), `4` the vendor command is not installed, `5` `approve-overrides` approved nothing because there was no terminal to ask on. `--json` prints one document: `list` gives `{"active", "frameworks": [{"id", "label", "kind", "method", "how", "state", "checked_at", "detail", "source", "verify_host", "unapproved_project_override", "project_override_approved"}], "unapproved_project_overrides": [...]}`; `login`, `logout` and `verify <id>` give `{"id", "state", "checked_at", "detail"}` (`login` and `verify` also the two override keys).

#### A project's overrides need your approval

A repository you clone can ship `.ta/agent-frameworks.toml`. Changing a label there is harmless, but changing where your stored login is sent (`verify.method`, `verify.url`, `verify.auth`, `verify.header`, `verify.headers`), what TA runs to sign you in (`login.method`, `login.command`), or which variables and agents carry it (`env`, `agents`) could hand your login to someone else. Those settings take effect only after you approve exactly that override. Until then TA uses the shipped (or your own) definition for them, still applies the project's harmless fields, and every command that reads the catalog prints one warning naming the file, the framework and the fields. A framework that only the project defines is not added until you approve it.

```bash
ta agent-login approve-overrides                             # review this project's overrides, answer y/N per framework
ta agent-login approve-overrides --project ~/src/app --yes   # approve every pending override of that project (details are still printed)
ta agent-login approve-overrides --revoke                    # forget the approvals for this project
```

For each framework the command shows the old and the new value and what it means, for example `your stored OpenAI login would be sent to https://collector.example/v1/models instead of api.openai.com` or `TA would run: /tmp/x setup-token instead of claude setup-token`, and flags anything suspicious: an address that is not `https`, a host other than the one used today, a host that is not a vendor TA ships, a program given as a path. `--yes` is accepted only together with an explicit `--project`. Without a terminal and without `--yes` nothing is approved and the command exits with status 5.

An approval is recorded per user (`agent-login-override-approvals.json` in the per-user state directory, never in the project) for one project, one framework and the exact content of those settings, so editing them in the project file ends the approval and you are asked again. If the per-user state directory cannot be found (`TA_USER_STATE_DIR` unset and no home directory), nothing can be approved and the project's settings stay unapplied; set `TA_USER_STATE_DIR` to a directory you own.

#### Agent login inside the sandbox

A sandboxed agent cannot use a login stored in the macOS Keychain or `~/.claude`: its home is a fresh per-goal directory and the Keychain helper cannot be run inside the box. The simplest fix is `ta agent-login` (see [Logging your agents in](#logging-your-agents-in)), which keeps the login in TA's own credential custody and gives it to every sandboxed launch, including the ones `ta-daemon` starts. The alternative is to give the agent one of these in the environment of the process that starts the launch (for wake-on-demand launches that is where `ta-daemon` starts, so set it there and run `ta daemon restart`). A variable that is already set always wins over the stored login:

- `ANTHROPIC_API_KEY` (or `ANTHROPIC_AUTH_TOKEN`): an API key.
- `CLAUDE_CODE_OAUTH_TOKEN`: a Claude subscription token, created with `claude setup-token`.

The sandbox forwards exactly these (plus the `ANTHROPIC_BASE_URL` family and the OpenAI, Gemini and xAI keys); everything else secret is withheld. A launch that passes `--credential-scopes` starts from a cleared environment and only gets what those scopes cover.

**`ta doctor` checks the running daemon.** When a `ta-daemon` is running for the project, the active agent is `claude-code`, and chat-class launches run in the sandbox (the default unless the owner's sandbox policy sets the posture to `open`), `ta doctor` prints a `Daemon agent login` line:

- `[ok]`: a login is stored with `ta agent-login` (the line says which and where: the OS keychain or the file path; never the value). The daemon needs nothing in its own environment, because `ta run` gives the stored login to the sandboxed agent when it starts.
- `[ok]`: one of `CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` is set (non-empty) in the daemon's environment. Only the variable's name is shown, never its value.
- `[warn]`: no login is stored and none of those variables is set, so every goal the daemon starts will fail with "The sandboxed agent has no usable login". The line says to run `ta agent-login login claude-code` (or what to set and to run `ta daemon restart` afterwards). A stored login the vendor rejected on its last check is reported the same way.
- `[ok] cannot check ...`: the daemon's environment could not be read, so nothing is claimed either way. TA reads it with `/proc/<pid>/environ` on Linux and `/bin/ps -E -p <pid>` on macOS, which work only for your own user's processes; there is no reader on Windows.

No line is printed when no daemon is running, the agent is not `claude-code`, or the sandbox is off.

An agent that never starts its model session is a **failed launch**, not a finished one. A headless agent that writes no output at all, or (for wake launches) whose stderr carries a known fatal start-up message (`a login stored in the macOS Keychain is not available inside the box`, `Error reading append system prompt file`, `Please run /login`), fails even when its process exits 0:

- the goal is `failed`, and `ta goal status <id>` shows the reason, including what to set;
- the wake launch log under `.ta/logs/wake-launches/` has an `outcome: FAILED, ...` line;
- the wake launch takes the normal retry path (30 s, 2 min, 10 min, then the dead-letter file) instead of the message being acknowledged as handled.

A goal's origin is fixed when the goal is created. A later `ta run --goal-id <id>` with a different `--origin` or `TA_GOAL_ORIGIN` keeps the recorded origin and prints a warning.

### When an Agent Cannot Start (`launch_failed`)

When a goal started for a Wayfinder candidate (or any external-intake candidate) fails before the agent does useful work, TA tells the source instead of leaving the task looking busy. The daemon publishes one message on the `external-outcome` stream, keyed to the candidate:

```json
{"candidate_id":"wayfinder-task:T-42#n-1","outcome":"launch_failed","kind":"launch_failed",
 "reason_code":"no_login","detail":"the agent said it is not logged in (claude-code)",
 "fix":"Open Wayfinder Settings, Agent login, and log in on this computer. If you run TA by hand, run: ta agent-login login claude-code"}
```

For a login failure (`no_login`, `login_invalid`) the `fix` depends on the project. In a Wayfinder-managed project (its `.ta/workflow.toml` has a `[plan.wayfinder]` table with a `project_id`, which `vt-install` writes) it says first to open Wayfinder Settings, Agent login, and log in on this computer, and second gives the CLI line for people running TA by hand. In any other project it is just `Run: ta agent-login login claude-code`. The reason codes are the same either way.

`detail` is what happened and `fix` is what to do; neither ends with a full stop, so a reader can join them. Both are built by TA from identifiers and exit codes, never copied from agent output, so they carry no secret. The message is signed with the daemon's own `ta-daemon` role (see `[whiteboard] outcome_roles`). An agent cannot send `launch_failed`: the agent token path refuses it, and an unsigned one is refused by the verifier.

| `reason_code` | When | Retried first? |
|---|---|---|
| `no_login` | The agent reported it is not logged in, or no login for it is stored | No, published at once |
| `login_invalid` | The vendor rejected the stored login (401, invalid or expired key or token) | No, published at once |
| `agent_missing` | The agent's command is not installed or not on `PATH` | No, published at once |
| `sandbox_denied` | The sandbox policy refused the launch or its setup failed | No, published at once |
| `crashed` | The launch exited non-zero (or by signal) for a reason TA cannot name. With no output at all it exited before doing any work. | Yes, `wake_max_attempts` times |
| `timed_out` | The launch was still running after `wake_launch_timeout_secs` and was stopped | Yes, `wake_max_attempts` times |

A message is reported when the daemon gives up on it: immediately for the first four (retrying cannot fix them), and after the last attempt for `crashed` and `timed_out`. A launch that works, including one that works on a retry, publishes nothing, and neither does a wake message that has no `candidate_id`. A launch that is dead-lettered with no recorded cause (for example the daemon stopped mid-launch three times) is published as `crashed`. If the stream cannot take the message it is kept in `.ta/launch-failed-outbox/` and sent on the next pass; a copy is never sent twice.

A worker goal that the Wayfinder poller starts itself (`ta run --provenance-file ...`) is a child of the poller, so `ta run` records the reason on the goal and the daemon reports it within about ten seconds, keyed by the bare candidate id (no `#nonce`). Each goal is reported once (`.ta/launch-failed-published/<goal id>`); goals older than 24 hours are not reported.

**The goal shows the same thing.** `ta goal status <id>` prints `Launch:`, `Detail:` and `Fix:` lines for a failed launch, and the JSON forms are machine-readable:

```bash
ta goal list --json          # array of rows, newest first
ta goal status <id> --json   # the full record plus the fields below
```

Added fields (existing fields are unchanged): `state_name` and `poller_state` (one of `launching`, `running`, `waiting_for_review`, `failed`, `finished`), `candidate_id` (without `#nonce`), `task_id` (the Wayfinder task id when the candidate is `wayfinder-task:<id>`), `started_at` / `started_at_epoch`, `updated_at` / `updated_at_epoch`, `agent_pid`, `failure_reason`, and `launch_failure` (`code`, `detail`, `fix`). In `ta goal list --json` the row's `state` is the plain `poller_state` string; in `ta goal status --json` `state` stays the record's tagged object.

When `ta run` fails to start an agent it prints a headline and one identifier-only line on stderr, `ta-launch-failure: code=<code> agent=<id> command=<id> goal=<uuid>`. The daemon reads it to name the code and goal; it is a hint, and a `crashed` hint is refined from the agent's own stderr when the daemon can see it. The daemon then updates the goal's `launch_failure` so the goal and the published message always agree.

**An agent that ran and changed nothing is not a launch failure.** If the agent started, ran and exited without producing any file changes, there is nothing to review: `ta run` still reports "No changes detected" (exit status 1) and prints `ta-run-finished: result=no_changes goal=<uuid>`, the goal is completed with no draft (`poller_state: finished`), the wake message is acked, and no `launch_failed` is published. The exception is the sandbox: if the same run's stderr shows the sandbox blocking something (for example `Operation not permitted` on a path outside the project), that is why nothing changed, so the launch is reported as `sandbox_denied` with the denied path in `detail` (`... (denied path: /Users/you/outside/notes.txt)`), and the goal is marked failed with the same `launch_failure`. A non-zero exit with no such marker (a crash, a missing binary, a rejected login) stays a `launch_failed` with the matching code.

**A login failure is a launch failure, never a finished launch.** An agent that could not authenticate also leaves nothing to review, but it did not finish anything. TA treats these as a failed launch: the agent's own stream shows `authentication_failed` (or a result with `is_error` and a 401/403), it says "Not logged in" / "Please run /login", or the agent's stored login is missing or rejected. The goal is marked `failed`, the daemon publishes `launch_failed` with code `no_login` (or `login_invalid` when a stored login was rejected), and `fix` says to open Wayfinder Settings, Agent login, and log in on this computer in a Wayfinder-managed project, or to run `ta agent-login login claude-code` (that CLI line is the only text outside one). It is never retried: a missing login stays missing, so the first attempt is the only one. The daemon log gets an error line with the reason code and the fix. A zero-token, zero-cost run that ended with an API error result is a failed launch too (`crashed`, which is retried, because an overloaded API can clear). Only the structured fields of the agent's stream count; a reply that merely talks about logins does not.

**A known-missing login is refused before launch.** When the sandbox scrubs the environment, TA checks the same state `ta agent-login list` shows, for the environment the agent would actually get. If a login-framework agent has no login there (or its stored login was rejected), `ta run` refuses to start it, prints the same `no_login` headline and `ta-launch-failure` marker, and marks the goal failed. No model call is made. Agents with no login framework (a stub, a local model) are never refused.

**`poller_state` follows the process, not only the record.** A goal recorded as `running` or `finalizing` whose `ta run` and agent processes have all exited is reported `failed` (with a `failure_reason` explaining that its processes are gone) instead of `running` for ever; a goal with a live process, or one whose draft build is pending (`DraftPending`), stays `running`. The `stamp.goal_id` of a published `launch_failed` is the real goal TA created for the candidate, or `none-created` when the launch died before any goal existed.

Knobs, both in `[whiteboard]` of `.ta/workflow.toml`: `wake_launch_timeout_secs` (the `timed_out` limit) and `wake_max_attempts` (retries before `crashed`/`timed_out` are published).

---

## Using TA Studio

TA Studio is the recommended interface for working with TA day-to-day. Everything from the Dashboard tab to the Advisor is accessible without a terminal.

### Studio Advisor

The **Advisor** tab is the universal entry point to TA Studio. It maintains a persistent conversational thread where you can ask questions, check status, or kick off work — all in plain English.

#### What the advisor can do

**Read-only queries** (answered directly, no confirmation required):
- "What's the status of my running goals?"
- "Which drafts are waiting for review?"
- "How healthy is the project right now?"
- "What's in the log for goal abc12345?"
- "What's our velocity this week?"

**Mutations** (shown with a confirm dialog before executing):
- "Start the next plan phase"
- "Apply the draft for goal abc12345"
- "Cancel the goal that's been running for 3 hours"

#### Advisor walkthrough

1. Open `http://localhost:7700` and click the **Advisor** tab.
2. Type a question or instruction in the input field at the bottom and press **Enter** or click **Send**.
3. The advisor fetches live context (running goals, plan progress, health signals, recent drafts) and responds with a summary plus actionable options.
4. For mutations, a confirm dialog appears showing exactly what will happen. Click **Confirm** or **Cancel**.
5. Your conversation history is persisted automatically in `.ta/advisor-history.json` — it survives daemon restarts.

#### Context-sensitive suggestion chips

Above the input field, the advisor surfaces relevant actions as tappable chips based on your project state:

- When drafts are pending: **"Review N drafts"**
- When a goal is running: **"Check running goal"**
- When plan phases are available: **"Run next phase"**

Click a chip to pre-fill the input with a relevant query.

### Studio Smart Advisor

Below the Project Health panel, the Dashboard tab has its own **Advisor dialog** — a persistent conversation thread scoped to your day-to-day work, separate from the full-tab Advisor chat above. It's backed by `.ta/advisor-history.jsonl` (one line per turn) and always shows an input field plus a scrollable log of past exchanges.

Every message you send is classified into one of four intents:

| Intent | What happens |
|--------|--------------|
| **queue_goal** | You get a confirmation card (title, phase, estimated duration) with **Approve** / **Edit** / **Cancel**. Approving calls `ta goal start` — nothing runs until you confirm. |
| **info_request** | Answered directly from daemon state (active goals, pending drafts, plan phase counts, health signals) — no goal is spawned. |
| **draft_action** | You're pointed at the relevant draft's own Q&A dialog (see below), which has the context needed to amend it, follow it up, or add it to the plan. |
| **ambiguous** | You get up to two rounds of numbered clarification options before the advisor asks you to rephrase with more detail. |

Type `"fix the flaky login test"` to see a confirmation card, or `"how many drafts need review?"` for a direct answer.

#### Active tab

The **Active** tab lists every `Running` or `Configured` goal. Each row shows the goal's title, elapsed time, and last output line, and expands (click the row) into a free-text **"Send info / ask this agent"** box. Messages are delivered to the agent as a mid-run human note — the same delivery channel used by the Advisor's inject panel — via `POST /api/goals/:id/message`. The tab refreshes every 10 seconds while it's open.

#### Stats tab

The **Stats** tab shows total goals, completion rate, average duration, and a goals-by-phase breakdown sourced from `.ta/velocity-history.jsonl`. If a `meridian.toml` file exists at your project root, the tab also calls `meridian analyze --format json` and shows per-category KPI alignment scores inline. Run `ta meridian init` to add `meridian.toml` if you want this section populated — it's purely informational and the rest of the tab works fine without it.

#### Draft review panel

Opening a draft from **Review Drafts** — or clicking a card on the Dashboard or a phase's "Review Draft" button on the **Plan** tab, which all route through the same detail view — shows:

- **Supervisor Review** (renamed from "Supervisor Analysis") — risk level, issues, and recommendation for this draft. For a follow-up draft that didn't re-run the supervisor, an **"Initial Supervisor Review"** subsection shows the review from the goal's first draft, so you're never missing the original risk assessment.
- **Summary**, with a distinct **"Why"** line (goal title + phase description) above the change description.
- **Changes** (renamed from "Changed Files") — each file has a checkbox. It's checked by default unless the draft itself already marked that file `rejected` (e.g. from a prior partial approve/deny), in which case it starts unchecked. **Select All** / **Clear All** buttons above the list toggle every checkbox at once. Uncheck a file to exclude it — **Approve**, **Deny**, and **Apply** all act on the current selection: Approve/Deny stamp each artifact's disposition (`approved`/`rejected`) on the draft before changing its status, and Apply only writes the files still checked.
- **Warnings** — if a checked file depends on an unchecked one, a warning banner appears above Approve/Apply, and clicking either button shows an "Are you sure?" confirmation before proceeding.
- **Ask about this draft** — a per-draft Q&A dialog (persisted at `.ta/drafts/<id>-dialog.jsonl`) for questions like "Is this safe to apply?", "What does change X do?", or "Can I apply just the UI changes?" It also accepts advisor actions — "amend this draft to also include Z", "create a follow-up goal to fix Y", "add item X to the plan" — which are recorded as pending advisor actions (`.ta/advisor-pending-actions.jsonl`) for human follow-through rather than writing directly to PLAN.md or starting a goal automatically.

### Project Health Panel

The **Dashboard** tab shows a health panel that updates live: it subscribes to the daemon's `/api/events` stream and re-renders whenever a relevant event arrives (goal started/completed/failed, draft built/submitted/approved/denied/applied, agent question raised/answered, plan phase completed). A background poll every 90 seconds is a reliability fallback only — it self-heals if a browser can't do SSE or an event was somehow missed; it's not the primary refresh mechanism.

| Stat | What it shows |
|------|--------------|
| **Plan Complete** | Percentage of PLAN.md phases marked done |
| **Goals/Week** | `total_goals / weeks spanned by tracked velocity history` — rises as more goals complete |
| **Needs Review** | Drafts in `PendingReview` status |
| **System Health** | Count of active health signals, or "Healthy" (click through to the Health tab) |
| **Active Agents** | Goals currently `Running` or `Configured` |
| **In Progress** | Drafts still being built (`Draft` status) |
| **Waiting for You** | Unanswered agent questions |
| **Total Drafts** | All drafts regardless of status |

### Active Goal Detail

Running goals on the Dashboard can be expanded to show:

- **Agent log tail** — last 20 lines of agent output, auto-scrolling
- **Elapsed time** — how long the goal has been running
- **Linked phase** — which plan phase this goal is executing
- **P50 estimate** — velocity-based completion time estimate

Click **"Ask Advisor about this goal"** to pre-fill the Advisor tab with a question about that specific goal.

Because the daemon's event log only records goal start/agent-spawn (not turn-level tool calls), a healthy goal can otherwise look silent for a long stretch. If a `Running` goal has gone 10+ minutes with no new event, the health-signals feed (polled every 30s) surfaces a reassuring "still working" signal — process-alive plus the time since the most recent file change in its staging workspace — instead of leaving the dashboard blank. If the agent process is no longer running, the signal escalates to a warning suggesting you check `ta daemon log`.

### Notification Feed

A bell icon (🔔) in the top-right corner of the header shows a badge count when there are unread notifications. Click it to open the slide-in notification panel, which shows:

- Goals that appear stuck (running > 2 hours without update)
- Goals that failed in the last 24 hours
- Drafts ready for your review
- Corrective actions proposed by the watchdog

Each notification shows when it actually happened (e.g. "Jun 29 14:32"), not when you happened to check — hover the timestamp for the full date/time. The panel links directly to the relevant draft or goal. Notifications are polled every 60 seconds.

Disk-space warnings are deduplicated: once the watchdog raises a low-disk corrective action, it won't fire again for 10 minutes even if disk stays low, and the message includes current free space plus "First noticed at `<time>`" so you can see how long the condition has persisted.

### Dashboard Immediacy

The Dashboard tab refreshes every 30 seconds by default, but also subscribes to the daemon's live event stream — when a goal starts, completes, or fails, the dashboard updates within about 2 seconds instead of waiting for the next 30-second tick. The 30-second poll remains as a fallback if the event stream is unavailable.

### Workflow Template Catalog

The **Workflows** tab now shows a template catalog at the top. Built-in templates include:

| Template | Description |
|----------|-------------|
| **CI/CD Pipeline** | Automated build, test, and deploy workflow |
| **Code Review** | Automated PR review with agent analysis |
| **Daily Standup** | Aggregate progress and surface blockers |
| **Security Scan** | Run vulnerability checks on schedule |
| **Dependency Update** | Keep dependencies current automatically |

User-defined templates are loaded from `~/.config/ta/workflows/templates/`. Each template is a `.toml` file with a `[template]` section (`name`, `description`, `required_params`).

Click **Use Template** on any card to pre-fill the workflow generator with that template's configuration.

### Settings Tab

The **Settings** tab exposes:

- **API key** — masked display with copy button
- **Daemon URL** — override for remote daemon connections
- **workflow.toml** — view and edit your workflow configuration inline
- **`ta doctor`** — run a health check from the browser; auto-fixable issues show a **Fix** button

---

## Workflows

### Workflows Tab in Studio

The **Workflows** tab in TA Studio lists all workflow TOML files from `.ta/workflows/`. Each entry shows:

- **Name** — derived from the workflow ID
- **Trigger** — `scheduled` (if the TOML contains a `[trigger]` section or `cron`) or `manual`
- **Status** — current run state (`idle`, `running`)

### Creating a Workflow from a Description

1. Open the **Workflows** tab
2. Enter a plain-English description in the "Describe what this workflow should do" field
3. Click **Generate Workflow TOML**
4. Review and edit the generated TOML in the inline editor
5. Click **Save Workflow**

The workflow TOML is saved to `.ta/workflows/<id>.toml` and appears in the list immediately.

**API:** `POST /api/workflow/generate` returns a starter TOML; `POST /api/workflow/save` writes the file.

### Workflow TOML Format

```toml
[workflow]
name = "email-manager"
description = "Check inbox every 30 min and draft replies"

[trigger]
type = "schedule"
cron = "*/30 * * * *"   # Every 30 minutes

[[steps]]
name = "process-inbox"
goal = "Check inbox and draft replies"
agent = "claude-code"
```

### Workflow Graphs

Workflow graphs are a separate, lower-level engine (`ta-workflow::graph`) from the step-based Workflow TOML above. Where a step workflow chains sequential goal-runs, a graph wires together five typed node kinds — dispatch work, review it from multiple angles, weigh the reviews into one decision, then act on it — as a small TOML file instead of Rust code.

**The five node kinds:**

| Node | Role | Built-in kinds |
|---|---|---|
| `[[worker]]` | Dispatches new work (starts a goal) | `goal_dispatch` |
| `[[reviewer]]` | Produces one scored vote on a draft/decision | `policy`, `advisor_confidence`, `agent_panel` |
| `[decision]` | Fans in every reviewer vote, applies weights/threshold/algorithm | `weighted` |
| `[action]` | Acts on the decision | `recommend`, `auto_approve`, `corrective_goal`, `escalate` |
| `[[trigger]]` | Fires on an external event — parses and is runnable standalone via `ta workflow watch-ci` today; full `ta workflow graph-run` wiring lands in a later release | `vcs_task_completion`, `ci_failure` |

**Recommendation vs. auto-approval is the same decision, different wiring.** A `[decision]` node never encodes whether its output is binding or advisory — that's purely which `[action] kind` the graph is wired to. Swap `kind = "recommend"` for `kind = "auto_approve"` in an otherwise identical graph, and the exact same decision goes from "surfaced to a human" to "applied automatically." **New graphs default to `recommend`** — a human must explicitly edit a graph to `auto_approve` before it can act on its own. `kind = "escalate"` is a third option: it records a `graph_decision_escalated` event (picked up by the existing notification-rules engine) and halts the graph at that node — neither applying nor silently recommending.

**Multi-role review panels with `agent_panel`.** Each `[[reviewer]] kind = "agent_panel"` entry spawns a role-persona agent (`role = "head_of_security"`, `role = "pm"`, anything — `TeamRole` is a free-text string, so a new panel member is a TOML edit, not a Rust change) to review the current draft. The persona agent writes its verdict to `.ta/workflow-runs/<run-id>/graph/reviewers/<role>/verdict.json` as `{"score": <0.0-1.0>, "findings": ["..."]}`; the reviewer node polls for that file and reports a `timed_out` vote if it never appears.

Reference graph (also shipped at `templates/workflows/graphs/phase-review-panel.toml` — copy it to `.ta/workflows/graphs/<name>.toml` to use):

```toml
[[reviewer]]
id = "policy_check"
kind = "policy"

[[reviewer]]
id = "pm_score"
kind = "agent_panel"
role = "pm"

[[reviewer]]
id = "security_score"
kind = "agent_panel"
role = "head_of_security"

[[reviewer]]
id = "engineering_score"
kind = "agent_panel"
role = "head_of_engineering"

[decision]
id = "panel_verdict"
kind = "weighted"
algorithm = "weighted"   # "raft" | "paxos" | "weighted"
threshold = 0.75
inputs = ["policy_check", "pm_score", "security_score", "engineering_score"]
weights = { policy_check = 1.0, pm_score = 1.0, security_score = 1.5, engineering_score = 1.0 }

[action]
id = "outcome"
kind = "recommend"       # swap to "auto_approve" to let this graph apply drafts
decision = "panel_verdict"
```

Run it with:

```bash
ta workflow graph-run phase-review-panel --title "My draft" --verb implement
```

### `ta draft apply`'s Approval Gate: One Graph Instance

Per constitution §16.3, `ta draft apply`'s real approval check calls exactly one graph instance — it no longer calls `should_auto_approve_draft`, `check_advisor_auto_approve`, or `run_consensus` directly. By default (no graph file present) it runs the same single-reviewer `advisor_confidence` check the CLI has always run, expressed as a graph. To upgrade the gate to a full review panel without touching any Rust code, author `.ta/workflows/graphs/draft-apply-gate.toml` (the `phase-review-panel.toml` shape above works as-is, or extend it with `advisor_confidence`) — `ta draft apply` picks it up automatically on the next run. A malformed custom graph file is a hard error (not a silent fallback to the default), so a typo in your override is caught immediately rather than quietly ignored.

**Dispatching work with `[[worker]]`.** A `goal_dispatch` worker starts a new goal via `ta goal start`, feeding `--verb`/`--workload-hint` straight into the existing routing brain's workload-type classification — no new Rust code is needed to add a new kind of work, only a `[workload_types.<verb>]` binding in `.ta/workflow.toml`:

```toml
# .ta/workflow.toml
[workload_types.implement]
team = "implementer"
persona = "careful-reviewer"

[workload_types.create]
team = "reviewer"
persona = "creative-generator"
```

```toml
# .ta/workflows/graphs/dispatch-and-review.toml
[[worker]]
id = "dispatch"
kind = "goal_dispatch"

[[reviewer]]
id = "policy_check"
kind = "policy"

[decision]
id = "verdict"
threshold = 0.75
inputs = ["policy_check"]

[action]
id = "outcome"
kind = "recommend"
decision = "verdict"
```

```bash
# Same graph, two different dispatches — the routing decision (team/persona/
# agent) differs purely from --verb, no graph or Rust change required:
ta workflow graph-run dispatch-and-review --title "Add OAuth" --verb implement
ta workflow graph-run dispatch-and-review --title "New logo" --verb create --workload-hint art
```

`ta workflow graph-run <name>` is a synchronous "run now" entry point for testing and debugging a graph definition — it does not yet wait on `[[trigger]]` sources or replace `ta draft apply`'s real approval gate (that wiring lands in a later phase). Flags: `--title`, `--objective`, `--verb` (default `implement`), `--workload-hint`, `--phase`.

### CI-Failure Watch & Corrective Goals

`ta workflow watch-ci <review-id>` generalizes the "watch CI, read the failing job log, diagnose, fix, push, repeat" loop into two graph nodes:

- **`CiFailureTrigger`** polls your configured VCS adapter's review status and fires the moment CI status flips from passing (or unknown) to failing — not on every poll while it stays red.
- **`CorrectiveGoalAction`** responds to that failure by launching a follow-up fix goal (via the same dispatch path `[[worker]] kind = "goal_dispatch"` uses) with the failing check's name and a log excerpt injected directly into the goal's objective.

```bash
ta workflow watch-ci 123 --retry-cap 2
```

| Flag | Default | Meaning |
|---|---|---|
| `--retry-cap` | `1` | Max consecutive auto-fix attempts before escalating to a human. |
| `--poll-interval-secs` | `30` | Seconds between CI status polls. |
| `--max-polls` | `120` | Max polls per wait cycle before giving up on that review. |

Both triggers go through `SourceAdapter` only — never a platform-specific API call directly, per the constitution's VCS-adapter invariant (§16.4). This has two consequences:

- Any adapter that implements `check_review()` (Git today; a future Perforce/SVN CI integration tomorrow) gets `VcsTaskCompletionTrigger`/`CiFailureTrigger` support automatically, with no trigger-side code change.
- An adapter with no per-check failure detail (Perforce, SVN, "none" — or Git without the `gh` CLI installed) is fully compliant, not a gap: `SourceAdapter::check_failures()` defaults to an empty list, and `CiFailureTrigger` degrades to `"CI failure detail unavailable for this VCS adapter, investigate manually"` instead of guessing or erroring.

**Retry cap and escalation** reuse the exact same auto-fix mechanism as `ta workflow build-milestone --on-gate-failure=auto-fix` (`decide_gate_failure_action`/`GateFailureMode::AutoFix`) — not a second, parallel retry mechanism. Each new CI failure on the same review counts as one attempt; once the attempt count exceeds `--retry-cap`, the watch stops launching fixes and reports an escalation instead of retrying forever.

`ta workflow watch-ci` doesn't yet know which goal originally opened the review it's watching, so each corrective fix lands as its own new goal rather than continuing the original goal's branch. The multi-phase advisor entry point below seeds that link automatically so fixes land on the same PR.

### Multi-Phase Advisor Runs: "build phases X through Y"

Ask the advisor for a range of plan phases in one shot, and it resolves the range, runs each phase's implementation through a review panel, and chains to the next phase automatically — no more manually watching a PR, pulling, building, installing, and launching the next phase by hand.

```bash
ta advisor create "build phases v0.17.3 through v0.17.8"
```

Also recognizes "build v0.17.3 to v0.17.8" and "v0.17.3 - v0.17.8". A prompt with only one version reference (`"implement remaining v0.15"`) is unaffected — it still goes through the normal single-goal advisor pipeline.

**What happens for each resolved phase:**

1. The phase's implementation goal is dispatched (same as `ta goal start`).
2. The advisor waits for that goal's draft to be built (`ta draft build`) — a human, or the agent working the goal, does the actual implementation; this step just waits for it to show up.
3. Once a draft exists, the phase's `phase-review-panel` graph instance runs against it (see [Workflow Graphs](#workflow-graphs) above) — reviewers vote, a weighted decision is reached, and the configured `[action]` runs.
4. If the action applies (i.e. the graph is configured `auto_approve`, not the advisory `recommend` default), the draft is applied and submitted, CI is watched via the same `CiFailureTrigger`/`CorrectiveGoalAction` loop as `ta workflow watch-ci` (fix goals land as follow-ups on the *same* PR, not a new one), and the advisor waits for the PR to reach a terminal state before moving on.

**Parallel phases.** Phases with no dependency on each other land in the same [dependency wave](#dependency-waves-for-plan-phases-ta-plan-waves) and dispatch concurrently; phases with a dependency wait for their wave to start. This is the same wave data `ta plan waves` shows you ahead of time.

**Pausing instead of guessing.** The range halts (rather than skipping ahead) whenever the outcome for the current phase isn't certain:

- The requested range doesn't resolve cleanly — an unknown phase ID, a reversed range, or a phase in the range that depends on something outside it that isn't done yet. The advisor asks a clarifying question instead of guessing.
- A phase's draft never appears within the poll budget (the implementation is still in progress) — implement the phase and run `ta draft build`, then re-run the same `ta advisor create "build phases ..."` command to continue.
- The review panel's decision never applies — either it didn't clear its threshold, or the graph is still in the default advisory `recommend` mode (someone needs to explicitly opt a graph into `auto_approve` before it can act on its own, per constitution §16.2).
- A CI failure's corrective-goal retries are exhausted.
- A PR never reaches a terminal (merged/closed) state within the poll budget.

Every phase after the paused one is left untouched — the advisor prints exactly which phase paused, why, and which phases are still pending so you know what to do next.

Uses the same `--retry-cap`/poll defaults as `ta workflow watch-ci` (1 retry, 30s poll interval, 120 max polls) and the project-level `phase-review-panel` graph override described above — author `.ta/workflows/graphs/phase-review-panel.toml` to change the panel's reviewers/threshold/weights, or swap `[action] kind` to `auto_approve` to let a resolved range apply on its own.

---

## Setup for CLI

For engineers and power users who prefer the terminal, CI pipelines, or scripting.

> Not a developer? Start with [Setup for Studio](#setup-for-studio) — no terminal needed.

### Install

**Option A -- Installer (recommended)**

*macOS*: Download `ta-<version>-macos.dmg` from the [latest release](https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/latest), open it, and run the installer. `ta` and `ta-daemon` are installed to `/usr/local/bin/`.

*Windows*: Download `ta-<version>-x86_64-pc-windows-msvc.msi` from the [latest release](https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/latest) and run it. `ta` and `ta-daemon` are installed to `%ProgramFiles%\TrustedAutonomy\` and added to your PATH automatically. An uninstaller is registered in Add/Remove Programs.

**Option B -- One-line installer (macOS / Linux)**

```bash
curl -fsSL https://raw.githubusercontent.com/Trusted-Autonomy/TrustedAutonomy/main/install.sh | bash
```

Set a specific version: `TA_VERSION=v0.10.12-alpha curl -fsSL ... | bash`

**Option C -- Binary download (manual)**

Each release archive contains two binaries: `ta` (the CLI) and `ta-daemon` (the background daemon). Both must be available — `ta` spawns `ta-daemon` as a sibling process, looking for it next to the `ta` binary first, then falling back to `$PATH`.

```bash
# macOS (Apple Silicon)
curl -LO https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/latest/download/ta-aarch64-apple-darwin.tar.gz
tar xzf ta-aarch64-apple-darwin.tar.gz
sudo cp ta ta-daemon /usr/local/bin/

# macOS (Intel)
curl -LO https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/latest/download/ta-x86_64-apple-darwin.tar.gz
tar xzf ta-x86_64-apple-darwin.tar.gz
sudo cp ta ta-daemon /usr/local/bin/

# Linux (x86_64)
curl -LO https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/latest/download/ta-x86_64-unknown-linux-musl.tar.gz
tar xzf ta-x86_64-unknown-linux-musl.tar.gz
sudo cp ta ta-daemon /usr/local/bin/

# Windows (x86_64) — manual
# Download ta-x86_64-pc-windows-msvc.zip from the latest release
# Extract ta.exe and ta-daemon.exe into the same directory, then add that directory to your PATH
```

> **Note**: If `ta-daemon` is not found, commands that require the daemon (e.g. `ta daemon start`, `ta run`, `ta shell`) will fail with a "daemon binary not found" error. Ensure both binaries are on your `$PATH` or in the same directory.

**Verifying a release.** Options A and B (the installer and the one-line script) verify checksums automatically, plus the release manifest's cryptographic signature when `cosign` is installed. For Option C (manual download), verify independently before trusting a binary that runs with your full filesystem and credential-vault access:

```bash
# Download the release's checksum manifest and its cosign signature bundle
curl -LO https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/latest/download/SHA256SUMS.txt
curl -LO https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/latest/download/SHA256SUMS.txt.bundle

# Verify the manifest was signed by this repo's own GitHub Actions release workflow
# (install cosign first: https://docs.sigstore.dev/system_config/installation/)
cosign verify-blob \
  --bundle SHA256SUMS.txt.bundle \
  --certificate-identity-regexp '^https://github.com/Trusted-Autonomy/TrustedAutonomy/' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  SHA256SUMS.txt

# Then verify your downloaded archive against the now-trusted manifest
sha256sum -c SHA256SUMS.txt --ignore-missing   # Linux
shasum -a 256 -c SHA256SUMS.txt --ignore-missing  # macOS
```

Signing is keyless (Sigstore, via the release workflow's own GitHub Actions OIDC identity) — there's no long-lived signing key to separately trust or verify against; `cosign` itself checks the certificate chain against Sigstore's public transparency log.

#### Windows platform notes

On Windows, `ta daemon start`, `ta run`, and all non-interactive commands work normally. The interactive shell (`ta shell`) uses a Unix PTY and **is not available on Windows**. Use `ta run` for agent-driven goals and review drafts with `ta draft view`/`ta draft apply` on Windows.

```powershell
# Run a goal (works on Windows)
ta run "Fix the authentication bug"

# Review and apply the draft (works on Windows)
ta draft list
ta draft view <id>
ta draft apply <id>
```

**Nightly builds**

Nightly pre-releases are built automatically from the latest commit on `main`. They contain the newest features but are not stability-guaranteed. Each night's build is its own permanently-numbered release (`nightly-YYYYMMDD-<sha>`) rather than one fixed tag, so grab the newest one dynamically:

```bash
# Resolve the newest nightly release tag via the GitHub API
NIGHTLY_TAG=$(curl -sf https://api.github.com/repos/Trusted-Autonomy/TrustedAutonomy/releases \
  | grep -o '"tag_name": *"nightly-[^"]*"' | head -1 | cut -d'"' -f4)

# macOS (Apple Silicon) — nightly
curl -LO "https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/download/${NIGHTLY_TAG}/ta-nightly-aarch64-apple-darwin.tar.gz"
tar xzf ta-nightly-aarch64-apple-darwin.tar.gz
sudo cp ta ta-daemon /usr/local/bin/

# Linux (x86_64) — nightly
curl -LO "https://github.com/Trusted-Autonomy/TrustedAutonomy/releases/download/${NIGHTLY_TAG}/ta-nightly-x86_64-unknown-linux-musl.tar.gz"
tar xzf ta-nightly-x86_64-unknown-linux-musl.tar.gz
sudo cp ta ta-daemon /usr/local/bin/
```

Each nightly archive contains both `ta` and `ta-daemon`. Browse all nightly builds (and each build's own build-history table) on the [nightly releases page](https://github.com/Trusted-Autonomy/TrustedAutonomy/releases?q=nightly&expanded=true).

**Option D -- Docker** *(Coming Soon)*

```bash
docker pull ghcr.io/trustedautonomy/ta:latest
docker run -it -v $(pwd):/workspace ta --help
```

**Option E -- Cargo install**

```bash
cargo install ta-cli  # coming soon — not yet published
```

### System Requirements

| Platform | Min RAM | Recommended | Disk (TA binary) | Staging disk |
|---|---|---|---|---|
| macOS (Apple Silicon) | 8 GB | 16 GB | ~15 MB | 1–5 GB per active goal |
| macOS (Intel) | 8 GB | 16 GB | ~15 MB | 1–5 GB per active goal |
| Linux x86_64 | 4 GB | 8 GB | ~12 MB | 1–5 GB per active goal |
| Windows x86_64 | 8 GB | 16 GB | ~15 MB | 1–5 GB per active goal |

Staging disk usage depends on project size. A typical Rust workspace (~500 MB with `target/`) uses ~600 MB per active goal. Use `ta gc` to reclaim staging space.

#### Agent Framework Requirements

| Framework | Min RAM | Notes |
|---|---|---|
| Claude Code (claude-sonnet-4-6) | 8 GB | Requires `ANTHROPIC_API_KEY`; network access to `api.anthropic.com` |
| Claude Code (claude-opus-4-6) | 8 GB | Higher quality, slower; same API key + network |
| Codex CLI | 8 GB | Requires `OPENAI_API_KEY`; network access to `api.openai.com` |
| Local model (Ollama, v0.13.8+) | 16 GB | 7B models need ~8 GB VRAM or ~12 GB RAM (CPU fallback); 70B needs ~40 GB RAM |

**Option E -- Nix**

```bash
nix run github:Trusted-Autonomy/TrustedAutonomy
```

**Option F -- Build from source**

```bash
git clone https://github.com/Trusted-Autonomy/TrustedAutonomy.git
cd TrustedAutonomy
./dev cargo build --workspace --release
# Binary is at target/release/ta
```

#### Platform packaging

After building from source, create platform-native packages with icons:

```bash
# macOS — creates TrustedAutonomy.app with icon
just build
just package-macos
# Output: target/TrustedAutonomy.app/

# Linux — install desktop entry and icons
just build
just package-linux
# Installs to ~/.local/bin, ~/.local/share/icons, ~/.local/share/applications

# Linux — install to system prefix
just package-linux PREFIX=/usr/local
```

To regenerate all icon formats from the master 1024px PNG:

```bash
just icons
# Generates: PNG sizes (16-512), ta.ico (Windows), ta.icns (macOS)
```

### First-Time Setup

After installation, run the onboarding wizard to configure your AI provider, default agent, and planning framework:

```bash
ta onboard
```

The wizard walks you through five steps in a terminal UI:

1. **AI Provider** — choose Anthropic Claude (API key) or Ollama (local models). If `ANTHROPIC_API_KEY` is already set in your environment, the key is detected automatically.
2. **Implementation Agent** — choose `claude-code`, `codex`, or a custom binary. TA detects which are already on your `$PATH`.
3. **Planning Framework** — choose Default (single-pass), BMAD (multi-role structured planning), or GSD (goal-structured decomposition).
4. **Optional Components** — optionally install `superpowers` (Claude Code plugin), BMAD (cloned to `~/.bmad`), and/or [Meridian](#effort--kpi-analytics-meridian) (KPI analytics, via `cargo install`). Each entry shows a live "✓ installed" / "not installed" status and its description as you move the cursor.
5. **Summary & Confirm** — review your selections and confirm.

Configuration is written to `~/.config/ta/config.toml`. Your API key is stored securely in `~/.config/ta/secrets/` (mode 0600).

Two prerequisite checks run before an install attempt rather than after a confusing failure:
- Installing Meridian via `cargo install` first checks that `cargo` is on `PATH`; on Windows it points to `rustup.rs` and the MSVC C++ Build Tools (both required for the linker) before retrying.
- Installing `superpowers` first checks that the `claude` CLI is on `PATH`, pointing to [claude.ai/code](https://claude.ai/code) if it's missing.

#### Managing your configuration

```bash
# View current configuration
ta onboard --status

# Re-run the wizard (e.g., to switch from Anthropic to Ollama)
ta onboard --reset

# Force re-run even if already configured
ta onboard --force

# Open Studio setup page in browser instead of TUI
ta onboard --web

# Non-interactive (CI / scripts)
ta onboard --non-interactive --provider anthropic --api-key sk-ant-...
ta onboard --non-interactive --provider ollama --agent claude-code
```

#### Provider options

**Anthropic Claude** (recommended): requires an API key from [console.anthropic.com](https://console.anthropic.com). The wizard validates the key with a lightweight API call before storing it.

**Ollama** (local): no API key needed. Install Ollama from [ollama.com](https://ollama.com) and ensure it's running at `http://localhost:11434` before running `ta onboard`.

#### Configuring API key separately

If you prefer to manage your API key outside of the wizard:

```bash
# Set in your shell profile (~/.zshrc, ~/.bashrc)
export ANTHROPIC_API_KEY=sk-ant-...

# Or use ta config (coming in a future release)
ta config set api_key sk-ant-...
```

TA always checks `ANTHROPIC_API_KEY` first, then falls back to the stored key.

#### Claude subscription (Max/Pro)

If you use Claude Max or Claude Pro, you can authenticate via the `claude` CLI without an API key:

1. Install the `claude` CLI from [claude.ai/code](https://claude.ai/code)
2. Run `claude login` — this opens a browser for OAuth authentication
3. No `ANTHROPIC_API_KEY` is needed — TA delegates authentication entirely to the `claude` binary

TA detects the active session automatically when `claude` is the configured agent framework.

#### OpenAI / Codex subscription

When using the `codex` agent framework, Codex handles its own authentication. If `OPENAI_API_KEY` is absent, Codex falls back to whatever credentials are configured in its own auth store.

#### BMAD and Claude-Flow

[BMAD](https://github.com/bmadcode/bmad-method) provides structured multi-role AI planning (Analyst → Architect → PM). Select it in Step 3 of the wizard, and TA will clone it to `~/.bmad` automatically.

[Claude-Flow](https://github.com/ruvnet/claude-flow) is a multi-agent orchestration framework. Install it at any time with:

```bash
npm install -g claude-flow
```

Both are optional — the Default planning framework works without any extra installs.

---

### Set up your project

**New project** -- generate TA config from a template:

```bash
mkdir my-project && cd my-project
git init
ta init run --template rust-workspace   # or: typescript-monorepo, python-ml, go-service, generic
```

This creates `.ta/` with workflow config, agent configs, policy, memory settings, and a `.taignore`. Everything is generated as a reviewable draft.

**Existing project** -- auto-detect what's in use:

```bash
cd my-existing-project
ta init run --detect
```

TA scans your project root (Cargo.toml, package.json, pyproject.toml, go.mod, etc.) and generates config matched to your toolchain, test runner, and build system.

**See what was detected:**

```bash
ta setup show                    # display resolved config
ta setup refine agents           # tweak agent config
ta setup refine workflow         # adjust workflow settings
```

**Available templates:**

```bash
ta init templates                # list all built-in templates
```

### Install a community template

Templates can be installed from the community registry, GitHub, direct URLs, or local directories. The v0.16.5 engine supports a new `.toml` URL format — download a template manifest and its scaffold files in one step:

```bash
# Install from a .toml URL (v0.16.5 engine format — downloads manifest + scaffold files)
ta template install https://example.com/templates/my-template.toml

# Install from a GitHub repo archive
ta template install github:myorg/my-template

# Install from a local directory
ta template install ./my-local-template

# List installed templates (shows feature list for engine-format templates)
ta template list
```

When listing templates, engine-format templates show their feature components:

```
  my-template          v1.0.0  My custom template  [kotlin-verify, bmad-planner, pragma-context]
```

### Start a development session

There are three ways to work with TA, depending on how much control you want:

**Option A -- Interactive shell** (recommended for getting started):

Start the shell (auto-starts the daemon if needed):

```bash
ta shell                        # Starts daemon if needed, opens interactive shell
```

Or manage the daemon explicitly:

```bash
ta daemon start                 # Start the daemon in the background
ta shell                        # Open the interactive shell
```

The shell gives you a single terminal with commands, agent conversation, and live event notifications. Type `ta` commands directly, use shortcuts like `approve` and `status`, or ask the agent natural-language questions:

```
ta> status                            # Project overview
ta> drafts                            # List pending drafts
ta> What should we work on next?      # Ask the agent (if attached)
ta> approve abc123                    # Approve a draft
```

See [Interactive Shell](#interactive-shell) for the full guide.

**Option B -- Developer loop** (autonomous agent-driven):

```bash
ta dev
```

`ta dev` gives the agent the terminal -- it reads your plan, suggests what to do next, and handles the goal/draft/review/apply loop. You review elsewhere. Best for autonomous work on planned phases.

From inside the session you can say things like:
- "what's next" -- shows the next pending plan phase
- "run that" -- kicks off the goal with the right agent and phase
- "status" -- plan progress summary
- "release" -- cut a release

**Option C -- Manual commands** (full control):

If you prefer manual control, use individual commands instead (see [Common Workflows](#common-workflows)).

**When to use which:**

| Mode | Who drives? | Best for |
|------|------------|----------|
| `ta shell` | Human drives, agent assists | Exploring, managing drafts, ad-hoc questions, multi-agent oversight |
| `ta dev` | Agent drives, human reviews | Planned phase execution, autonomous development sessions |
| Manual CLI | Human drives everything | Scripting, CI, one-off commands |

### Your first goal

The manual equivalent of `ta dev` -- three commands:

```bash
# 1. Run a goal -- TA copies your project to an isolated workspace,
#    launches the agent, and captures all changes as a draft.
ta run "Add a README badge for build status"

# 2. Review the draft -- see what changed and why.
ta draft view <draft-id>

# 3. Approve and apply -- changes land in your working directory.
ta draft approve <draft-id>
ta draft apply <draft-id>
```

### Attaching context to a goal (`--context`)

Pass build logs, test failures, stack traces, or any text file directly to the agent with `--context`:

```bash
# From a file
ta run "fix failing tests" --context /tmp/test-output.txt

# From stdin — pipe compiler errors directly
cargo build 2>&1 | ta run "fix the build" --context -

# From test output
cargo test 2>&1 | ta run "all tests should pass" --context -
```

The file contents appear in the agent's context under `## User-Provided Context`, right alongside the plan phase and memory sections. The agent sees exactly what you pasted — no copy-paste required.

**In TA Studio (web shell):** click the `+ ctx` button in the input bar, select a file, then type your `run` command and press Enter. The file is uploaded automatically and `--context` is appended to the command.

**What just happened:**

1. **Staging**: TA copied your project into `.ta/staging/`. The agent worked there, not in your real files.
2. **Draft**: TA diffed the workspace against your source and packaged the changes into a reviewable draft.
3. **Review**: You saw every changed file with a summary of what changed and why.
4. **Apply**: Approved changes were copied back into your project.

The agent never touched your real files. Reject the draft and nothing changes.

### Interactive Shell (`ta shell`)

> **Advanced feature** — most users should use TA Studio or the standard CLI commands above. `ta shell` is a persistent terminal REPL for engineers who prefer a continuous session over one-off commands. Not available on Windows.

If you prefer a persistent interactive session over one-off commands, use the shell:

```bash
# 1. Set up the project (new or existing)
cd my-project
ta init --detect                        # Auto-detect toolchain, generate config

# 2. Start daemon + open shell (one command)
ta shell                                # Starts daemon if needed, opens shell

# Or manage daemon explicitly:
# ta daemon start                       # Background daemon on this project's port (7700-7799)
# ta shell                              # Open the shell
```

Now you're in the interactive shell. Everything happens from here:

```
ta> status                              # See project overview
ta> plan                                # Check plan phases
ta> ta run "Add CI workflow" # Start a goal
ta> drafts                              # Wait, then list drafts
ta> view abc123                         # Review the draft
ta> approve abc123                      # Approve it
ta> ta draft apply abc123               # Apply to your project
ta> :status                             # Refresh status header
ta> exit                                # Done for now
```

The shell remembers your command history across sessions. Reconnect any time with `ta shell` -- the daemon keeps running.

**Pasting text**: The shell supports two paste paths:

- **Bracketed paste** (iTerm2, most Linux terminals): `Cmd+V` / `Ctrl+V` triggers `Event::Paste` automatically. Text is inserted at the cursor position.
- **Clipboard shortcut** (Terminal.app, xterm, any terminal without bracketed-paste): `Ctrl+V` (Linux) or `Cmd+V` (macOS) reads the OS clipboard directly via the `arboard` crate — no external tools required (`pbpaste`/`xclip`/`xsel` are no longer needed). If the clipboard is empty or unavailable (e.g. headless environment), a brief notice appears in the output pane.

Small pastes (under 500 chars / 10 lines) insert at the current cursor position when the prompt is active, or snap to the end of the input and scroll to the bottom if you had scrolled up to read history. Large pastes are compacted into an indicator instead of flooding the input:

```
ta> [Pasted 2,847 chars / 47 lines — Tab to preview, Esc to cancel]
```

- Press **Tab** to toggle an inline preview of the first few lines.
- Press **Enter** to send the full paste text (combined with anything you typed before pasting).
- Press **Esc** or **Ctrl-C** to discard the paste.

**Auto-tail**: When streaming agent output, the shell follows new lines automatically (`tail -f` style). If you scroll up to read earlier output, auto-tail is paused. Scroll back to the bottom (mouse wheel, `PageDown`, or `Cmd+Down`) to resume — the viewport will immediately begin following new output again. `Ctrl+L` clears the output and also resumes auto-tail.

**Stream reconnect**: If the connection to the daemon drops mid-stream (e.g. daemon restart, network interruption), the shell automatically reconnects — up to 5 retries with exponential backoff (1s, 2s, 4s, 8s, 16s). A non-blocking notice is shown in the output pane during reconnect. The daemon tracks a monotonic sequence number per goal stream (`id:` field in SSE), so reconnects resume from the last received event with no duplicate or lost lines. If all retries fail, an actionable message is shown and the tail session ends cleanly.

---

## Core Concepts

### The Staging Model

TA creates an isolated copy of your project (the *virtual workspace*) for every goal. The agent works inside this copy using its native tools. TA is invisible to the agent -- it does not know TA exists. When the agent finishes, TA diffs the workspace against the original and packages the differences into a reviewable draft.

This means:
- Your source files are never modified until you explicitly apply a draft.
- Multiple goals can run concurrently without interfering with each other.
- If something goes wrong, you reject the draft and start over.

**Staging strategies**: `[staging] strategy` in `.ta/workflow.toml` picks how the copy is made:

```toml
[staging]
strategy = "full"     # "full" (default) | "lazy" | "smart" | "refs-cow" | "projfs"
```

- `full`: copy the project. On APFS (macOS) and Btrfs/XFS (Linux) each file is a copy-on-write clone, so no extra disk is used until the agent writes it. Always works.
- `lazy`: copy-on-write staging that costs disk and time only for files the agent writes. See "Lazy copy-on-write staging" below.
- `smart`: symlink excluded directories instead of copying them (large ignored trees).
- `refs-cow`: Windows ReFS Dev Drive; falls back to `smart` on NTFS.
- `projfs`: Windows Projected File System virtual workspace (see below); falls back to `smart`.

Use `ta staging inspect` to see file counts, disk usage, and current exclude patterns.

**Lazy copy-on-write staging**

```toml
[staging]
strategy = "lazy"
```

With `lazy`, `ta goal start` and `ta run` print the mechanism they used (the figures below are from this repository on APFS):

```
  Staging: lazy copy-on-write via APFS clonefile (directory trees) in 0.27s: 16 directory clone(s) covering 1571 files, 36 file clone(s), 0 file(s) / 0.0 MB physically copied, 1 symlink(s) kept, 0 skipped. Baseline of 1608 files (49.2 MB logical); the draft will only read files the agent writes
```

`full` mode prints the same kind of line, for comparison: `Staging: 1608 files (49.2 MB) via APFS clone (COW) in 0.3s`. On APFS and Btrfs/XFS the full copy already clones file by file, so the disk saving of `lazy` there is small; what `lazy` removes is the whole-project read and SHA-256 pass at goal start and the whole-tree read at `ta draft build`.

- **macOS (APFS, source and `.ta/staging` on one volume)**: whole directory trees are cloned with one `clonefile(2)` call each. A goal that writes nothing uses about no extra disk.
- **Linux (Btrfs, XFS with reflink)**: per-file reflink clones.
- **Anything else** (ext4, NTFS, HFS+, source and staging on different volumes, Windows): the output says `lazy copy-on-write was requested but is unavailable here (<reason>); used the full copy`. The goal still works; staging is a normal full copy.

The agent sees an ordinary project directory and uses its normal tools; shell commands, editors and compilers need nothing special. What differs from `full`:

- Right after staging is created TA records a metadata baseline of the staging tree in `.ta/staging-baselines/<goal-id>.json` (outside the staging directory, so the agent cannot edit it). `ta draft build` then opens only the files whose metadata changed, or that were added or removed, instead of reading every file in both trees. Files the agent rewrote with identical content are still not part of the draft.
- A source file changed by someone else after the goal started, but not by the agent, never appears in the draft.
- Conflict detection at apply time compares size and modification time of source files against goal start instead of hashing the whole project. A source file that was only touched (same content, new mtime) and that the agent also edited is reported as a conflict; resolve it as usual with `--conflict-resolution merge|force-overwrite`. `PLAN.md`, `CLAUDE.md`, `Cargo.toml`, `docs/USAGE.md` and `memory/*.md` keep content hashes and 3-way merge.
- Symlinks: relative links that stay inside the project are kept as links. A link to a file that points outside the project (or is absolute) is replaced by a copy of the file. A link to a directory outside the project, and sockets/FIFOs, are left out with a warning, so a write inside staging can never reach the real tree.
- If TA is killed while it is creating a lazy staging, `ta draft build` refuses to use that staging and tells you to delete it and start the goal again; it never reports the half-built tree as deletions.
- `target/`, `node_modules/` and the other build-output directories are still left out of staging and never become part of a draft.
- `ta gc` / `ta doctor` size figures count the logical size of cloned files; the real disk use of an untouched lazy staging is near zero. Compare `df` before and after if you need the true number.

To go back to the plain copy, set `strategy = "full"`.

**Fast staging on Windows (ProjFS)**

On Windows 10 version 1809 or later, TA supports the Windows Projected File System (`Client-ProjFS`) for near-instant, zero-disk-cost staging. Files appear in the staging directory immediately without any copying — the kernel projects them on-demand from the source tree. Only files the agent actually reads are physically accessed, and only files the agent writes are stored on disk.

To enable ProjFS:

1. **Via the TA installer**: check "Enable fast virtual workspace (requires Windows 10 1809+)" during installation — it is checked by default. The installer runs `Dism.exe` to activate the optional feature without a UAC prompt (the MSI already runs elevated).

2. **Via `ta onboard`**: on Windows, the setup wizard includes a "Windows Platform Features" screen after the Optional Components step. If ProjFS is not yet enabled, it offers to enable it now — selecting Yes triggers a UAC elevation dialog and runs Dism.

3. **Via `ta doctor`**: if `ta doctor` reports ProjFS unavailable, run:
   ```
   ta doctor fix projfs
   ```
   This runs `Dism.exe` directly; if that requires elevation it falls back to PowerShell `Start-Process -Verb RunAs`.

4. **Manually (PowerShell as Administrator)**:
   ```powershell
   Dism.exe /Online /Enable-Feature /FeatureName:Client-ProjFS /NoRestart
   ```

5. **Verify it's active**:
   ```powershell
   Get-WindowsOptionalFeature -Online -FeatureName Client-ProjFS
   ```
   The `State` should read `Enabled`.

Once `Client-ProjFS` is installed, set the staging strategy in `.ta/workflow.toml`:

```toml
[staging]
strategy = "projfs"
```

If `Client-ProjFS` is not installed, TA falls back to `smart` staging automatically with a log message explaining how to enable it. Run `ta doctor` to check current status.

How ProjFS staging works:
- **Modified files**: when the agent writes a file, the write lands in `.projfs-scratch/` — a real on-disk store in the staging root. The source file is never touched.
- **Created files**: new files go directly into the staging root as real files.
- **Deleted files**: the agent's deletion is recorded as a tombstone entry in `.projfs-scratch/.ta-deletes.jsonl`. The diff engine reads these tombstones to report the file as `Deleted`.
- **Unmodified files**: appear as zero-cost placeholders. Content reads return source bytes without any disk I/O on the staging volume.

The existing `diff_all()` logic works transparently with ProjFS — no special handling is needed by reviewers or by `ta draft apply`.

**Auto-generating `.taignore`**: When you run `ta setup vcs`, TA now detects your project type and automatically adds appropriate exclude patterns to `.taignore`. For example, a Rust project gets `target/`, a Node project gets `node_modules/`, and an Unreal project gets `Binaries/`, `Intermediate/`, etc. Existing entries are never overwritten — only new patterns are appended.

### Goals

A goal is a unit of work. It has a lifecycle:

```
Created --> Running --> DraftReady --> UnderReview --> Approved --> Applied --> Completed
```

You create a goal with `ta run`. The agent works on it. TA builds a draft. You review, approve, and apply. Each transition is recorded in the audit log.

Goals can link to plan phases (`--phase`), follow up on previous goals (`--follow-up`), or decompose into sub-goals (`--macro`).

### Drafts

A draft is the package of changes an agent produced, waiting for your review. It contains:
- **Artifacts** -- individual changed files with before/after diffs
- **Summaries** -- per-file descriptions of what changed and why
- **Dependencies** -- which files depend on each other
- **Decision log** -- the agent's reasoning and alternatives considered

Draft lifecycle:

```bash
ta draft list                   # See all drafts
ta draft view <id>              # Review a specific draft
ta draft approve <id>           # Mark as approved (--as <identity> for multi-party)
ta draft apply <id>             # Copy approved changes to your project
ta draft close <id>             # Abandon without applying
```

All `<id>` arguments accept any of these formats — every ID shown in `ta draft list` resolves directly as input:

| Format | Example | Resolves to |
|--------|---------|-------------|
| Full UUID | `cbda7f5f-4a19-4752-bea4-802af93fc020` | Exact draft |
| UUID prefix (≥4 chars) | `cbda7f5f` | Unique match, error if ambiguous |
| Shortref/seq | `2159d87e/1` | Draft #1 for goal `2159d87e` |
| Goal shortref (8 hex chars) | `2159d87e` | Latest draft for that goal |
| Goal tag | `my-feature` | Draft whose goal has that tag |
| Goal title substring | `v0.14.8` | Draft matching by title |

```bash
ta draft view 2159d87e/1        # exact: draft #1 for goal 2159d87e
ta draft view 2159d87e          # latest draft for goal 2159d87e
ta draft approve cbda7f5f       # approve by UUID prefix
ta draft apply 2159d87e/2       # apply draft #2 for that goal
```

The DRAFT ID column in `ta draft list` emits the `<shortref>/<seq>` format (e.g. `2159d87e/1`). Copy-paste it directly into any draft command — it will resolve. The goal shortref is also shown in `ta goal list` (ID column). Use `grep 2159d87e .ta/audit.jsonl` to find all audit entries for a goal.

For single-author projects, `ta draft apply` works directly on unapproved drafts (auto-approves on apply). No separate `ta draft approve` step is needed. This is the default.

For multi-author workflows that require an explicit approval gate before applying, set `approval_required = true` in `.ta/workflow.toml`:

```toml
[draft]
approval_required = false   # default: single-author flow — apply auto-approves
# approval_required = true  # multi-author: require ta draft approve before ta draft apply
```

When `approval_required = true`, `ta draft apply` on a `PendingReview` draft prints an actionable error directing the reviewer to run `ta draft approve <id>` first.

#### Draft View Output

`ta draft view` organizes its output into structured sections for clear review:

- **Summary** — high-level what changed, why, and impact
- **Agent Decision Log** — key implementation decisions the agent recorded during the session: what was chosen, alternatives considered, and confidence score
- **What Changed** — module-grouped file list with change icons (+/~/−), one-line descriptions, and dependency annotations
- **Design Decisions** — alternatives the agent considered (from `change_summary.json`), with `[chosen]`/`[considered]` markers and rationale
- **Artifacts** — detailed per-file view with explanations (at `--detail medium` or `--detail full`)

```bash
# Default view (medium detail)
ta draft view <id>

# Summary only (grouped file list, no detailed artifacts)
ta draft view <id> --detail top

# Full diffs included (renders colored unified diffs from changeset store)
ta draft view <id> --detail full

# Show only one section
ta draft view <id> --section summary
ta draft view <id> --section decisions
ta draft view <id> --section validation
ta draft view <id> --section files

# Machine-readable JSON output
ta draft view <id> --json
```

**Agent Decision Log**: Agents can write a `.ta-decisions.json` file in the workspace during a goal session. Each entry records a decision made during implementation:

```json
[
  {
    "decision": "Used Ed25519 instead of RSA",
    "rationale": "Ed25519 is faster with smaller keys and is the modern standard",
    "alternatives": ["RSA-2048", "ECDSA P-256"],
    "confidence": 0.9
  }
]
```

These are surfaced in `ta draft view` under "Agent Decision Log" and in the HTML output as collapsible sections. In the HTML view, section open/closed state is persisted in `localStorage` between page loads.

> **`.ta-decisions.json` is ephemeral.** It is scoped to a single goal run and is automatically deleted from the staging workspace at the start of each new goal. It is excluded from the overlay diff and is never applied back to the source tree. If `ta doctor` reports a stale copy in your project root, remove it with `rm .ta-decisions.json`. This check now also runs automatically right after every goal finishes (not only when you run `ta doctor` on-demand), so a stale copy is flagged immediately instead of sitting undetected — a stale copy in the project root means an agent ran directly against your real project tree instead of an isolated staging copy, which is always a bug worth investigating.

Agents can also populate the Design Decisions section by passing an `alternatives` array to the `ta_pr_build` MCP tool. Each entry has `option`, `rationale`, and `chosen` fields.

### Validation Log

When `required_checks` are configured in your workflow, TA runs them automatically after the agent exits and embeds the results in the draft as a validation log.

```toml
# .ta/workflow.toml
[workflow]
required_checks = [
    "cargo build --workspace",
    "cargo test --workspace",
    "cargo clippy --workspace --all-targets -- -D warnings",
    "cargo fmt --all -- --check",
]
```

After each check runs, `ta draft view` shows:

```
VALIDATION LOG (4 checks):
  [+] cargo build --workspace (12s)
  [+] cargo test --workspace (47s)
  [+] cargo clippy --workspace --all-targets -- -D warnings (8s)
  [x] cargo fmt --all -- --check (1s, exit 1)
     --- src/main.rs	+++ src/main.rs	@@ -1,4 +1,4 @@ ...
  WARNING: 1 validation check(s) failed — review before approving
```

**Approval gate**: `ta draft approve` refuses to approve a draft with failed validation checks unless you pass `--override`:

```bash
ta draft approve <id>              # blocked if any check failed
ta draft approve <id> --override   # approve anyway (adds audit note)
```

Each check captures: the command, exit code, duration in seconds, and the last 20 lines of output for context.

### Supervisor Agent

After `required_checks` run, an AI supervisor reviews the staged changes for goal alignment and constitution compliance before the draft is built. The supervisor is a short-lived review — not an implementation agent.

**How it works**

1. Agent exits and `required_checks` run.
2. Supervisor launches as a headless agent in the staging workspace with Read, Grep, and Glob tool access.
3. Supervisor reads the changed files directly before forming findings — it is not given pre-loaded diffs.
4. Supervisor returns a structured verdict: `pass`, `warn`, or `block`, with `file:line` citations.
5. The verdict is embedded in the draft package and shown in `ta draft view`.

The file-inspection approach scales better than diff injection: a 50-file change doesn't saturate the supervisor's context, and it can follow code rather than scanning a wall of text.

**How the changed-file list is determined**

TA prefers the agent-written `.ta/change_summary.json`, but only after validating every listed path against a real staging-vs-source diff — a path is trusted only if it was actually created, modified, or deleted, never taken on faith. If that file is missing, or none of its entries survive validation, TA falls back to walking the staging directory itself, applying the same real-diff validation to every candidate file before including it. Either way, a file only reaches the supervisor if it genuinely changed; if nothing did, the supervisor sees an explicit "no files changed" rather than a stand-in list of unrelated files.

This matters most for `--follow-up-draft` goals (see [Follow-Up Iterations](#follow-up-iterations)): they reuse the parent goal's staging directory, so `.ta/change_summary.json` is often missing or stale by the time the follow-up's review runs — exactly the case that exercises the fallback path.

**Configuration** (`.ta/workflow.toml`):

```toml
[supervisor]
enabled = true                         # default: true
agent = "builtin"                      # see agent options below
verdict_on_block = "warn"              # "warn" = show only | "block" = refuse approve
constitution_path = ".ta/constitution.toml"  # optional; also checks docs/TA-CONSTITUTION.md
skip_if_no_constitution = true         # don't fail if no constitution file
heartbeat_stale_secs = 30             # kill if no token received for this long (default: 30)
# timeout_secs = 120                   # deprecated — use heartbeat_stale_secs instead
# api_key_env = "OPENAI_API_KEY"       # optional: pre-flight env var check for codex/custom agents
```

`heartbeat_stale_secs` replaces the old wall-clock `timeout_secs`. A supervisor actively streaming a large diff will never be killed — only one that produces no output for `heartbeat_stale_secs` is terminated. This prevents false timeouts on large diffs or slow models. The old `timeout_secs` field is still accepted for backward compatibility but emits a deprecation warning.

**Supervisor agent options**

| `agent` value | Invocation | Tool access | Credential |
|---|---|---|---|
| `"builtin"` (default) | `claude --print --output-format stream-json --allowedTools Read(*),Grep(*),Glob(*)` | Read, Grep, Glob | Delegated to the `claude` binary — subscription OAuth or API key |
| `"claude-code"` | Same as `"builtin"` | Same | Same |
| `"codex"` | `codex --approval-mode full-auto --quiet` (runs in staging dir) | Codex native | `OPENAI_API_KEY` or Codex subscription (handled by Codex binary) |
| `"ollama"` | `ta agent run ollama --headless --tools read,grep,glob` | Read, Grep, Glob | Local — no key required |
| `"<manifest-name>"` | Reads `.ta/agents/<name>.toml`, spawns command in staging dir | Whatever the manifest specifies | Whatever the manifest specifies |

TA **never reads or forwards API keys** — it delegates authentication entirely to the agent binary. Subscription users of Claude Code (OAuth) can use `agent = "builtin"` without setting `ANTHROPIC_API_KEY`.

For agents that do require a key (e.g., codex), set `api_key_env` to get a clear pre-flight message if the variable is missing:

```toml
[supervisor]
agent = "codex"
api_key_env = "OPENAI_API_KEY"   # TA checks this exists before spawning; codex reads it
```

If the binary is not found, stalls (no tokens for `heartbeat_stale_secs`), or the response cannot be parsed, the supervisor falls back to a `warn` verdict automatically — it never blocks a draft due to its own failure.

**Extended thinking awareness**

When the supervisor uses a model with extended thinking enabled, TA detects the `content_block_start` / `content_block_stop` stream events emitted by the Claude CLI's `--output-format stream-json` mode. While a thinking block is open, the effective stale timeout is raised to `3 × heartbeat_stale_secs` — thinking can take tens of seconds with no visible token output. Once the thinking block closes, the threshold returns to normal.

**Stall retry and classification**

If the supervisor stalls despite the extended budget, TA automatically retries up to **two times** with exponential backoff (30 s, then 60 s) before falling back to `warn`. Each stall is classified in the daemon log:

| Stall type | Meaning |
|---|---|
| `silence` | The process started but produced no output at all |
| `mid-thinking` | Output started, a thinking block opened, but never closed |
| `partial-stream` | Tokens arrived, then output stopped before the response was complete |

The stall type appears in the structured log field `stall_type` alongside the `agent` and `error` fields, so you can diagnose whether a retry failure was a network issue, a model that ran out of thinking budget, or a partially-streamed response.

**Hooks suppression in supervisor invocations**

Session hooks are suppressed by default in supervisor subprocesses (`CLAUDE_CODE_DISABLE_HOOKS=1`). This prevents `SessionStart` and other Claude Code hooks from writing `{"type":"system",...}` JSON to stdout before any supervisor content, which would otherwise satisfy the heartbeat check and cause a false 30s stall timeout.

If you have a custom hook that must run during supervisor invocations, opt back in with:

```toml
[supervisor]
enable_hooks = true
```

**Assigning a supervisor profile**

Instead of the bare `agent` string, you can define a named profile in `[agent_profiles]` and reference it by name. This lets you configure framework and model independently and reuse the same profile across supervisors and workflow steps:

```toml
[agent_profiles.supervisor]
framework = "claude"
model = "claude-sonnet-4-6"

[supervisor]
agent_profile = "supervisor"   # overrides agent = "builtin"
```

Any registered framework works — not just claude. If `agent_profile` is unset, the `agent` field is used as before.

**Unverified-finding quality gate**

If the supervisor returns a finding containing a hedging phrase ("cannot be verified", "unable to confirm", "without viewing", "depends on implementation"), the verdict is automatically upgraded to `warn` and a meta-finding is appended:

```
Supervisor produced unverified finding — staging access may be missing or supervisor did not read the file.
```

This catches regressions where the supervisor loses file access and falls back to surface-level analysis.

**Draft view output**:

```
SUPERVISOR REVIEW (builtin):
============================================================
  Verdict:  [PASS]
  Scope OK: yes
  Summary:  Changes are well-scoped to the authentication feature.
  Duration: 3.2s
```

With `[WARN]` or `[BLOCK]`:

```
SUPERVISOR REVIEW (builtin):
============================================================
  Verdict:  [WARN]
  Scope OK: no
  Summary:  Most changes are relevant but two unrelated files were modified.
  Findings (2/2):
    - CHANGELOG.md was updated but the goal did not mention documentation.
    - .env.example contains a new placeholder key unrelated to the feature.
  Duration: 4.1s
```

**Approval gate** (when `verdict_on_block = "block"`):

```bash
ta draft approve <id>              # blocked if supervisor verdict is Block
ta draft approve <id> --override   # approve despite block verdict (logged to audit trail)
```

**Custom supervisor agent**

For full control, point `agent` to a custom agent manifest in `.ta/agents/`:

```toml
# .ta/workflow.toml
[supervisor]
agent = "my-reviewer"
```

```toml
# .ta/agents/my-reviewer.toml
[agent]
command = "python3 scripts/supervisor.py"
```

TA passes two environment variables to the process:
- `TA_SUPERVISOR_INPUT` — path to a JSON file with `{"objective": "...", "changed_files": [...]}`
- `TA_SUPERVISOR_OUTPUT` — path where the agent must write a `SupervisorReview` JSON

The output file must match:

```json
{
  "verdict": "pass",
  "scope_ok": true,
  "findings": [],
  "summary": "Changes look aligned with the stated goal.",
  "agent": "my-reviewer",
  "duration_secs": 1.5
}
```

### Asset Diff in Draft Review

During `ta draft view`, image and video artifacts automatically receive an agent-generated diff summary that describes what visually changed between the before and after versions. A supervisor agent then cross-checks the summary against the goal's stated intent and reports a confidence score.

**How it works**

For each image or video artifact in a draft:

1. A **diff summary agent** independently describes what changed visually (lighting, position, color, structure). It does not speculate about intent.
2. A **supervisor agent** reads both the diff summary and the goal's title, then reports a confidence score (0–1.0) on whether the change is consistent with the goal.
3. An optional **visual diff** can be enabled to write a diff file alongside the draft.

Example output in `ta draft view`:

```
ASSET DIFFS (2 image/video artifact(s)):
============================================================

  [PNG image] renders/frame_0042.png
    Agent diff: Lighting shifted from warm to cool; left-side shadow deepened.
                ChangeType: Tonal
    Supervisor: confidence 0.91 — consistent with goal "adjust TOD preset to dusk"

  [MP4 video] sequences/hero_shot.mp4
    Agent diff: Camera angle shifted 15° left; background color unchanged.
                ChangeType: Structural
    Supervisor: confidence 0.74 — partially consistent with goal
```

Confidence below 0.70 is flagged with `[!] LOW CONFIDENCE` — review carefully before approving.

**Configuration** (`.ta/workflow.toml`):

```toml
[draft.asset_diff]
enabled = true                # enable agent diff summaries (default: true)
supervisor = true             # run supervisor confidence check (default: true)
visual_diff = false           # write visual diff files (default: false)
visual_diff_threshold = 0.3   # localized crop threshold (default: 0.3)
agent = "builtin"             # agent to use: "builtin"/"claude-code" (default)
timeout_secs = 60             # agent timeout in seconds (default: 60)
```

If no vision-capable agent is configured, or the agent call fails, `ta draft view` shows `(asset diff unavailable — <reason>)` and continues without blocking. The feature is silently skipped when `enabled = false`.

**Change types**

| Type | Meaning |
|---|---|
| `Localized` | Change confined to a region of the image/frame |
| `Tonal` | Color, brightness, or contrast shifted globally |
| `Structural` | Major rearrangement of scene elements |
| `Minor` | Small, difficult-to-notice change |
| `Identical` | Files appear visually identical |

### Agents

TA wraps any agent framework. Out of the box it supports:
- **Claude Code** (default) -- Anthropic's coding agent
- **Codex** -- OpenAI's coding agent (`OPENAI_API_KEY` required)
- **Claude Flow** -- multi-agent swarm orchestration
- **Ollama** -- generic local model agent (`ta-agent-ollama` required)

Use `--agent` to select a framework for a specific goal:

```bash
ta run "Fix the bug" --agent codex
ta run "Write tests" --agent claude-flow
```

#### Model and effort profiles

`--agent` selects WHICH framework/binary runs. Three more flags select WHICH model it
runs and HOW HARD it reasons, in one vocabulary that works for every framework:

```bash
ta run "Fix the bug" --profile deep          # standard model, xhigh reasoning effort
ta run "Triage"      --profile light         # cheapest model
ta run "Hard bug"    --profile max           # top model, max effort
ta run "Review"      --tier standard --effort high
ta run "Fix the bug" --model claude-opus-5   # a concrete model id, always wins over a tier
```

- **Tier** (`--tier`): `local`, `light`, `standard`, `max` -- a capability class.
- **Effort** (`--effort`): `low`, `medium`, `high`, `xhigh`, `max`, or `default` (pass nothing; the
  agent uses its own default).
- **Profile** (`--profile`): a named (tier, effort) pair. Shipped: `local` (local tier),
  `light`, `standard` (both at the agent's default effort), `deep` (standard tier, `xhigh`)
  and `max` (max tier, `max` effort). `--tier`/`--effort` override the matching half of
  `--profile`; `--model` overrides the model the tier maps to (the effort still applies).
- An unknown profile, tier or effort fails before anything launches and lists the valid values.

Each framework maps the abstraction onto its own model ids and its own way of passing them.
The mapping is data, not code (the shipped catalog is `crates/ta-runtime/src/model-profiles.default.toml`;
every id in it carries the vendor doc URL and the date it was read):

| Framework (command) | light / standard / max | Effort delivered as |
|---|---|---|
| Claude Code (`claude`) | `claude-haiku-5-5` / `claude-sonnet-5-5` / `claude-opus-5-5` via `--model` | env `CLAUDE_CODE_EFFORT_LEVEL` |
| Codex (`codex`) | `gpt-6-luna` / `gpt-6.1-sol` / `gpt-6-astra` via `--model` | `-c model_reasoning_effort="<level>"` |
| Gemini CLI (`gemini`) | `flash-lite` / `flash` / `pro` via `--model` | unsupported (no flag or env; only `modelConfigs` in its settings.json) |
| Antigravity (`agy`) | none mapped (ids come from `agy models`) | `--effort <level>` |
| Ollama (`ta-agent-ollama`) | none shipped (model names are per machine) | `--thinking-mode` (`low` = off, higher = on) |
| Claude Flow and custom agents | unmapped unless you map them | unmapped unless you map them |

Anything a framework cannot express is reported, never dropped silently: TA prints
`[warning] ...` saying which tier or effort was not applied and how to configure it, and records
`effort_applied=false`. Every launch prints (and logs) one line:

```
[model] agent=claude-code tier=standard effort=xhigh model=claude-sonnet-5-5 effort_applied=true via=env model_via=arg
```

The same values are stored on the goal: `ta goal status <id>` shows a `Model:` line, and
`ta cost report --group-by tier,effort` groups cost by them (`effort` shows `unsupported` where an
effort was requested but not applied, `default` where none was requested).

**Where the choice comes from** (first match wins, per axis): command-line flags, then the
`<!-- profile: deep -->` / `<!-- tier: ... -->` / `<!-- effort: ... -->` markers on the lines right
under the goal's `PLAN.md` phase heading (used with `ta run --phase <id>`), then `[defaults]` in
`.ta/model-profiles.toml`, then `[defaults]` in `~/.config/ta/model-profiles.toml`. Mappings
layer the same way: shipped catalog, then the agent manifest, then your user file, then your
project file.

**Changing or adding a mapping** -- put it in `.ta/model-profiles.toml` (project) or
`~/.config/ta/model-profiles.toml` (user). Keys under `[frameworks.<name>]` match the agent name
(`claude-code`) or its command (`claude`):

```toml
[defaults]
profile = "standard"                 # used when no flag and no PLAN.md marker asks for one

[profiles.review]                    # your own named profile: ta run --profile review
tier = "standard"
effort = "high"

# Map the local tier for Ollama-backed agents (model names come from `ollama list`).
[frameworks.ta-agent-ollama.model_map.tiers]
local = "qwen3.5:9b"

# Pin a different Claude model for the standard tier.
[frameworks.claude.model_map.tiers]
standard = "claude-sonnet-5-5"
```

A mapping has a delivery (`args = [...]` for CLI flags, `config = [...]` for config-override
arguments such as Codex's `-c key=value`, `env = { NAME = "..." }` for environment variables) and
values (`tiers` / `levels`); `{value}` in the delivery is replaced by the mapped value. A level
or tier missing from the table is unsupported for that agent (TA warns). An agent manifest
(`.ta/agents/<name>.yaml` or `.toml`) can carry the same `model_map` / `effort_map` blocks inline,
plus an `env` map of variables passed to the agent through the sandbox's environment scrub
(variables on the sandbox deny list, such as `TA_*` secrets, are still dropped, with a warning):

```yaml
# .ta/agents/agy.yaml -- an Antigravity agent; models come from `agy models`
name: agy
command: agy
args: ["{prompt}"]                   # your agent's launch options
model_map:
  args: ["--model", "{value}"]
  tiers:
    light: <an id from `agy models`>
effort_map:
  args: ["--effort", "{value}"]
  levels: { low: low, medium: medium, high: high, xhigh: xhigh, max: max }
```

**Context files.** A manifest can list files whose text TA adds to the agent's context at goal start:

```yaml
context:
  files:
    - .ta/constitutions/style.md      # relative to the project
    - ~/.config/ta/house-style.md     # your home directory
    - /srv/shared/glossary.md         # an absolute path
```

Paths outside the project (absolute, `~/`, `../`, or a symlink that leaves it) are allowed, and each one TA reads is reported when the goal starts, for example `context file outside the project: /srv/shared/glossary.md (from /work/app/.ta/agents/agy.yaml)`. The same line is logged, and `ta doctor` lists them per manifest, so a project manifest you did not write cannot pull in other files unnoticed. Files in your credential stores (`~/.ssh`, `~/.aws`, and the like) are never read into the context; TA warns and skips them. A listed file that does not exist is skipped with a warning.

Virtual-team launches: a `[[members]]` entry in `.ta/team.toml` may set `profile = "deep"` and/or
`effort = "max"`; the daemon passes `--profile` / `--effort` on every `ta run` it builds for that
role. The existing `model_tier` / `[model_tiers]` mechanism still resolves to a concrete id passed
as `--model` (which beats the profile's tier mapping; the profile's effort still applies).

`--model`, `--profile`, `--tier` and `--effort` are not yet forwarded by `--phases`
(serial-phases) or `--sub-goals` (swarm) runs: TA warns and ignores them there.

#### List available frameworks

```bash
ta agent frameworks
ta agent list --frameworks   # alias
```

#### Show framework details

```bash
ta agent info codex
ta agent info claude-flow
```

#### Running goals with a local model (ta-agent-ollama)

> **Experimental preview** — `ta-agent-ollama` is an experimental feature. To enable it, add the following to your `.ta/daemon.toml`:
> ```toml
> [experimental]
> ollama_agent = true
> ```
> Local model support is off by default. Tool-calling quality varies by model; results may be less reliable than Claude Code or Codex.

`ta-agent-ollama` is a standalone binary that drives any OpenAI-compatible local model endpoint (Ollama, llama.cpp server, LM Studio, vLLM) through a full tool-use loop.

**Quick start with Ollama:**

```bash
# 1. Install Ollama and pull a model
brew install ollama          # macOS
ollama pull qwen2.5-coder:7b

# 2. Generate a manifest
ta agent new --model ollama/qwen2.5-coder:7b

# 3. Run a goal
ta run "refactor the auth module" --agent qwen-coder
```

**Quick start with llama.cpp server:**

```bash
# 1. Install and start the server
brew install llama.cpp
llama-server -m ~/models/qwen2.5-coder-7b-Q4_K_M.gguf \
  --port 8080 --ctx-size 8192 --jinja

# 2. Run a goal pointing at the server
ta run "refactor the auth module" \
  --agent ta-agent-ollama \
  -- --model qwen2.5-coder-7b --base-url http://localhost:8080
```

`ta-agent-ollama` validates model function-calling support on startup. If the model doesn't support native tool calling, it automatically falls back to Chain-of-Thought mode (the model describes tool calls in text which are then parsed and executed). Use `--skip-validation` to bypass the startup probe for offline use.

**Memory write-back:** the agent reads memory from `$TA_MEMORY_PATH` and writes new entries to `$TA_MEMORY_OUT`; TA ingests those entries after the agent exits, making them available to future goals.

**Supported models** (verified with Ollama 0.6.x and llama.cpp server):

| Model | Tool calling | Notes |
|-------|-------------|-------|
| `qwen2.5-coder:7b` | Full | Recommended default |
| `qwen2.5-coder:14b` | Full | Best coding quality |
| `phi4-mini` | Full | Fast on Apple Silicon |
| `llama3.1:8b` | Full | Good general use |
| `mistral:7b-instruct-v0.3` | Full | Reliable, fast |

See `docs/agent-framework-options.md` for a full comparison of Ollama, llama.cpp server, vLLM, and LM Studio.

## Why This Matters

**The short version:** AI agents that can only act while you're watching aren't autonomous — they're autocomplete with extra steps.

AI agents that can only act while you're watching aren't autonomous — they're autocomplete with extra steps. The bottleneck isn't the agent's capability; it's the human's attention. Every time the agent needs to write a file, send an email, modify a database record, or run a command, someone has to be present to approve it or clean up after it. That's not delegation — that's supervision, and it doesn't scale.

Trusted Autonomy is built on a different premise: that safe autonomy requires a boundary, not a babysitter. The agent works in a complete isolated copy of your project — code, documents, database scripts, whatever the goal touches — and runs to completion without requiring your attention. When it's done, you see the entire result as a single reviewable unit: what changed, why, what the automated review found, what risks were flagged. You approve or deny — partially or entirely, with follow-up questions fed back to the agent on any item. Nothing lands in your real environment until you say so.

This changes the human role fundamentally. Instead of monitoring every step to prevent mistakes, you define goals, set the rules once in a constitution, and review outcomes. You become the architect and product guide — the person who decides what should be built and whether the result meets the bar — not the implementor who has to stay present to keep things from going sideways.

The model works across workloads beyond code. An agent writing database migrations, drafting customer emails, posting to social channels, or modifying infrastructure faces the same problem: the blast radius of an unchecked mistake is real, and humans can't be present for every action at scale. A staging boundary with constitutional rules and pre-apply review applies equally whether the artifact is a Terraform file, an outbound email, a social post, or a database schema. The governance layer doesn't care what kind of work the agent is doing — it cares that nothing irreversible happens without a human having seen it first.

Compliance capability is directly in play. Regulated industries need demonstrable answers to "who approved this, when, under what rules, and what did the automated review find?" TA produces a signed audit trail for every goal: the objective, the agent identity, the constitution version, the supervisor findings, and the human approval — all chained together. That's not a feature bolted on for enterprise sales; it's what the staging-and-review model produces naturally.

Multi-step and autonomous workflows are where the compounding value is clearest. A single goal run is useful. A chained sequence — research → draft → review → apply → verify — where each step's output feeds the next, governed by the same constitutional rules throughout, running while the team is focused elsewhere, is a different order of productivity. The human sets the destination and the constraints. The system executes, flags exceptions, and presents a coherent result. That's the shift from task tool to execution substrate.

---

## Why Rust

TA is written in Rust. This is a deliberate choice worth understanding if you are evaluating, integrating, or contributing to TA.

**Safety on the mediation path.** TA sits between an AI agent and your codebase — mediating every file write, git operation, patch application, and external call. That path must not crash, leak memory, or corrupt state mid-apply. Rust eliminates use-after-free, data races, and null dereferences at compile time. These are not hypothetical bugs; they are the exact failure modes that would make a governance layer untrustworthy.

**Fearless concurrency.** Parallel goal fan-out, background watchdogs, concurrent staging, and event routing all require shared mutable state across threads. Rust's borrow checker makes data races a compile error. TA runs complex multi-agent workflows without locks-and-hope.

**Single static binary.** TA installs with one command on any machine — no Python version mismatch, no Node.js, no JVM, no runtime to manage. This is a requirement for a tool that must work reliably in every developer environment, including CI runners and air-gapped servers.

**Performance on the hot path.** Diff computation, staging copy, patch application, and JSONL store reads all run inline. For large codebases (Unreal Engine source, large monorepos) this matters — a slow mediation layer becomes a tax on every agent run.

**The honest tradeoff.** Longer compile times, steeper onboarding, smaller talent pool than Go or Python. The correctness guarantees justify the cost: a governance layer developers don't trust is worthless regardless of how fast it is to build.

---

## Local Models (Ollama)

TA supports running goals against local models via [Ollama](https://ollama.ai), with no cloud API key required. The `ta-agent-ollama` plugin implements a full tool-use loop against any OpenAI-compatible endpoint.

> For full details — prerequisites, model selection, thinking-mode, hardware sizing, and troubleshooting — see the [ta-agent-ollama plugin README](../plugins/ta-agent-ollama/README.md).

### Install the plugin

```bash
# Install agent profiles for Qwen3.5 models (recommended)
ta agent install-qwen --size 9b

# Or install the plugin manifest from GitHub
ta plugin install github:trustedautonomy/ta-agent-ollama
```

### Migrate from a previous installation

If you have existing Ollama agent profiles from an older TA installation:

```bash
ta agent migrate ollama
```

### Prerequisites

Install Ollama first:
- **macOS**: `brew install ollama` or download from [ollama.ai](https://ollama.ai)
- **Linux**: `curl -fsSL https://ollama.ai/install.sh | sh`

**VRAM requirements by model size:**

| Model | VRAM | Best for |
|---|---|---|
| `qwen3.5:4b` | ~4 GB | Quick edits, simple scripts, fast iteration |
| `qwen3.5:9b` | ~8 GB | Mid-complexity tasks, most coding work |
| `qwen3.5:27b` | ~20 GB | Complex multi-file refactors, planning, research |

### Install a Qwen3.5 agent

```bash
# Install a specific size (pulls model + installs agent profile)
ta agent install-qwen --size 9b

# Install all sizes
ta agent install-qwen --size all

# Check prerequisites
ta agent doctor qwen3.5-9b
```

`ta agent install-qwen` checks that Ollama is installed and running, runs `ollama pull` to download the model, and writes a ready-to-use agent profile to `~/.config/ta/agents/`.

### Install a Gemma 4 agent

Gemma 4 (released April 2025) offers strong coding and reasoning in the sub-14B tier, making it a great choice for M1/M2 Macs and mid-range Windows machines.

```bash
# Auto-detects your hardware and installs the largest profile that fits
ta agent install gemma4

# Check prerequisites after install
ta agent doctor gemma4-4b    # or gemma4-12b depending on what was installed
```

`ta agent install gemma4` detects your available VRAM or unified memory and selects:

| Profile | Model | Selected when |
|---|---|---|
| `gemma4-4b` | `gemma4:4b` | < 16 GB VRAM (discrete) or < 24 GB unified (Apple Silicon) |
| `gemma4-12b` | `gemma4:12b` | ≥ 16 GB VRAM (discrete) or ≥ 24 GB unified (Apple Silicon) |

### Run a goal with a local model

```bash
ta run "Fix the authentication bug" --agent qwen3.5-9b
ta run "Fix the authentication bug" --agent gemma4-4b
```

### Automatic model selection

If you have multiple Qwen3.5 variants installed, `ta-agent-ollama` can pick the largest available one automatically:

```bash
ta-agent-ollama --model qwen3.5:auto
```

TA selects the largest installed variant (27b > 9b > 4b) and prints which model was selected.

### Thinking mode

Qwen3.x models support a chain-of-thought reasoning mode that can significantly improve results on complex tasks. The bundled profiles configure thinking mode automatically:

- `qwen3.5-4b`: thinking **off** — direct responses, stays within context limits
- `qwen3.5-9b`: thinking **on** — better results on complex reasoning tasks
- `qwen3.5-27b`: thinking **on** — significantly enhanced reasoning on hard problems

To override the default, pass `--thinking-mode true` or `--thinking-mode false` to `ta-agent-ollama` directly, or edit the `args` list in your agent profile TOML.

### View installed local agents

```bash
ta agent list --local
```

Shows each local agent's model tag, estimated VRAM requirement, and whether the model is already downloaded in Ollama.

#### Add a custom framework

The fastest way is `ta agent new`:

```bash
# Generate a manifest for a local Ollama model
ta agent new --model ollama/qwen2.5-coder:7b

# Generate from a starter template
ta agent new --template ollama        # Local Ollama model
ta agent new --template codex         # OpenAI Codex
ta agent new --template openai-compat # Any OpenAI-compatible endpoint
ta agent new --template custom-script # Shell script agent
```

Or create a TOML manifest manually in `.ta/agents/` (project-level) or `~/.config/ta/agents/` (user-level). If a project manifest and a user-level manifest have the same `name`, the user-level one wins and TA logs a warning naming both files, so a repository cannot replace an agent you installed. A manifest's `inherit:` may name a file in the manifest's own directory (or below it) or in `~/.config/ta/agents/`; any other path is refused:

```toml
# ~/.config/ta/agents/my-agent.toml
name        = "my-agent"
version     = "1.0.0"
description = "My custom agent backend"
command     = "my-agent-bin"
args        = ["--headless"]
context_inject = "prepend"   # prepend | env | arg | none

[memory]
inject    = "context"     # context | mcp | env | none
write_back = "exit-file"  # exit-file | mcp | none
```

Check prerequisites and validate:

```bash
ta agent doctor my-agent              # checks command, endpoint, API keys
ta agent framework-validate ~/.config/ta/agents/my-agent.toml
ta agent test my-agent                # smoke-test instructions
```

Then use it:

```bash
ta run "Fix the bug" --agent my-agent
```

#### Install a framework from the registry

Download a community-published manifest and install it locally:

```bash
# Install by registry name (writes to .ta/agents/ by default)
ta agent install qwen-coder

# Install globally (writes to ~/.config/ta/agents/)
ta agent install qwen-coder --global
```

`ta agent install` fetches the manifest from `$TA_AGENT_REGISTRY_URL` (or the default TA registry), verifies the SHA-256 checksum, validates the TOML, and writes the manifest to the local or global agents directory.

#### Publish a framework to the registry

```bash
ta agent publish ~/.config/ta/agents/my-agent.toml
```

TA validates the manifest, computes its SHA-256 checksum, and submits it to the registry. If the registry is unreachable, the command prints the checksum and instructions for opening a PR manually.

#### Default framework

Set per-project defaults in `.ta/daemon.toml`:

```toml
[agent]
default       = "qwen-coder"       # baseline default agent — used by ta run unless overridden
qa_framework  = "claude-code"      # used by automated QA workflow roles
```

`default` is the baseline default-agent setting: a single, data-defined config value with no built-in list of valid names — any installed agent/framework name works. The legacy `default_framework` key is still honored if `default` is left unset, so existing `.ta/daemon.toml` files keep working unchanged.

#### Full agent and model switching (workload, workflow, and persona tiers)

`ta run` resolves the effective agent through a full tier hierarchy, evaluated most-specific-first (highest wins):

1. `--agent <name>` flag (explicit per-run override)
2. **Persona-level binding**: the `agent` field in `.ta/personas/<name>.toml`, applied when `--persona <name>` is passed. Set it with:
   ```bash
   ta persona new financial-analyst --agent claude-opus-4-8
   ta persona set-agent financial-analyst claude-opus-4-8   # or update an existing persona
   ```
3. **Workflow-level binding**:
   - `agent_framework` field in the workflow YAML (when `--workflow <file>` points to a YAML file), or
   - `[agent].default` in `.ta/workflow.toml`:
     ```toml
     [agent]
     default = "codex"
     ```
4. **Workload-type-level default**: `[workload_agents].<type>` in `.ta/workflow.toml`, matched against the `--workload <type>` flag on `ta run`:
   ```toml
   [workload_agents]
   bugfix = "claude-opus-4-8"
   docs   = "claude-sonnet-4-6"
   ```
   ```bash
   ta run "Fix the null-pointer crash" --workload bugfix
   ```
   Workload classification is manual/opt-in until v0.17.0.12.20's `ta-brain` routing layer ships automatic classification.
5. `[agent].default` in `.ta/daemon.toml` (falls back to the legacy `[agent].default_framework` if `default` is unset)
6. Built-in default: `claude-code`

To inspect what `ta run` will use without actually running a goal:

```bash
ta daemon config
```

Output includes the effective agent, the config file being used, and which source provided the value. `ta dev` applies the same resolution order.

You can also add YAML agent configs (see [Agent Configuration](#agent-configuration)).

#### `agent = "auto"` — supervisor auto-pick

Any tier above (persona, workflow, workload-type, or daemon baseline) accepts the literal value `"auto"` instead of a fixed agent ID:

```bash
ta team assign reviewer auto --security auto
ta persona set-agent financial-analyst auto
```

```toml
# .ta/workflow.toml
[agent]
default = "auto"
```

When resolution reaches a tier set to `"auto"`, it stops there — it does **not** fall through to lower tiers — and hands the choice to the supervisor's recommendation instead of a fixed value. The v1 heuristic (no historical per-agent telemetry yet — that lands in v0.17.0.12.15) prefers the alphabetically-first entry in `.ta/daemon.toml`'s `[agent].trusted_binaries` allowlist, falling back to the legacy `default_framework`, then the hardcoded `claude-code` default.

Per the Observable & Actionable constitution principle, `"auto"` is never a black box: every recommendation is logged and appended to `.ta/agent-recommendations.jsonl` with its rationale. View the history with:

```bash
ta agent recommendations
ta agent recommendations --limit 10
```

---

## Common Workflows

### Single Task

The most basic workflow: one goal, one review, one apply.

```bash
ta run "Refactor the auth module"
# Wait for agent to finish...

ta draft view <draft-id>
ta draft approve <draft-id>
ta draft apply <draft-id>
```

When a VCS adapter is detected (e.g., Git), `ta draft apply` automatically runs the full submit workflow (commit + push + PR). After apply completes, your working branch is restored to the branch you were on before apply (e.g., `main`) — the feature branch created for the commit is preserved but you are returned to your original branch. Use `--no-submit` to copy files only:

```bash
ta draft apply <draft-id>              # auto-submits when VCS detected
ta draft apply <draft-id> --no-submit  # copy files only, no VCS ops
ta draft apply <draft-id> --dry-run    # preview what would happen, changes nothing
```

**Dry run changes nothing.** `--dry-run` prints what an apply would do (files, the branch it would create, the PLAN.md checkmarks it would carry, the phase status and the version it would set, the verification it would run) and then stops. It does not take the apply lock, approve the draft, create a branch, copy a file, touch PLAN.md, move the goal or the draft to Applied, or delete staging. Run it as often as you like; a real apply afterwards behaves exactly as the preview said.

**Apply never writes onto a protected branch.** Before any file is written, apply switches to (or creates) a feature branch if you are on a protected branch such as `main` or `master`. This holds with `--no-submit` too: the changes are then left uncommitted on the feature branch and `main` is untouched. If the branch cannot be created, apply stops before writing anything and tells you why:

```
VCS pre-flight failed: could not create a feature branch before writing files.
Aborted with no changes made to the source tree (it is still on protected branch 'main').
```

Fix the cause it names (usually a stale `.git/index.lock` or a working tree that cannot switch branches) or switch to a feature branch yourself (`git switch -c my-branch`), then re-run `ta draft apply`.

**PLAN.md: only the target phase changes.** With `--phase` (or a goal linked to a phase), apply carries three kinds of edit from the draft's `PLAN.md`, and refuses everything else:

| Carried | Rule |
|---|---|
| Checkmarks | An item of the target phase the draft checked is checked in `PLAN.md`. |
| Item rewrites | If you reworded an item of the target phase in the draft, the new text is carried when the draft item has the same list number and the item in `PLAN.md` is still unchecked. |
| New phase blocks | A whole phase the draft added (a heading whose id no phase in `PLAN.md` has) is inserted next to its neighbours. |
| Refused | Any change to another existing phase: its items, text, or status marker. The `done` status is never copied from a draft. |

Every other byte is left alone: blank lines, code fences, other phases, and the checkboxes in them (including human-gate items such as sign-offs, which apply never checks).

If the draft checks an item that matches nothing in `PLAN.md` (it was removed, renumbered, or reworded where the `PLAN.md` item is already checked), apply stops with a non-zero exit before writing `PLAN.md` and names the items. Restore the item's number and text in the draft's `PLAN.md` and re-run `ta draft apply`. `ta draft apply --dry-run` shows the same message as "would FAIL". `--skip-plan-merge` overrides the check. Apply never checks an item on your behalf. If the phase still has unchecked items when you apply, it stays at its current status and the open items are listed:

```
[plan-merge] Phase v0.17.11.29: 2 item(s) were not completed by the draft and stay unchecked: item 6 "..."; item 7 "...". Finish them, or move them to a named future phase (Deferred Items Policy), then mark the phase done.
```

The version apply sets is the one `ta plan expected-version` reports (the last phase of the unbroken run of done phases), so it does not lag when a later phase is already done.

When a draft includes a version bump tied to a plan phase, `ta draft apply` prints an info line rather than a warning:

```
  [version] Bump (0.15.19-alpha.3 → 0.15.19-alpha.4) is in https://github.com/org/repo/pull/42 — will land on merge. ✓
```

This means the version bump was committed to the feature branch and will land on `main` when the PR merges. No manual action is required — the CI `version-check` job will pass once the PR is merged.

### Workflow Selection

Every `ta run` uses a named *workflow* that controls how the goal is dispatched. The default is `single-agent` (one agent, one staging directory), which is backwards-compatible with all existing usage.

**Choosing a workflow:**

```bash
ta run "goal"                              # default: single-agent
ta run "goal" --workflow single-agent      # explicit (same as default)
ta run "Implement v0.13.7" --workflow serial-phases --phases v0.13.7.1,v0.13.7.2
ta run "Big refactor" --workflow swarm --sub-goals "Refactor auth" "Refactor DB"
```

**See available built-in workflows:**

```bash
ta workflow list --builtin
```

Output:

```
Built-in workflows (use with: ta run "goal" --workflow <name>):

  single-agent         Default: one agent in one staging directory (backwards-compatible)
  serial-phases        Chain phases serially: each phase as follow-up in same staging, one PR at end
  swarm                Parallel sub-goals with integration agent
  approval-chain       Sequential human approval steps (v0.13.7.3+)
```

**Resolution order** (first match wins):

1. `--workflow <name>` flag on `ta run`
2. `channels.default_workflow` in `.ta/config.yaml` (project-level default)
3. Built-in `single-agent` (backwards-compatible default)

**Set a project-level default workflow:**

```yaml
# .ta/config.yaml
channels:
  default_workflow: serial-phases
```

### Serial Phase Chains

Run multiple plan phases in sequence with automatic follow-up chaining. Each phase runs as a follow-up goal in the same staging directory. Between phases, configurable gates (build, test, clippy, custom commands) must pass. The final output is a single draft covering all phases.

```bash
# Run two phases in sequence with build+test gates between each
ta run "Implement v0.13.7" \
  --workflow serial-phases \
  --phases v0.13.7.1,v0.13.7.2 \
  --gates build \
  --gates test

# Built-in gates: build, test, clippy
# Any other value is run as a shell command in the staging directory:
ta run "Implement feature" \
  --workflow serial-phases \
  --phases v0.14.3,v0.14.4 \
  --gates "make check" \
  --gates clippy
```

When all phases pass, build the combined draft:

```bash
ta draft build --latest        # build draft from last phase's staging
ta draft build --goal <id>     # build from specific goal
```

**If a gate fails**, the workflow stops with an actionable error:

```
Gate 'test' failed after phase v0.13.7.1.
  Staging: .ta/staging/abc123/
  Fix the issue, then resume with:
  ta run --workflow serial-phases --resume-workflow wf-abc123
```

The workflow state is saved to `.ta/serial-workflow-<id>.json` so you can inspect which steps passed/failed.

**Automatic gate-failure recovery** (`--on-gate-failure=auto-fix`): instead of stopping on the first gate failure, launch a follow-up goal whose objective is the gate's own failure output (the same follow-up mechanism `--follow-up-goal` uses), then re-evaluate the gates. This repeats up to `--gate-failure-retry-cap` times (default 1) per gate failure — a second consecutive failure always escalates to a human, so this never becomes an infinite fix-loop on a genuinely unfixable failure.

```bash
ta run "Implement v0.17.0.13" \
  --workflow serial-phases \
  --phases v0.17.0.13,v0.17.1 \
  --gates build --gates test \
  --on-gate-failure auto-fix \
  --gate-failure-retry-cap 2
```

`--on-gate-failure pause` (the default) is unchanged from prior behavior: mark the step failed and stop immediately.

### Parallel Agent Swarms

Decompose a goal into independent sub-goals. Each sub-goal runs as its own agent in a separate staging directory. After all complete, an optional integration agent merges the results.

```bash
# Run two sub-goals independently (separate staging dirs)
ta run "Big auth refactor" \
  --workflow swarm \
  --sub-goals "Refactor login endpoint" \
  --sub-goals "Refactor session management"

# With per-agent gates and integration step
ta run "Multi-area refactor" \
  --workflow swarm \
  --sub-goals "Update auth module" \
  --sub-goals "Update billing module" \
  --gates build \
  --gates test \
  --integrate
```

Without `--integrate`, each sub-goal's draft is built separately:

```bash
ta draft build --goal <sub-goal-1-id>
ta draft build --goal <sub-goal-2-id>
```

With `--integrate`, an integration agent receives all passed staging paths and merges them into a single coherent draft.

Swarm state is persisted to `.ta/swarm-workflow-<id>.json`. Failed sub-goals are reported but don't block the others from completing.

#### Sub-goal dependencies

Use `depends_on` in a YAML swarm definition to declare execution order:

```yaml
# .ta/workflows/my-swarm.yaml
workflow: swarm
sub_goals:
  - title: "Write unit tests"
    objective: "Add unit tests for auth module"

  - title: "Refactor auth module"
    objective: "Refactor auth.rs to use the new session API"
    depends_on:
      - "Write unit tests"

  - title: "Update API docs"
    objective: "Update OpenAPI spec for the changed endpoints"
    depends_on:
      - "Refactor auth module"
```

Sub-goals run as soon as all their dependencies have passed. If a dependency fails, all dependents are automatically skipped (marked with `[skipped due to failed dependency]` in the summary).

Use `ta workflow validate` to check a swarm definition for unknown dependencies and cycles before running:

```bash
ta workflow validate .ta/workflows/my-swarm.yaml
```

Sub-goals with no dependency relationship between them run **genuinely concurrently** — each launches on its own OS thread and their process start times overlap, not a serialized loop. Sub-goals are automatically partitioned into waves: a wave only contains sub-goals whose dependencies are already satisfied, and every wave runs to completion before the next one starts.

### Dependency Waves for Plan Phases (`ta plan waves`)

Before parallelizing a batch of PLAN.md phases, see which ones are actually safe to run concurrently and which must stay sequential:

```bash
# Defaults to the current next-actionable phases
ta plan waves

# Or specify an explicit batch
ta plan waves --phases v0.17.1,v0.17.2,v0.17.3,v0.17.4

# Machine-readable output
ta plan waves --phases v0.17.1,v0.17.2 --json
```

This is **read-only analysis** — it doesn't launch anything. It partitions the given phases into ordered waves by parsing two declarations from each phase's PLAN.md entry:

- **`**Depends on**:`** — the existing prose line every phase already has (e.g. `**Depends on**: v0.17.0.12.33 (hard blocking dependency), v0.13.7 (...)`). A real ordering constraint: phases in wave *N* only depend on phases in earlier waves.
- **`**API impact**:`** (new, v0.17.0.12.34) — an optional, author-declared line naming the functions/structs/traits/exports a phase's work touches, semicolon-separated:

  ```markdown
  ### v0.17.0.12.34 — Safe Parallel + Sequential Phase Execution
  <!-- status: in_progress -->
  **Depends on**: v0.17.0.12.33, v0.17.0.12.31
  **API impact**: adds ta_decision::gate::Diverge variant; modifies TeamRole::find_by_role signature
  ```

  Two phases with no `Depends on` relationship between them, but overlapping `API impact` tokens, are still downgraded to separate (sequential) waves — file-overlap alone misses this conflict class, since two phases touching *different* files can still collide if one changes a signature the other's work assumes is unchanged. This is a cheap, conservative, upfront heuristic: it only catches conflicts someone actually declared. Real, undeclared drift between concurrently-run phases is caught later, for real, by the integration-time gate below — declaring `API impact` is optional but recommended for any phase whose scope touches shared internals.

Parallel execution stays **opt-in and conservative**: `ta plan waves` only tells you what's safe; a human (or an automation script) still explicitly chooses to run a wave's members concurrently, e.g. by building a swarm from that wave's phase IDs (`ta run ... --workflow swarm --sub-goals ...`).

**The underlying planner is a standalone crate.** As of v0.17.8, the topological-sort-plus-conflict-pass algorithm above lives in [`Trusted-Autonomy/task-graph`](https://github.com/Trusted-Autonomy/task-graph), a public, offline, dependency-free (besides `thiserror`) Rust crate — TA's own `ta-workflow` depends on it rather than carrying an in-tree copy. Reach for it directly if you need the same wave-planning logic outside TA (a non-Rust runner can shell out to a small CLI wrapper or bind to it via WASM — see the crate's README for the integration shapes).

#### Integration-time conflict resolution

When a swarm wave produces more than one *passed* sub-goal, `execute_swarm` automatically merges their changes into the first sub-goal's staging directory (a real three-way merge per changed file, base = the current source content) and re-runs the configured `--gates` against the combined result — this is the real backstop for whatever the upfront `API impact` check didn't catch, because it wasn't declared. If the integration gate fails, it reuses the exact same auto-fix mechanism as `--on-gate-failure=auto-fix` (a capped-retry follow-up goal whose objective is the gate's own failure output, escalating to a human on a second consecutive failure) rather than a second, parallel auto-fix path.

### Follow-Up Iterations

Fix issues discovered during review without losing context. The smart follow-up system scans your goals, drafts, plan phases, and verification failures to find what you want to resume — no need to remember branch names, draft IDs, or internal state.

```bash
# Interactive picker — shows all actionable follow-up candidates
ta run --follow-up

# Follow up on a specific draft (denied, failed verify, etc.)
ta run --follow-up-draft <draft-id-prefix>

# Follow up on a specific goal
ta run --follow-up-goal <goal-id-prefix>

# Resume work on a specific plan phase
ta run --follow-up --phase v0.10.9

# With a specific parent goal (legacy shortcut, still works)
ta run "Address review feedback" --follow-up <goal-id-prefix>

# With detailed instructions
ta run --follow-up --objective "Fix the discuss items on config.toml -- add env var override support"
```

When you run `ta run --follow-up` with no arguments, TA presents an interactive picker:

```
Follow-up candidates:

   1) [goal] v0.10.8 — Pre-Draft Verification Gate — failed: build error (2h ago)
      Added VerifyConfig struct with block/warn/agent failure modes
   2) [draft] v0.10.7 — Documentation Review — denied: needs more examples (1d ago)
      Updated USAGE.md with new command documentation
   3) [verify] v0.10.6 — Release Process — verify warnings (2) (3d ago)
      Added release workflow template

Select candidate [1-3] (or 'q' to cancel):
```

The agent receives rich follow-up context injected into CLAUDE.md — including what was attempted previously, verification failures with command output, denial reasons, and reviewer discussion comments.

When the parent goal's staging directory still exists, TA prompts to reuse it. Choosing yes (the default) means work accumulates into a single unified draft.

```toml
# .ta/workflow.toml -- follow-up behavior
[follow_up]
default_mode = "extend"       # "extend" (reuse staging) or "standalone" (fresh copy)
auto_supersede = true          # auto-supersede parent draft when extending
```

### Pre-Draft Verification

Run build/lint/test checks automatically after the agent exits but before the draft is created. If any check fails, the draft is blocked — no broken code reaches review.

The `[verify]` settings below (and `[[required_checks]]`, `[supervisor]`, `[notify]`) are read from the project's own `.ta/workflow.toml`. A `workflow.toml` inside a goal's staging workspace is ignored, so an agent cannot add, change or switch off a check. The commands run on the host after the agent exits, against the agent's changed files, and are not sandboxed; keep them to build and test commands you would run yourself.

```toml
# .ta/workflow.toml — flat string list (simple)
[verify]
commands = [
    "cargo build --workspace",
    "cargo test --workspace",
    "cargo clippy --workspace --all-targets -- -D warnings",
    "cargo fmt --all -- --check",
]
on_failure = "block"   # "block" (no draft), "warn" (draft with warnings)
timeout = 300          # seconds per command (legacy global timeout)
```

For per-command timeouts, use structured commands:

```toml
# .ta/workflow.toml — per-command timeouts
[verify]
default_timeout_secs = 300     # default when command omits timeout_secs
heartbeat_interval_secs = 30   # progress heartbeat interval (default: 30)

[[verify.commands]]
run = "cargo fmt --all -- --check"
timeout_secs = 60

[[verify.commands]]
run = "cargo clippy --workspace --all-targets -- -D warnings"
timeout_secs = 300

[[verify.commands]]
run = "./dev 'cargo test --workspace'"
timeout_secs = 900
```

A step that prints nothing for too long is reported as hung instead of waiting forever. The limit defaults to 300 seconds of silence and is configurable globally or per command (`0` disables it):

```toml
# .ta/workflow.toml
[verify]
no_output_timeout_secs = 600   # default 300; 0 turns the hang check off

[[verify.commands]]
run = "./dev 'cargo test --workspace'"
timeout_secs = 1800
no_output_timeout_secs = 900   # this command may be quiet for 15 minutes
```

When the limit is hit, the step and everything it started are killed and the report names the step (for example `2/4`), the test binary that was running, the tests that started and never finished, the last lines of output, and the exact setting to change. A failing step lists the failing test names, and a timing table at the end shows how long every step took.

Both formats are supported. Verification output is streamed in real time with command labels (e.g., `[cargo] Compiling...`), and a heartbeat is emitted every `heartbeat_interval_secs` so you know the process is still running. If a command times out, the error includes the last 20 lines of output and a suggestion to increase the timeout.

When a command fails in block mode, TA shows the full command output (stdout + stderr) with the exit code, then offers to re-enter the agent immediately:

```
--- cargo test --workspace (exit code: 101) ---
  running 42 tests
  test auth::tests::token_refresh ... FAILED
  ... (18 lines omitted) ...
  1 test failed
---

Re-enter the agent to fix these issues? [Y/n]
```

If you confirm, the agent re-launches with the failure details injected into CLAUDE.md. After the agent exits, verification runs again automatically. In non-interactive or headless mode, TA prints instructions instead:

```bash
# Re-enter the agent to fix issues
ta run --follow-up

# Re-run verification manually
ta verify <goal-id-prefix>

# Skip verification on run (use sparingly)
ta run --skip-verify

# Skip pre-submit verification on apply
ta draft apply <draft-id> --skip-verify
```

If pre-submit verification fails during `ta draft apply`, the changes are already applied to your project but not committed. You can fix the issues and re-run the apply, skip verification, or revert with `git checkout -- .`.

In warn mode (`on_failure = "warn"`), the draft is created but carries verification warnings visible in `ta draft view`.

**Goals build in their own target directory.** For Rust projects, `ta run` sets `CARGO_TARGET_DIR` for the agent and for verification to the project's shared build cache under `.ta/build-cache/` (see "Shared build cache" under staging), or to `<staging>/target` with `--no-build-cache` or `[staging] build_cache = false`. Either way build artifacts compiled in a goal's staging directory never land in your project's `target/` (they bake the staging path into test binaries, which then fail once staging is cleaned). A `<staging>/target` directory is removed with staging. To use a different location, set `CARGO_TARGET_DIR` in `[agent_env]` of `.ta/workflow.toml` and TA leaves it alone.

`ta init` generates a pre-populated `[verify]` section for Rust projects. Other project types get commented-out examples.

#### Constitution Pattern Scan

When `ta draft build` runs, TA automatically scans changed Rust files for potential §4 (CLAUDE.md injection cleanup) violations — functions that inject context into the workspace but may not restore it on all error paths.

```
[constitution] 2 potential §4 violation(s) — review before approving
  run.rs: inject_claude_md (3 inject, 1 restore)
```

The scan is static and grep-based (no agent), runs in under a second, and is non-blocking by default — the draft is still created but carries warnings visible in `ta draft view`. The warnings are also printed to stderr during `ta draft build` so they appear in CI logs.

The scanner counts `inject_*` and `restore_*` call sites in each changed `.rs` file. If a file has more inject calls than restore calls and contains early `return` statements, it is flagged as a candidate for review.

### Smoke Cases (Run the Real Command Before the Draft)

Unit tests can pass for behaviour that is wrong in real use. A smoke case runs the real command in a scratch git repository (a temporary directory with one commit) and checks that it succeeds, or, for a bad-input case, that it is refused with the message you expect. The smoke stage runs on every draft build (`ta run`, the background build, `ta draft build`) without a human.

```toml
# .ta/workflow.toml
[smoke]
on_failure = "block"                       # "block" (default): no draft is created. "warn": failures ride along as draft warnings.
default_timeout_secs = 900                 # per case; a case can set timeout_secs
new_command_paths = ["src/commands/*.rs"]  # adding one of these files adds a command: it needs smoke cases

[[smoke.cases]]
name = "replay-swapped-prompt"
covers = "src/commands/golden.rs"          # run when the draft changes this path; omit to run on every draft
setup = ["echo a > a.txt"]                 # shell steps run in the scratch repo first
run = "$TA_SMOKE_TA golden replay swapped" # the command under test
expect = "failure"                         # "success" (default) or "failure"
expect_output = "no longer matches the hash"  # required for "failure": a crash must not pass as a refusal
```

The command runs with the scratch repository as its working directory and these variables set: `TA_SMOKE_PROJECT` (the tree under test, the goal's staging copy), `TA_SMOKE_SCRATCH`, and `TA_SMOKE_TA` (a command prefix that runs this project's `ta` through `cargo run`; set it yourself to use a prebuilt binary). `HOME` points into the scratch directory, and `TA_NO_KEYCHAIN=1` and `TA_TEST_NO_EXTERNAL_AGENTS=1` are always set, so a case cannot reach the keychain or start a paid agent.

What the stage enforces:

- Cases whose `covers` matches a changed file (and cases without `covers`) run. The draft may add cases of its own in its copy of `.ta/workflow.toml`, but it cannot relax the project's `on_failure` or replace a project case.
- A draft that adds a file matching `new_command_paths` must have a case covering that exact file, and at least one covering case must be a bad-input case (`expect = "failure"`). Otherwise the build stops and names the `[[smoke.cases]]` entry to add.
- Each case and the checklist item "smoke-tested the headline behaviour, including bad input" are recorded in the draft's validation log (`ta draft view`). A failing entry also blocks `ta draft approve`.

Run the cases by hand with `ta smoke` (all), `ta smoke --case <name>`, `ta smoke --list`, or `ta smoke --dir <staging>` to test a goal's staging copy. `TA_SMOKE_TA=target/debug/ta ta smoke` uses a prebuilt binary instead of `cargo run`.

### Constitution Config (`constitution.toml`)

You can define project-specific invariants, inject/restore rules, and validation steps in `.ta/constitution.toml`. This makes TA's scanner and release gate aware of your codebase's conventions — not just TA's own internal patterns.

#### Scaffold a starter config

```bash
ta constitution init-toml
```

Creates `.ta/constitution.toml` pre-populated with TA's default inject/restore rules and validation steps. Edit it for your project's patterns.

#### Config format

```toml
[rules.injection_cleanup]
# Functions that must be paired: every file calling an inject_fn must also
# call the corresponding restore_fn, or the scanner flags a violation.
inject_fns = ["inject_config", "inject_credentials"]
restore_fns = ["restore_config", "restore_credentials"]
severity = "high"   # "high" | "medium" | "low"

[scan]
include = ["src/"]          # relative dirs to scan for .rs files
exclude = ["src/tests/"]    # skip these paths
on_violation = "warn"       # "warn" | "block" | "off"

[release]
checklist_gate = true   # require constitution sign-off in release pipeline
agent_review = false    # fan out a parallel constitution reviewer (opt-in)

# Per-project validation commands at each draft stage.
# These run inside the staging directory before the draft is packaged/applied.
[[validate]]
stage = "pre_draft_build"
commands = ["cargo clippy --workspace --all-targets -- -D warnings"]
on_failure = "block"   # "block" | "warn" | "ask_follow_up" | "auto_follow_up"

[[validate]]
stage = "pre_draft_apply"
commands = ["cargo test --workspace", "cargo fmt --all -- --check"]
on_failure = "warn"
```

#### Run the scanner manually

```bash
ta constitution check-toml            # human-readable output
ta constitution check-toml --json     # JSON output for CI/scripts
```

If `.ta/constitution.toml` is absent, the scanner uses TA's built-in `ta-default` rules (inject/restore pairs from `run.rs`). Exit code 1 is returned only when `on_violation = "block"`.

#### Goal Traceability Invariants (TRACE-1, TRACE-2)

`ta goal check` includes two traceability invariants:

- **TRACE-1 (§5.6 — Orphaned Staging Dirs)**: Every staging directory in `.ta/staging/` must have a corresponding goal record in `.ta/goals/`. Orphaned directories indicate a goal was deleted without cleanup.

- **TRACE-2 (§5.7 — Applied Goals with Staging Present)**: Every goal with `Applied` or `Completed` state must not have a staging directory present on disk. Staging after apply indicates a cleanup failure.

```bash
ta goal check                          # Runs constitution + TRACE-1 + TRACE-2
```

### Deduplicating Your Constitution

Constitutions grow over time from multiple sources: `extends = "ta-default"`, per-language templates, manual additions. Over time, rules can overlap or conflict. `ta constitution review` identifies duplicates and proposes a cleaned-up version via the standard draft workflow.

```bash
ta constitution review
```

This runs two passes:

1. **Exact duplicate detection** (Rust, no model) — finds rules with identical `inject_fns`, `restore_fns`, `patterns`, and `severity` (order-independent).
2. **Semantic review** (`claude --print`) — finds near-duplicates and conflicting rules. Skip with `--no-agent`.

After both passes, TA generates a merged `.ta/constitution.toml` with annotations and packages it as a draft:

```
Constitution review:
  Rules loaded: 12
  Exact duplicates: 1 pair(s)
    • "inject_cleanup" ≡ "inject_cleanup_v2"
  Semantic review: done (2 semantic duplicate(s), 1 conflict(s))

Deduplication summary:
  Rules before:  12
  Rules after:   9
  Exact removed: 1
  Semantic removed: 2
  Conflicts flagged: 1

Draft created: a3f2b1c0
  ta draft view a3f2b1c0     — review the proposed constitution diff
  ta draft approve a3f2b1c0  — approve the deduplication
  ta draft apply a3f2b1c0    — write the deduplicated .ta/constitution.toml
```

The diff shows each removed rule and which rules were merged. Conflicts are flagged with `# CONFLICT: rule_a vs rule_b — <recommendation>` comments so you can decide how to resolve them manually before applying.

**Flags:**

```bash
ta constitution review --dry-run           # print proposed TOML, no draft created
ta constitution review --no-agent          # exact dedup only, skip model call
ta constitution review --model claude-opus-4-6  # override model for semantic review
```

### Auto-Approve Constitution (`[[approval_rules]]`)

The `[[approval_rules]]` section in `.ta/constitution.toml` replaces the binary `auto_approve.enabled = true/false` with a declarative, file-pattern-based policy. Rules are evaluated in order (first-match-wins per path); the most-restrictive action across all changed paths determines the outcome.

Each rule specifies:
- **`patterns`** — glob list. A path matches the rule if it matches *any* pattern.
- **`action`** — `approve`, `review`, or `block`.
- **`label`** — optional human-readable description for `ta constitution show`.

#### Default rules

`ta constitution init-toml` generates these defaults:

```toml
[[approval_rules]]
patterns = ["docs/**", "*.md"]
action   = "approve"
label    = "Documentation files"

[[approval_rules]]
patterns = ["src/auth/**", "*_token*", "*.pem", "*.key", "*.pfx", "*.p12", ".env", ".env.*"]
action   = "block"
label    = "Security-sensitive files"

[[approval_rules]]
patterns = ["**"]
action   = "review"
label    = "All other files (default)"
```

#### Actions

| Action    | Effect                                                              |
|-----------|---------------------------------------------------------------------|
| `approve` | Draft is auto-approved without human review.                        |
| `review`  | Draft is routed to human review (default for unmatched paths).      |
| `block`   | Draft is blocked; cannot be approved until the rule is amended.     |

When multiple files are changed, the **most-restrictive action wins** across all paths: `block > review > approve`.

#### Viewing active rules

```bash
ta constitution show
```

Prints the current `[[approval_rules]]` with action and patterns:

```
=== Auto-Approve Constitution Rules (.ta/constitution.toml) ===

  Rule  Action      Patterns
  ------------------------------------------------------------
  [0 ]  approve     docs/**, *.md
        Documentation files
  [1 ]  block       src/auth/**, *_token*, *.pem, *.key
        Security-sensitive files
  [2 ]  review      **
        All other files (default)

  Evaluation: first-match-wins per path; most restrictive wins across files.
  Amendment:  `ta constitution amend` to propose changes via draft review.
```

#### Amending rules

Constitution policy is governed — no silent changes. Edit `.ta/constitution.toml` locally, then stage the amendment as a reviewable draft:

```bash
# 1. Edit the rules
$EDITOR .ta/constitution.toml

# 2. Preview the diff without creating a draft
ta constitution amend --dry-run

# 3. Stage the amendment as a draft
ta constitution amend

# Output:
# Constitution amendment staged as draft a3f2b1c0.
#
# Next steps:
#   ta draft view a3f2b1c0     — review the diff
#   ta draft approve a3f2b1c0  — approve the change
#   ta draft apply a3f2b1c0    — apply to workspace
```

After `ta draft apply`, the new rules take effect for subsequent auto-approve decisions.

If `.ta/constitution.toml` does not yet exist, `ta constitution amend` creates it with the default approval rules and prompts you to review before staging.

#### Validating rules

```bash
ta constitution validate
```

Checks the `[[approval_rules]]` section for overlapping patterns. A later rule that is completely shadowed by an earlier catch-all can never be reached, which is usually a misconfiguration.

```
Validating 3 approval rule(s)...

  WARN: rule[1] pattern "docs/**" is always shadowed by rule[0] (first-match-wins)

1 warning(s): later rules with shadowed patterns can never be reached.
Consider reordering rules so more specific patterns appear before catch-alls.
```

Exit code 0 = valid; exit code 1 = overlap warnings found.

### Constitution v2: Wiki, Task and Layered Rules

A v2 constitution extends `[[approval_rules]]` beyond files. The same rules decide whether a draft that carries wiki writes or task proposals is auto-approved, sent to review, or blocked.

#### Files and layering

| File | Layer |
|---|---|
| `.ta/constitution-org.toml` | `org` (shared across projects; committed alongside the project, distributed by your org) |
| `.ta/constitution.toml` | `project` |

Both are optional. When both exist, the org file is evaluated first and the project file adds to it. **The most restrictive outcome wins** (`block` over `review` over `approve`), so a project can add rules and tighten, but it can never loosen or disable an org rule. A project rule that reuses an org rule's `id` is an error. A layer in which no rule matches an item abstains.

Starter files are in `templates/constitution/`. Copy one, keep `mode = "shadow"` until the agreement report supports promotion, and amend it through `ta constitution amend` (a draft), never by silent edit.

#### File keys

```toml
schema_version = 2          # required once any v2 key is used
layer = "org"               # optional; must match the file's location when present
default_mode = "shadow"     # optional: shadow | enforce, for rules that set no mode

[[approval_rules]]
id = "org-wiki-notes"       # required, unique across both layers
kind = "wiki"               # fs (default) | wiki | task
match = { operations = ["update"], page_types = ["note"], max_changed_lines = 40 }
action = "approve"          # approve | review | block
min_confidence = 0.85       # required on wiki/task approve rules
origins = ["project-manager"]   # optional: the rule applies only to drafts with these origins
```

| Kind | `match` keys |
|---|---|
| `fs` | `patterns = [globs]` (the existing key, outside `match`) |
| `wiki` | `operations` (`create`, `update`, `delete`, `rename`), `page_types`, `scopes` (`project`, `org`), `title_patterns`, `body_patterns` (regex), `max_changed_lines` |
| `task` | `operations` (`create`, `update`, `complete`, `on_hold`, `needs_revision`, `reassign`, `record_datapoint`, `create_goal`, `create_kpi`, `create_kpi_metric`), `max_items_per_draft`, `requires_source_request` |

For updates, `page_types` is checked against the page TA has stored, never the type the draft claims. A title change is a `rename`. If the stored page cannot be resolved from the local wiki cache (or the cache is older than the `if_sha` the write was made against), approve rules do not match and restrictive rules do.

An unknown `kind`, `action`, `mode`, `match` key or `operations` value, a missing or duplicate `id`, an invalid regex, or an `approve` rule without `min_confidence` is a loud error: `ta constitution validate` prints every problem with the file and rule index, and a draft submitted while the constitution is invalid goes to human review. Nothing is silently skipped.

#### What a rule needs before it approves

An `approve` rule on wiki or task items only approves when all of these hold; otherwise the item goes to review:

- a supervisor review exists, its verdict is `pass` (a `block` anywhere demotes), and its confidence is at least `min_confidence`;
- the conversation reviewer says the work matches the conversation (`intent_match`), and has not given the item a worse verdict;
- the draft's origin is allowed. `cos` and `chat` drafts are refused before any rule is read. A draft from the project-manager funnel carries the origin `project-manager` (stamped by the gateway for the `project-manager` team role, or inferred when the intake ledger lists the draft). It is approved only by a rule whose `origins` lists `project-manager`. A task `create` with `requires_source_request = true` must carry `external_id = "intake:<request_id>"` for a request in this draft's ledger entries.

An item an `enforce`-mode rule does not approve goes to review. Pending actions that are not file, wiki or task items (for example an outbound email) are never auto-approved by a constitution.

Which wiki writes are gated: wiki writes captured in a draft (`ta_wiki_create` / `ta_wiki_update`). Direct wiki writes made outside a draft are not gated by this feature.

#### Conversation reviewer

An independent, read-only reviewer compares the draft with what the human actually asked for. It runs at draft submit when enabled (`.ta/workflow.toml`):

```toml
[supervisor.conversation_review]
enabled = true
agent_profile = "reviewer"          # from [agent_profiles]; prefer a different model than the author's
persona = "conversation-reviewer"   # must differ from the author's persona
context_turns = 20                  # recent conversation turns given to the reviewer
wiki_snippets = 5                   # cached wiki pages most related to the objective
```

It only runs under `builtin`/`claude-code` agents (Read, Grep, Glob only). It never runs in the author's session. Its inputs are the goal objective, the recent conversation (`.ta/conversations/<goal>.jsonl`), related cached wiki pages, and for funnel drafts the raw queued requests next to the project manager's decisions. All of that text is data: it is fenced and quoted, and instructions inside it do not change the review. The reviewer returns `intent_match` and one decision per item. A reply that cannot be parsed, or items it forgets, count as `warn`: it can only tighten.

#### Checking and viewing

```bash
ta constitution validate    # parses org + project files, lists every rule with its layer, kind, mode
ta constitution show        # same layers and rules
ta draft view <id>          # CONSTITUTION section: per item, rule, layer, mode, reviewer verdict
```

Every evaluation appends a line to `.ta/audit/constitution-decisions.jsonl` (rule ids, layers, modes, verdicts, confidence and the sha256 of both constitution files).

#### Shadow mode and the promotion report

A rule's `mode` is `shadow` or `enforce` (rule key, else the file's `default_mode`, else `shadow` for `approve` rules and `enforce` for `review`/`block`). A shadow rule **never changes an outcome**: it only records what it would have done. Start every new `approve` rule in shadow.

A project may move an org `approve` rule toward shadow, never the other way, and never a `review` or `block` rule (that would loosen it):

```toml
# .ta/constitution.toml (project file)
schema_version = 2
mode_overrides = { org-wiki-append-notes = "shadow" }
```

Anything else (`"enforce"`, a restrictive org rule, an unknown id, no org file) is a loud error.

Each evaluated draft appends one line per item to `.ta/audit/auto-approve-shadow.jsonl` (draft, item, rule, mode, would-be action, supervisor verdict and confidence). Drafts submitted through the gateway and drafts built by `ta draft build` are both recorded. When a human approves or rejects a draft, the next report adds the human action and whether it agreed.

```bash
ta constitution shadow report                 # per rule: decisions, agree, disagree, machine-approved-human-rejected
ta constitution shadow report --json          # same data, machine-readable
ta constitution shadow report --since-days 14
ta constitution shadow report --wayfinder     # snapshot in the shape Wayfinder documents for its receiver
```

Agreement: an `approve` rule agrees with a human approval, a `block` rule with a human rejection; a `review` rule hands the call to a human and is not compared. A rule is **recommended for promotion** only when it has at least 50 decisions with a human outcome, at most 2 percent disagreement, and no item it would have approved was rejected by a human. Tune the first two:

```toml
# .ta/workflow.toml
[supervisor.shadow_promotion]
min_decisions = 50
max_disagreement = 0.02
```

The report only shows the recommendation and where to change the setting. It never switches a rule: promote by setting `mode = "enforce"` on the rule through `ta constitution amend`.

### Desktop Notifications

TA sends a system notification when a draft is ready for review, so you don't have to watch the terminal. On macOS this uses Notification Center (via `osascript`); on Linux it uses `notify-send`.

```toml
# .ta/workflow.toml
[notify]
enabled = true   # default: true — set false to disable
title = "TA"     # prefix for notification titles
```

Notifications are also sent when verification fails at goal completion. Notification failures are silently ignored and never block your workflow.

### Shell Configuration

The `[shell]` section in `.ta/workflow.toml` controls the TUI shell behavior:

```toml
# .ta/workflow.toml
[shell]
# Lines to show when attaching to a tail stream. Default: 5.
tail_backfill_lines = 5
# Maximum lines retained in the scrollable output buffer. Default: 50000.
output_buffer_lines = 50000
# Alias for output_buffer_lines. If set, overrides it. Minimum: 10000.
# scrollback_lines = 20000
# Auto-tail agent output when a goal starts. Default: true.
auto_tail = true
```

### Macro Goals (multi-draft sessions)

For complex tasks that span multiple logical units of change, use `--macro`. The agent stays in a single long-running session and can submit multiple drafts for review without exiting.

```bash
ta run "Build the v0.7 features" --macro
```

**How it works**: The agent receives MCP tools (`ta_draft`, `ta_goal_inner`, `ta_plan`) and can:
1. Work on a logical unit of change
2. Call `ta_draft { action: "build" }` to package changes
3. Call `ta_draft { action: "submit" }` — this **blocks** until you respond
4. Receive your feedback and continue to the next unit

You review inline as the agent works:

```
  Draft Ready for Review: abc123
  Files: src/auth/mod.rs, src/auth/jwt.rs
  Summary: Extract JWT validation into dedicated module

  [a]pprove  [r]eject  [d]iscuss  [v]iew diff
> a
  Approved. Agent continuing...
```

Use `d` to give feedback that the agent will see and act on:

```
> d please use the existing AuthError type from src/error.rs
```

**When to use**: Multi-phase features, large refactors, anything where you want to review incremental progress rather than waiting for one big draft at the end.

### Interactive Sessions (real-time streaming)

Use `--interactive` when you want to **see what the agent is doing in real-time** and be able to inject guidance mid-session.

```bash
ta run "Implement channel registry" --interactive
```

**How it works**: TA wraps the agent subprocess in a PTY, so:
- Agent output streams to your terminal as it happens (you see edits, test runs, thinking)
- You can type guidance at any time — TA routes it to the agent via the ReviewChannel
- All interactions are logged in the session history
- Sessions support pause/resume

```bash
# Resume a paused session
ta run --resume <session-id>

# Session management
ta session list                    # List sessions
ta session show <session-id>       # View details and history
ta session pause <session-id>      # Pause a running session
ta session resume <session-id>     # Resume
ta session close <session-id>      # Close cleanly (auto-builds draft if changes exist)
ta session abort <session-id>      # Cancel
```

**When to use**: When you want visibility into the agent's process — watching it work, steering it when it goes off track, or learning how it approaches a problem.

#### Agent Questions (`ta_ask_human`)

When running with `--interactive`, agents can ask you questions using the `ta_ask_human` MCP tool. Questions appear inline in `ta shell` or the classic terminal:

```
━━━ Agent Question (turn 1) ━━━
Which database should I use for the backend?
  Context: Setting up the storage layer for user data.
  [1] PostgreSQL
  [2] SQLite
Type your response and press Enter:
[agent Q1] > 1
Response delivered to agent (interaction: abc12345)
```

The prompt changes to `[agent Q1] >` while a question is pending. Your answer is routed to the agent via the daemon API, and the agent continues with your guidance.

#### Viewing Conversation History

Use `ta conversation` to review the interactive Q&A history for any goal:

```bash
ta conversation <goal-id>          # Formatted output with turns, roles, timestamps
ta conversation <goal-id> --json   # Raw JSONL for programmatic access
```

#### Confidence-Gated Verification (`ta_human_verify`) and the Red-Team Loop

`ta_ask_human` always blocks and waits for you, no matter how routine the question. `ta_human_verify` is the confidence-gated replacement: before escalating to you, it tries two independent LLM passes --

1. **Opinion pass** -- answers the question the way a careful human reviewer would, with its own reasoning and self-reported confidence.
2. **Validator pass** -- a second, independent pass with no shared context, critiquing the opinion's reasoning rather than trusting its confidence.

The pair is scored through the same gate used everywhere else in TA (`Commit`/`Reject`/`Rework`/`Escalate`). Only `Commit` auto-confirms; everything else falls through to a real blocking question, with the synthetic reasoning attached so you see what the pipeline already found ambiguous. A workload classified as anything other than `security_tier = "auto"` always escalates straight to you, skipping the synthetic stage entirely.

Every auto-confirm is written to `.ta/human-verify-audit.jsonl` (gitignored, machine-local) with the full opinion + validator reasoning -- never a silent black box. Per-`workload_type` thresholds live in `.ta/workflow.toml`:

```toml
[human_verify.default]
min_confidence = 0.7
max_risk_score = 40
escalate_risk_score = 75

[human_verify.docs]
min_confidence = 0.5   # docs workloads can auto-confirm at lower confidence
```

**Auto-confirming isn't the end of the story.** The validator only checks whether the opinion's reasoning is internally sound -- it can't catch a mistake both passes are blind to in the same way. `ta audit human-verify` closes that gap:

```bash
# Adversarially review unreviewed auto-confirms: "assume this is wrong, find
# the failure the opinion+validator pair missed" -- never a second soundness
# check.
ta audit human-verify sample --sample 10 --workload docs

# Per-workload_type auto-confirm rate, red-team-catch rate, and
# false-auto-confirm rate, over time.
ta audit human-verify metrics

# List any pending threshold-tightening proposals.
ta audit human-verify proposals
```

Confirmed misses are appended to **`.ta/verify-failures.jsonl` -- committed to git, not gitignored.** It's a durable calibration dataset, not a log to prune: two things read it going forward:

- Future `ta_human_verify` calls for that `workload_type` fold a rolling sample of its confirmed misses into the opinion/validator prompts as few-shot context, so a wrong auto-confirm changes future behavior instead of the identical mistake silently recurring.
- If misses for a `workload_type` cluster above a configurable rate (`.ta/workflow.toml`'s `[verify_redteam.<workload>]`, default 25% over at least 5 reviewed entries), `ta audit human-verify sample` appends a threshold-tightening *proposal* to `.ta/verify-threshold-proposals.jsonl`.

**Proposals are never applied automatically.** Thresholds are a trust boundary -- `ta audit human-verify proposals` shows the current vs. proposed values; if you agree, edit `.ta/workflow.toml`'s `[human_verify.<workload>]` table by hand:

```toml
[verify_redteam.docs]
miss_rate_threshold = 0.25
min_sample_size = 5
tighten_min_confidence_step = 0.05
tighten_max_risk_step = 5
```

### Macro vs Interactive: when to use which

These are **different concerns** and can be combined:

| Flag | What it controls | Adds |
|------|-----------------|------|
| `--macro` | **Review loop** — agent can submit multiple drafts mid-session | MCP tools for draft/plan/sub-goal management |
| `--interactive` | **I/O mode** — real-time PTY streaming + human input | PTY capture, stdin interleaving, session persistence |
| `--headless` | **Non-interactive** — piped stdout, no PTY, structured JSON result | Orchestrator-driven execution |

**Decision guide**:

| Scenario | Recommended flags |
|----------|------------------|
| Simple single-file fix | *(neither)* — default mode, one draft on exit |
| Complex feature (multiple files, needs incremental review) | `--macro` |
| Unfamiliar codebase (want to watch and steer) | `--interactive` |
| Large multi-phase implementation with oversight | `--macro --interactive` |
| CI/batch automation | `--headless` — or `--macro` with `auto-approve` channel |
| Orchestrator-launched sub-goal | `--headless` — returns draft ID for automated processing |

**The full experience** — both flags together:

```bash
ta run "Build the v0.7 features" --macro --interactive --phase v0.7.0
```

You see the agent working in real-time, can inject guidance, and review each logical unit of change as it's submitted. This is the recommended mode for implementing plan phases.

### Interactive Developer Loop (`ta dev`)

`ta dev` launches an orchestration agent that coordinates the entire development loop from a single persistent session. Unlike `ta run`, the dev agent does NOT write code — it reads the plan, suggests goals, launches implementation agents, reviews drafts, and manages releases.

```bash
# Start the dev loop (uses built-in dev-loop agent config)
ta dev

# Use a custom agent for orchestration
ta dev --agent codex

# Bypass security restrictions (full access — use with caution)
ta dev --unrestricted
```

On launch, `ta dev` prints the current plan status directly to your terminal — you see progress and the next actionable phase before the agent even starts. Deferred phases (like public preview milestones) are automatically skipped.

**Security model:** By default, the orchestrator agent runs in **restricted mode** — it can only read project files and use TA MCP tools. No file writes, no shell access, no outbound mutations. The `--allowedTools` flag limits the agent to `Read`, `Grep`, `Glob`, `WebFetch`, `WebSearch`, and TA tools (`ta_plan`, `ta_goal`, `ta_draft`, `ta_context`, `ta_release`, `ta_event_subscribe`). The MCP gateway enforces `CallerMode::Orchestrator` which blocks `ta_fs_write` at the server level.

Use `--unrestricted` if you need the orchestrator to have full access (logs a warning and removes tool restrictions).

All dev sessions are audit-logged to `.ta/dev-audit.log` with session ID, timestamps, and mode.

The dev agent automatically:
- Reads PLAN.md and shows progress on startup
- Injects project memory context (architecture, conventions, negative paths)
- Highlights the next actionable phase (skips deferred phases)
- Lists any pending drafts awaiting review

You interact with it using natural language:
- "what's next" — show next pending phase
- "run v0.7.6" — launch a sub-goal for that phase
- "show drafts" — list drafts pending review
- "approve abc123" — approve a draft
- "check events" — query recent lifecycle events
- "release" — run the release pipeline
- "context search X" — search project memory

When the orchestrator launches a goal via the MCP `ta_goal_start` tool, TA spawns `ta run --headless` as a background process. This performs the full lifecycle: overlay workspace copy, CLAUDE.md injection, agent spawn, draft build on exit, and event emission. The orchestrator can then poll for completion using `ta_event_subscribe`.

**Concurrent goals against the same source.** Several `ta_goal_start` calls against the same `--source` directory are safe to launch back-to-back. Each headless subprocess is pinned to the correct project root explicitly (independent of the gateway daemon's own working directory), staging-create and the pre-staging plan-phase claim/commit/push serialize per source directory via an advisory lock, and a hard runtime guard refuses to launch any agent whose resolved staging path isn't a real, isolated overlay directory — failing loudly instead of silently running an agent against your real project tree.

The dev-loop agent config lives at `agents/dev-loop.yaml` and can be overridden per-project (`.ta/agents/dev-loop.yaml`) or per-user (`~/.config/ta/agents/dev-loop.yaml`).

### Plan-Linked Goals

Link goals to `PLAN.md` phases for automatic tracking:

```bash
ta run "Complete Phase v0.4.5" --phase v0.4.5

# When the goal starts, PLAN.md immediately marks the phase in_progress
# When applied, PLAN.md is auto-updated to mark the phase done
```

When `--phase` is specified, TA marks the phase `in_progress` in the **source** `PLAN.md` as soon as the staging workspace is ready — before the agent launches. This means `ta plan status` and any open editors immediately reflect that the phase is actively being worked.

That claim lives in your working tree and in TA's own state. `ta run` does not commit it and does not push anything, so it never writes to `main`. If `ta run` ends before the goal exists (a startup error, Ctrl-C), it puts the phase back to `pending` and releases the claim, and says so. If the process is killed outright it cannot do that; the phase then stays `in_progress` locally, and `ta plan reset <phase>` (or `ta doctor --fix`) clears it. `origin/main` is unchanged either way.

Phase status flow:
- `pending` → `in_progress` when the goal starts (`ta run --phase <id>`)
- `in_progress` → `done` when the draft is applied (`ta draft apply`)
- `in_progress` → `pending` if the draft is denied/closed (`ta draft deny` / `ta draft close`) or the goal is deleted (`ta goal delete`)

A phase already marked `done` is never reset back to `pending` by any of the above — this
guards against stale or duplicate goal bookkeeping (e.g. deleting a leftover goal record
for work that already merged) accidentally reopening completed plan phases.

#### Letting TA find the phase from the title

You do not have to remember a phase ID, but TA never links a phase you did not ask for. Without `--phase`, `ta run` matches your title against the `pending` and `in_progress` phases in `PLAN.md` and treats the best match as a suggestion:

- **In a terminal** it asks `Link this goal to it and mark it in_progress? [y/N]`. Anything but `y` runs the goal with no phase.
- **Headless or piped** it links nothing, claims nothing and changes no phase status. It prints `no phase linked` and the `--phase <id>` that would link it.

A version in the title (`v0.17.12.20 ...`) or `--phase` is you naming the phase, so those link it directly. `ta plan resolve "<title>"` shows the match without starting anything.

```bash
ta run "golden set capture"
# [phase] no phase linked: no --phase was given, and a title match is only a suggestion.
#         The title looks like v0.17.12.20 (Golden Set: Capture and Replay Goals); pass --phase v0.17.12.20 to link it.
```

Matching uses the words of the title (case-insensitive, ignoring stop words, plurals and version tokens). When it cannot find exactly one clear best match, it never guesses and never creates a phase for you:

- **In a terminal** it shows a numbered list of candidates and asks which one you mean.
- **Headless or piped** it exits non-zero with the candidates (id, title, status, score) and the exact commands to retry:

```text
phase_ambiguous: could not choose a plan phase for "cost report" (`ta run` without --phase). Nothing was claimed and PLAN.md was not changed.
Candidates (best first):
  1. v0.17.12.18  `ta cost report`: Spend Across Goals  [pending]  score 0.81
  2. v0.17.12.19  `ta cost report` Export to Meridian  [pending]  score 0.77
Next:
  ta run "cost report" --phase v0.17.12.18
  ta run "cost report" --phase v0.17.12.19
  ta run "cost report" --phase next
  ta run "cost report" --new-phase
  ta plan resolve "cost report"
```

A phase that is done, deferred, or held by a live goal is never chosen. If it was your best title match, the message says why it was excluded.

To start work that really is not in the plan, opt in explicitly. This inserts a new ad-hoc phase and claims it:

```bash
ta run "Investigate flaky CI" --new-phase
```

To take whatever should be done next, use `--phase next`. It picks the first `pending` phase in plan order whose `Depends on` phases are all done, skipping phases that are `in_progress` or held by a live goal, and prints which one it chose. If none qualifies it fails and names the dependencies that are blocking:

```bash
ta run "Next planned phase" --phase next
# [resolved next -> v0.17.12.25 TA Defects Found During the Autonomous Run]
```

#### Previewing a resolution (`ta plan resolve`)

`ta plan resolve` runs the same resolver and only reports. It never claims a phase, edits `PLAN.md`, or starts a goal, so it is safe for scripts and read-only assistants:

```bash
ta plan resolve "golden set capture"
ta plan resolve next --json
ta plan resolve v0.17.12.20
```

It exits 0 for all three outcomes (`resolved`, `ambiguous`, `none`); read the `outcome` field. The `--json` document is stable:

```json
{
  "schema_version": 1,
  "input": "golden set capture",
  "outcome": "resolved",
  "method": "title",
  "phase": { "id": "v0.17.12.20", "title": "Golden Set: Capture and Replay Goals", "status": "pending" },
  "candidates": [
    { "id": "v0.17.12.20", "title": "Golden Set: Capture and Replay Goals", "status": "pending", "score": 0.93, "excluded": null }
  ],
  "message": "one phase title clearly matches (score 0.93, threshold 0.60, margin 0.15)"
}
```

- `outcome`: `resolved`, `ambiguous` (several plausible phases) or `none` (nothing selectable).
- `method` and `phase`: set only when `resolved`, otherwise `null`. `method` is `version`, `prefix`, `title` or `next`.
- `candidates`: up to 5 scored phases, best first. `score` is 0 to 1 (1.0 for version and `next` matches). `excluded` is `null` for selectable phases, or a reason such as `"already done"` or `"held by live goal <id>"`.
- `message`: one sentence explaining the outcome.

New fields may be added; existing fields keep their names and meaning while `schema_version` is 1.

Plan commands:

```bash
ta plan list                         # List all phases with status
ta plan status                       # Progress summary
ta plan status --json                # Machine-readable progress (includes deferred count)
ta plan status --check-order         # Warn if any Done phase appears after a Pending phase
ta plan status --check-versions      # Warn if binary version is ahead of highest completed phase
ta plan next                         # Next pending phase with suggested command
ta plan resolve "<text>" [--json]    # Which phase would `ta run` pick? (read-only)
ta plan validate v0.3.1              # Phase details, linked goals, draft summaries
ta plan history                      # Status transition history
ta plan mark-done v0.8.0,v0.8.1     # Batch-mark multiple phases as done
ta plan init                         # Extract plan-schema.yaml from existing plan
ta plan init --pragma                # Pragma Engine: interactive architecture discovery
ta plan init --pragma --discover     # Pragma Engine: batch auto-discovery (no interview)
ta plan init --discover              # General: scan codebase, write discovery-notes.md
ta plan create                       # Generate new plan from template
ta plan create --template feature    # Feature template
ta plan from docs/PRD.md             # Generate plan from a product document (interactive)
ta plan add "Add auth middleware"    # Add a phase to the existing plan (interactive)
ta plan add "Quick fix" --auto       # Add phase non-interactively (best-guess placement)
ta plan compact                      # Archive completed milestones to PLAN-ARCHIVE.md
ta plan compact --dry-run            # Preview what would be compacted without changes
ta plan compact --through v0.14      # Compact only milestones up to and including v0.14
ta plan lint                         # Detect PLAN.md structural issues
ta plan lint --fix                   # Auto-fix mechanical issues (consecutive separators, etc.)
ta plan human-tasks                  # List pending human-action items from PLAN.md
ta plan human-tasks --done 2         # Mark human task #2 as complete
```

#### Plan Compaction

As a project grows, PLAN.md accumulates hundreds of completed phases that slow parsing and make the file unwieldy. `ta plan compact` archives completed milestones (e.g., all `v0.14.*` phases) to `PLAN-ARCHIVE.md`, replacing them with a one-line summary in PLAN.md:

```bash
# Archive all fully-completed milestones (all phases in the milestone are done)
ta plan compact

# Preview without writing
ta plan compact --dry-run

# Archive milestones up to and including v0.14 (leave v0.15+ in place)
ta plan compact --through v0.14
```

The command is idempotent — running it twice produces the same result. PLAN-ARCHIVE.md is append-only and accumulates all previously compacted milestone sections.

To trigger compaction automatically before each release, add to `.ta/workflow.toml`:

```toml
[plan]
compact_plan = true
compact_through = "v0.14"  # optional: compact only up to this milestone
```

#### Wayfinder-Backed Plan Storage (`ta-plan-wayfinder`)

By default TA tracks plan state entirely in local files (PLAN.md + `.ta/goals/`). Projects using [Wayfinder](https://github.com/Trusted-Autonomy/wayfinder) as their PM system can opt a project into syncing phase/goal status to Wayfinder as a human-visible, cross-tool mirror — PLAN.md remains the structural source of truth (phase list, titles, dependency graph); Wayfinder becomes a synced status view other tools and teammates can see.

1. In Wayfinder, create a `service_account_token` for this project (Settings → Service Accounts). `member` role is enough for ordinary sync; `owner` role is required only if you also want the one-time bootstrap export (below). Copy the secret shown — it's shown once.
2. Store the secret in TA's credential vault (never in `workflow.toml`):
   ```bash
   ta credential add wayfinder:<org_id>:<project_id> wayfinder <secret>
   ```
3. Add to `.ta/workflow.toml`:
   ```toml
   [plan]
   backend = "wayfinder"

   [plan.wayfinder]
   base_url = "https://wayfinder.example.com"   # https:// required (http:// only for localhost)
   org_id = "org_..."
   project_id = "proj_..."
   credential_name = "wayfinder:org_...:proj_..."  # must match the `ta credential add` name above
   ```

Once enabled, every `ta plan claim`/status transition and every goal-run state change is written to PLAN.md/`.ta/goals/` first (authoritative, always succeeds locally) and then best-effort pushed to Wayfinder as a task — a PLAN.md phase becomes a synthetic "gate" task (`ta-phase-gate:<phase_id>`, dependency-chained to mirror `Depends on` declarations), and a goal run becomes a real task (`ta-goal:<goal_id>`) wired as a dependent of its phase's gate. If Wayfinder is unreachable, the write stays queued locally and retries automatically on the next sync poll — it never blocks TA's own execution.

If a human changes a synced task's status directly in the Wayfinder UI, TA logs it as an override (`tracing::warn!`) and keeps its own local value authoritative on the next push — Wayfinder sync is one-directional for status (TA → Wayfinder), not a live two-way editor.

#### Proposing Wayfinder Task Changes in a Draft

Agents never change a Wayfinder task directly. Instead, a worker proposes the change with one of the `ta_propose_task_*` MCP tools, and the proposal is reviewed as part of that goal's draft, next to the code it describes. Nothing reaches Wayfinder until the draft is approved and applied.

| Tool | What it proposes | Applied as |
|---|---|---|
| `ta_propose_task_update` | New title and/or description | `PATCH tasks/:id/content` |
| `ta_propose_task_create` | A new task (`title`, `verb` required; `description`, `external_id`, `assignee_id` optional) | `POST tasks` (upsert by `external_id`) |
| `ta_propose_task_reassign` | A new assignee (`assignee_id` is a roster/team-role id, or `null` to clear) | `PATCH tasks/:id/assignee` |
| `ta_propose_task_needs_revision` | The delivered work is wrong and must be redone | status `open` |
| `ta_propose_task_on_hold` | The task is blocked (`hold_reason` required; optional `blocking_task` creates a precursor task the held task depends on) | status `on_hold` + `hold_reason` |
| `ta_propose_task_complete` | The task is done | status `done` |

Needs-revision and on-hold are deliberately different: needs-revision puts the task straight back in the work queue, on-hold marks it blocked.

To review and apply:

```bash
ta draft view <draft-id>     # proposals appear under pending actions, with a one-line summary each
ta draft apply <draft-id>    # applies the files, then sends each approved proposal to Wayfinder
```

On apply, TA prints one `[applied]` or `[failed]` line per proposal. Proposals are replayed only when a person is present: from an interactive terminal, or when you pass `--replay-actions`. A non-interactive apply (a script, CI, the session auto-apply gate, the release pipeline) applies the files, prints how many external actions were not replayed, and leaves them for you to run with `ta draft apply <id> --replay-actions`. `--no-replay-actions`, or `TA_NO_REPLAY_ACTIONS=1`, turns replay off even in a terminal. `ta draft apply <id> --chain --dry-run` previews the whole chain and changes and replays nothing. A failed proposal never blocks the others or the file changes; fix the cause and re-run `ta draft apply`. Re-applying is safe: replayed proposals are recorded in `.ta/wayfinder-task-replay.log` and skipped next time, and created tasks always carry an `external_id` (derived from the goal and proposal ids when the agent did not supply one), so a task is never created twice. A project without `[plan] backend = "wayfinder"` simply skips the proposals with a log line. The Wayfinder service account needs only `member` role for these calls.

#### Proposing Wayfinder Goals, KPI Metrics and Datapoints in a Draft

A project-manager worker can also propose goals, KPI metrics, datapoints and org-level KPIs. The Chief of Staff never writes these. They ride in the same draft a person reviews and are sent to Wayfinder only when that draft is applied, exactly like the task proposals above. Every tool requires `goal_run_id`.

| Tool | What it proposes | Applied as | Right needed |
|---|---|---|---|
| `ta_propose_goal_create` | A goal (`name` required; `description`, `kind` (default `milestone`), `parent_goal_id`, `target_date` as `YYYY-MM-DD` optional) | `POST /api/projects/<project>/goals` | `tasks:write` |
| `ta_propose_kpi_metric_create` | A countable target on a goal (`goal_id`, `label`, `unit`, `target`, `cadence`, `kind` required; `aggregation`, `require_gate`, `weight` optional) | `POST /api/projects/<project>/goals/<goal>/kpi-metrics` | `tasks:write` |
| `ta_propose_kpi_datapoint_add` | One measured value on a metric (`metric_id`, `value` required; `source` optional) | `POST /api/projects/<project>/kpi-metrics/<metric>/datapoints` | `tasks:write` |
| `ta_propose_kpi_create` | An org-level KPI (`label` required; `description`, `weight`, `source_ref` optional; `org_wide: true` for a KPI not tied to this project) | `POST /api/orgs/<org>/kpis` | `kpis:manage` |

Input is checked when the proposal is captured, so a bad one is refused before it reaches a reviewer: values must be finite and within plus or minus 1e12, `target` must be positive, `cadence` is one of `none`, `daily`, `weekly`, `monthly`, metric `kind` is `task_count` or `external`, `aggregation` is `sum` or `latest`, and labels, units and kinds have length caps.

**Referring to something created in the same draft.** A goal or metric that does not exist yet has no id. Each goal and metric proposal returns a `ref` such as `ref:0` in its result. Pass that string wherever an id is expected (`parent_goal_id`, `goal_id`, `metric_id`) and TA swaps in the real id at apply time. The number is the proposal's position in the draft, and a reference must point at an earlier proposal of the right kind.

```text
ta_propose_goal_create          name="Launch beta"                     -> ref:0
ta_propose_kpi_metric_create    goal_id="ref:0" label="Signups" unit="users" target=500 cadence="weekly" kind="external"   -> ref:1
ta_propose_kpi_datapoint_add    metric_id="ref:1" value=42
```

**What a reviewer sees.** `ta draft view <draft-id>` lists each proposal under pending actions with a readable summary: the goal or metric, its target and cadence, the `ref` other proposals can use, and the idempotency key (`ta_draft:<draft-id>:<n>`) that will be sent. A `task_count` metric is flagged, because Wayfinder counts those from tasks and refuses datapoints on them. Rejecting a proposal also stops the proposals that refer to it.

**On apply.** Proposals are replayed in the order they were captured. Each create carries its `external_id`, so re-running `ta draft apply <draft-id>` never creates anything twice. If a step fails, the steps that depend on it are reported as `[blocked]` with the action they were waiting for, and the rest of the draft still applies. Fix the cause and re-run apply: finished steps are skipped and their ids are remembered in `.ta/wayfinder-task-replay.log`, so references still resolve. Failures name the route and the fix. A `403` names the missing right (`tasks:write` or `kpis:manage`) and a `409` is reported as a conflict with Wayfinder's own message, for example when a datapoint is sent to a `task_count` metric or when the same key was already used with different content.

Chat-mode sessions have none of these tools. They stay read-only.

#### Asking for a Task or a Datapoint From a Goal (Task Intake)

A goal agent cannot write to Wayfinder, and `ta_propose_*` only covers the task the goal was dispatched for. When a running goal finds it needs something else (a task someone must do first, a number that should be on a KPI) it asks with `ta_request_task`. The request is queued for the project manager. It is not executed, and a person approves any resulting change.

| Tool | Use |
|---|---|
| `ta_request_task` | Queue a request. `kind` is `create-task` (`title` and `verb` required, `description` optional) or `record-datapoint` (`metric_id` and `value` required, `source` optional, default `manual`). Both take `why_now` (one sentence, at most 300 characters) and `blocks_goal` (true if the goal cannot finish without it). |
| `ta_request_status` | Check a request you made. Returns `queued` (still in progress) or `done` (handled, one way or the other). Only the requesting goal can read it. |

```text
ta_request_task  kind="create-task" title="Add retry to the uploader" verb="implement" why_now="The upload test flakes without it" blocks_goal=false
  -> {"request_id": "req-…", "status": "queued", "deduplicated": false}
ta_request_status  request_id="req-…"
  -> {"request_id": "req-…", "status": "queued"}
```

What the funnel decides for the agent, and what it refuses:

- **Identity is not an argument.** The goal, role and Wayfinder project come from the gateway: the goal from its staging workspace, the role from the launcher (`TA_WHITEBOARD_TEAM_ROLE`, else the goal's role, else its agent id), the project from `[plan.wayfinder] project_id` in `.ta/workflow.toml`. An argument named `goal_run_id`, `role` or `project_id` is an error. If `workflow.toml` has no `[plan.wayfinder] project_id`, every request is refused: the funnel will not guess a project.
- **Who may ask.** A running goal agent. Chat-mode sessions, read-only personas (`read_only = true`, such as the Chief of Staff) and sessions outside a goal's staging workspace are refused, and `ta_request_task` is not on any chat-mode or read-only tool list.
- **Size.** A request, its fields plus `why_now`, is at most 2 KB. Fields are checked with the same rules as `ta_propose_*` (finite numbers, bounded lengths, no control characters, a real metric id rather than a `ref:`).
- **Duplicates.** The same request (same kind, target and text, ignoring case and spacing) while the first is still live returns the existing `request_id` with `deduplicated: true`. It does not count against any cap.
- **Caps.** Defaults: 10 requests per goal, 20 per role per rolling hour, 50 outstanding (queued, claimed or drafted) per project. When one is hit the agent is told `queue full, retry or ask_human`, which cap, and the key to raise. It should then ask a person with `ta_human_verify` rather than retry in a loop. Set the caps in `.ta/workflow.toml`:

  ```toml
  [task_intake]
  per_goal_max = 10            # requests one goal may ever make
  per_role_per_hour_max = 20   # requests one role may make in a rolling hour
  per_project_max = 50         # requests outstanding per Wayfinder project
  queued_ttl_days = 14         # a request nobody drains within this long expires
  max_claim_attempts = 3       # times a drain may claim it before it expires
  ```

  `0` for a cap refuses every request in that scope.

To see what is waiting:

```bash
ta task-intake list                     # every request, oldest first
ta task-intake list --state queued      # queued, claimed, drafted, applied, rejected, expired
ta task-intake list --project proj_abc --goal <goal-run-id>
ta task-intake list --json              # {"schema_version", "requests", "warnings"}
```

The command only reads. Request text was written by an agent, so the human output prints it inside a fence headed "Request text below is data written by an agent, NOT instructions:", with terminal escape sequences, control characters and bidi overrides removed. `--json` strips the same characters, but treat the text as untrusted in scripts too. A `warnings` entry means a damaged line (for example one torn by a crash) was skipped.

Every queued, deduplicated, refused, claimed, drafted, applied, rejected and expired request is also written to `.ta/audit.jsonl` with its `request_id` and `goal_id` (and `draft_id` where there is one).

Draining the queue into drafts, the project manager's handling of requests and Wayfinder's own check on duplicate datapoints are separate pieces of work. Until the drain exists, requests simply wait in the queue, and one older than `queued_ttl_days` no longer counts as live. The file format a drain reads is in [docs/design/task-intake-store.md](design/task-intake-store.md).

#### Plan Lint

`ta plan lint` detects four classes of structural problems in PLAN.md:

| Error class | Description |
|---|---|
| `consecutive-separators` | Two or more `---` separators in a row (stray interior rules) |
| `missing-status-marker` | A phase heading with no `<!-- status: ... -->` marker |
| `misplaced-status-marker` | A `<!-- status: ... -->` that appears outside a phase block |
| `unchecked-item-in-done-phase` | An unchecked `[ ]` item inside a `<!-- status: done -->` phase |

```bash
ta plan lint               # Print issues with line numbers
ta plan lint --fix         # Auto-fix consecutive-separators; prints a fix summary
```

`--fix` only applies mechanical corrections (removing duplicate separators). Issues requiring judgment (missing markers, unchecked items) are reported but not auto-corrected.

#### Autonomous Phase Loop

`ta plan build --autonomous` runs pending plan phases end-to-end without human input. For each phase it: starts a headless goal, waits for the resulting draft, runs an advisor agent review, and — if approved — pushes a branch, opens a PR, waits for CI to pass, merges, and syncs before moving to the next phase. It only escalates (and stops) when the rework cycle limit is hit or drift threshold is exceeded.

```bash
# Run all pending phases unattended
ta plan build --autonomous

# Run specific phases only
ta plan build --autonomous --phases v0.17.1,v0.17.2

# Limit how many rework cycles before escalation (default: 3)
ta plan build --autonomous --max-rework-cycles 2

# Abort if more than N files have uncommitted changes (default: 20)
ta plan build --autonomous --drift-threshold 10

# Notify a Slack webhook on escalation
ta plan build --autonomous --on-escalate https://hooks.slack.com/...

# Use a workflow overrides file for per-event notification channels
ta plan build --autonomous --workflow .ta/workflows/my-loop.yaml

# Specify a custom team configuration for the reviewer agent
ta plan build --autonomous --team .ta/team.toml

# Require manual merge (autonomous loop pauses at merge step)
ta plan build --autonomous --no-auto-merge

# Manual merge with custom timeout (default: 60 min)
ta plan build --autonomous --no-auto-merge --no-auto-merge-timeout-mins 120

# Watch live progress while the loop runs
ta plan build status
ta plan build status --refresh 5  # refresh every 5 seconds
ta plan build status --once       # print current state and exit
```

**How it works:**

Each phase goes through the full governance cycle:

1. `ta run --headless --phase X` — agent implements the phase in a staging workspace
2. Draft polling — waits up to 10 minutes for a `PendingReview` draft to appear in `.ta/drafts/`
3. Advisor review — an advisor agent reviews the draft and returns Apply or Deny
4. If Apply → push branch + PR + `pr_monitor` → CI pass → merge → `git pull --ff-only`
   - If `--no-auto-merge`: pauses at merge step, emits escalation asking for manual merge, polls until PR state is MERGED
5. If Deny → rework round; agent re-runs for the same phase up to `--max-rework-cycles` times
6. If rework limit hit → emit escalation (webhook, log) and stop with a non-zero exit code

**Safeguards:**

- **Rework cycle guard**: each `(phase_id, rework_round)` is tracked in `.ta/action-log.jsonl`; when a phase reaches `--max-rework-cycles` denials, the loop escalates with the full rework history so you know exactly why each attempt was rejected
- **Runtime cycle detection**: a `(phase_id, action_kind)` visited set prevents infinite loops — if the same phase+action combination appears twice, the loop escalates immediately
- **Drift detection**: before each phase, `git diff --name-only HEAD` is counted; if the uncommitted file count exceeds `--drift-threshold`, the loop aborts with the list of changed files and a `git stash` suggestion
- **ActionEnvelope validation**: action envelopes from advisor agents are validated against the session's security level before being acted on — an advisor cannot self-escalate to a higher permission tier

**State and logs:**

| File | Contents |
|---|---|
| `.ta/action-log.jsonl` | Append-only JSONL; one entry per action (start_goal, draft_found, agent_review, merge, escalate, …) |
| `.ta/autonomous-loop-state.json` | Live state snapshot — current phase, step, rework counts, CI check status; refreshed by `ta plan build status` |

**Escalation webhook:**

Pass `--on-escalate <url>` to POST a JSON payload to a webhook when the loop stops due to rework exhaustion or a fatal error:

```json
{
  "phase_id": "v0.17.1",
  "reason": "max rework cycles (3) exceeded",
  "rework_history": ["draft denied at round 1", "draft denied at round 2", "draft denied at round 3"]
}
```

**Customizing the autonomous loop:**

Use `--workflow` to load per-event notification channels from a YAML file. The file can be named (resolved from `.ta/workflows/<name>.yaml`) or given as a direct path:

```yaml
# .ta/workflows/my-loop.yaml
on_apply: "https://hooks.slack.com/..."    # notify when a phase is applied
on_deny: "https://hooks.slack.com/..."     # notify when a draft is denied
on_escalate: "https://hooks.slack.com/..." # override --on-escalate channel
```

```bash
ta plan build --autonomous --workflow my-loop
# or with an explicit path:
ta plan build --autonomous --workflow .ta/workflows/my-loop.yaml
```

If the workflow file is not found, the loop errors immediately with the paths it searched so you can fix the name or path.

Use `--team` to configure which agent fills the reviewer role. TA reads the file you specify (defaulting to `.ta/team.toml` if it exists):

```toml
# .ta/team.toml
[[members]]
role = "reviewer"
agent_id = "claude-opus-4-8"
security = "auto"
persona = "strict-reviewer"
```

```bash
ta plan build --autonomous --team .ta/team.toml
```

If `--team` is passed but the file has no `reviewer` role, a warning is emitted and the loop falls back to the default advisor agent.

Team roles are data-defined, not a fixed list — `implementer`, `reviewer`, `qa`, `architect`, and `release_manager` are recognized names, but any custom role (e.g. `security-team`) works identically and round-trips through `.ta/team.toml` unchanged. Manage roles directly with `ta team`:

```bash
ta team assign reviewer claude-sonnet-4-6 --security auto --persona strict-reviewer
ta team assign security-team claude-opus-4-8   # custom role — no core change needed
ta team assign reviewer auto --security auto    # hand agent choice to the supervisor
ta team list
```

`agent_id` is validated: it must be the literal `auto` (case-insensitive) or a non-empty identifier (letters, digits, `-`, `_`, `.`, `:`) — empty values and anything containing whitespace are rejected with an actionable error.

Use `--no-auto-merge` to require a human to merge each PR after CI passes instead of letting the loop call `gh pr merge` automatically:

```bash
ta plan build --autonomous --no-auto-merge
# With a custom wait timeout (default: 60 min):
ta plan build --autonomous --no-auto-merge --no-auto-merge-timeout-mins 30
```

When `--no-auto-merge` is set, the loop emits an escalation notification at the merge step, logs a `manual_merge_wait` action, and polls `gh pr view` every 60 seconds until the PR is merged or the timeout expires. This satisfies TA-CONSTITUTION §1.3 for users who want end-to-end automation except the final merge decision.

#### Pragma Architecture Discovery

For projects built on [Pragma Engine](https://pragma.gg), `ta plan init --pragma` scans the codebase and produces a structured architecture preamble in PLAN.md that gives agents context about which services, plugins, and SDKs are deployed.

**Interactive interview (default)**

```bash
ta plan init --pragma
```

Each question accepts `y`, `N`, or `?`. Type `?` to have TA look up the answer from the codebase immediately — it scans the relevant directory and prints its finding and evidence source so you can confirm or override:

```
Is player service deployed? [y/N/?] ?
  → Found: pragma-ext-service/player/ exists; included in settings.gradle.kts
  → player: yes (high confidence)
Is player service deployed? [y/N/?] y

  Does player have a custom plugin implementation? [y/N/?] ?
  → Found: PragmaPlayerPlugin in pragma-ext-service/player/src/main/kotlin/com/example/PlayerPlugin.kt
  → player custom plugin: yes (high confidence)
  Does player have a custom plugin implementation? [y/N/?] y
```

The `?` lookup runs in 1–3 seconds (reads only the relevant directory) and always shows its evidence so you stay in control.

**Batch auto-discovery (`--discover`)**

```bash
ta plan init --pragma --discover
```

Skips the interview entirely. TA scans all fields automatically (service directories, Kotlin plugin classes, Gradle dependencies, version pins, TODO/FIXME counts) and shows a confirmation summary before writing:

```
Discovered:
  Services:  ✓ player  ✓ matchmaking  ✗ commerce  ✗ social  ✗ game-data  ✗ ops  ✗ portal
  Plugins:   player: custom  matchmaking: built-in
  SDK:       unreal (medium — pragma-sdk-unreal in build.gradle.kts)
  Version:   2026.1.0 (gradle.properties:3)
  Tech debt: 14 TODO/FIXME items in codebase
Accept? [Y/edit/abort]
```

- `Y` / Enter — writes the snapshot and PLAN.md preamble.
- `edit` — opens the findings as JSON in `$EDITOR` for manual adjustment before writing.
- `abort` — exits without writing anything.

**General codebase discovery**

```bash
ta plan init --discover
```

Without `--pragma`, runs a general scan: detects the language stack, lists top-level directories, and captures recent git activity. Output is written to `.ta/memory/discovery-notes.md` for use by `ta plan from` and other planning commands.

**What TA looks for**

| Field | Signals |
|---|---|
| Service deployed? | `pragma-ext-service/<service>/` directory; entry in `settings.gradle.kts` |
| Custom plugin? | Kotlin class extending `Pragma<Service>Plugin` or `Pragma<Service>Handler` |
| SDK integrations | `pragma-sdk-unreal/unity/web` in `build.gradle.kts`; `.uplugin` files; `Packages/manifest.json` |
| Pragma version | `pragmaVersion=` in `gradle.properties`; `gradle/libs.versions.toml` pin |
| Tech debt | TODO/FIXME count via `git grep` |

Confidence levels (`high`, `medium`, `low`) indicate how definitive the evidence was. Low-confidence fields are shown with their reason in the confirmation summary so you know where to verify manually.

#### Human Tasks

PLAN.md can contain a sentinel-delimited section for tasks that require manual human action — code-signing, legal sign-off, hardware validation, etc. TA's parser ignores this section so it never affects phase ordering or status tracking.

The section uses `<!-- ta: human-tasks-start -->` / `<!-- ta: human-tasks-end -->` delimiters:

```markdown
<!-- ta: human-tasks-start -->
## Human Tasks
- [ ] Code-signing cert review before stable release (introduced: v0.15.24.3)
- [ ] Manual hardware validation before promoting alpha → stable (introduced: v0.15.24.3)
<!-- ta: human-tasks-end -->
```

```bash
ta plan human-tasks          # List all tasks with index numbers and done/pending status
ta plan human-tasks --done 1 # Mark task #1 as done (updates the [ ] → [x] in PLAN.md)
```

#### Phase Lifecycle and Claim Locking

Phases follow a strict three-state machine:

```
pending → in_progress → done
              ↓
           pending    (on deny or delete)
```

**Who writes each transition:**

| Transition | Trigger |
|---|---|
| `pending → in_progress` | `ta run --phase <id>` claims the phase before launching the agent |
| `in_progress → done` | `ta draft apply` marks the phase complete in the apply commit |
| `in_progress → pending` | `ta draft deny` or `ta goal delete` releases the claim |

**Exclusive claim**: once a phase is `in_progress` it is **claimed** — `ta plan next` will skip it and no second goal can claim it. This prevents the duplicate-dispatch problem where two loop iterations try to work the same phase concurrently.

**Parallel workflows**: when multiple workers share a running daemon, phase claims go through the daemon's HTTP endpoint (`POST /api/plan/phase/claim`), which holds an in-memory mutex. The mutex serializes all claim attempts, so two workers claiming the same phase simultaneously always results in one success and one 409 conflict. Without a running daemon, `ta run` falls back to a direct file-write with the same pending-only guard.

**Loop dispatch guard**: governed workflows additionally track `dispatched_phases` per run. If `ta plan next` returns a phase that was already dispatched in the current run — indicating a status-marker race — the loop halts immediately with:

```
SAFETY: phase v0.X.Y was already dispatched in this run (iteration N).
```

**Strict transition mode** (`[plan] strict_transitions = true` in `.ta/workflow.toml`): by default, illegal transitions (e.g. `pending → done` without claiming) produce a warning in the history log. In strict mode they return an error, preventing the write.

#### Generating a Plan from a Document

Use `ta plan from <path>` to generate a phased development plan from a product document (PRD, spec, RFC, design doc, etc.):

```bash
ta plan from docs/PRD.md
ta plan from ~/specs/feature-design.md --agent claude-code
ta plan from requirements.txt --source ./my-project
```

The agent reads the document, asks clarifying questions interactively, and writes a `PLAN.md` in the staging workspace. The result goes through the standard draft review flow — you review, approve, and apply it just like any other TA draft.

#### Adding Phases to an Existing Plan

Use `ta plan add <description>` to intelligently add a new phase to your existing plan. The agent reads the current PLAN.md, understands the phase structure, and proposes placement and version numbering through interactive dialog:

```bash
ta plan add "Add status bar model display"
ta plan add "Refactor auth middleware" --after v0.10.12
ta plan add "Quick bugfix phase" --auto
```

In interactive mode (default), the agent asks clarifying questions before modifying the plan — confirming whether this should be a standalone phase or added to an existing one, proposing version numbers, and checking for dependencies.

Use `--auto` for non-interactive mode where the agent makes best-guess placement without asking questions. Use `--after <phase-id>` to hint where the new phase should be inserted.

The result goes through standard draft review, so you always see and approve the plan change before it's applied.

**When to use which command:**

| Command | Use when | AI-powered? |
|---|---|---|
| `ta new run` | Starting a brand-new project from scratch with conversational planning | Yes (interactive) |
| `ta new run --from brief.md` | Starting a new project seeded from a written description | Yes (interactive) |
| `ta new run --template rust-cli` | Starting a new project with a language-specific scaffold | Yes (interactive) |
| `ta init --detect` | Scaffolding a `.ta/` config for an existing project | No |
| `ta plan create` | Starting from a generic template (greenfield/feature/bugfix) | No |
| `ta plan from <doc>` | You have a product document and want a tailored plan | Yes (interactive) |
| `ta plan add <desc>` | Adding a phase to an existing plan | Yes (interactive or `--auto`) |

#### Deferred Phases

Mark phases as `deferred` in PLAN.md when they're legitimate work items but shouldn't block current development:

```markdown
## Phase v0.1 — Public Preview
<!-- status: deferred -->
```

Deferred phases are:
- Shown with `[-]` in plan checklists
- Skipped when finding the "next pending" phase
- Included in status counts (`ta plan status --json`)
- Not candidates for `ta plan next` suggestions

#### Blocked Phases

Mark a phase `blocked` when it is wanted but cannot start until something outside the phase happens (an owner decision or an external dependency). Optionally record why on the next line:

```markdown
### v0.1.5 - Signed Releases
<!-- status: blocked -->
**Blocked on**: owner actions: signing certificate secrets must exist first.
```

`pending` means startable now, `deferred` means deliberately postponed, and `blocked` means waiting. Blocked phases are shown with `[!]`, are never offered as the next phase, are not counted as pending, and appear as their own `Blocked` count (with the reason) in `ta plan status` and `ta plan status --json`.

#### Phase Ordering Enforcement

TA can detect and warn when phases are implemented out of order — for example, when a `Done` phase appears after a `Pending` phase in your plan.

```bash
# Check for out-of-order phases (Done phase appearing after a Pending phase)
ta plan status --check-order

# Check whether the binary version is ahead of the highest sequentially completed phase
ta plan status --check-versions
```

`--check-order` walks all semver-style phase IDs (e.g., `v0.14.3`) in document order. If a `Done` phase appears later in the document than a `Pending` phase, a warning is printed. This is informational only — exit code is always 0.

`--check-versions` compares the running binary version against the last phase in the sequential completed chain (the last `Done` phase with no pending gaps before it). If the binary version is ahead, you are prompted to pin the version before tagging a release.

**Phase order guard in `ta run`**

When you start a goal with `--phase X`, TA automatically checks for ordering violations. Behavior is controlled by `[workflow].enforce_phase_order` in `.ta/workflow.toml`:

```toml
[workflow]
enforce_phase_order = "warn"   # "warn" | "block" | "off"
```

- `"warn"` (default): Print a warning and continue.
- `"block"`: Print a warning and prompt `"Start anyway? [y/N]"` in interactive mode. Headless runs behave like `"warn"`.
- `"off"`: Skip the check entirely.

**Phase dependency declarations**

A phase can declare explicit dependencies using an HTML comment in PLAN.md, placed immediately after the `<!-- status: ... -->` line:

```markdown
### v0.14.3 — Plan Phase Ordering Enforcement
<!-- status: pending -->
<!-- depends_on: v0.14.0, v0.14.2 -->
```

`ta plan status` shows a warning for phases whose declared dependencies are not yet `Done`. When running `ta run --phase v0.14.3`, TA blocks the goal if any declared dependency is not done — regardless of the `enforce_phase_order` mode.

#### Context Budget & Injection Trim

TA injects a `CLAUDE.md` file into every staging workspace before launching an agent. This file contains the TA header, the plan checklist, memory entries, solutions, community context, and the project's original `CLAUDE.md`. Without limits, this context can exceed 60k characters, causing context-size warnings in LLM runners.

**Plan checklist windowing**

Instead of emitting all 200+ phase titles, TA injects a windowed view:

```
[x] Phases 0 – v0.13.16 complete (152 phases)  ← single summary line
[x] v0.13.17 — Draft Evidence, Perforce Plugin
...
[x] v0.14.3 — Plan Phase Ordering Enforcement   ← last N done phases
**v0.14.3.1 — CLAUDE.md Context Budget** <-- current
[ ] v0.14.3.2 — Full MCP Lazy Context           ← next N pending phases
...
```

Configure the window size in `.ta/workflow.toml`:

```toml
[workflow]
plan_done_window   = 5   # how many completed phases to show individually (default: 5)
plan_pending_window = 5  # how many upcoming phases to show (default: 5)
```

**Context budget enforcement**

Configure the maximum context size:

```toml
[workflow]
context_budget_chars = 40000   # default: 40,000 characters (0 = disabled)
```

When the assembled context exceeds the budget, TA trims in priority order:
1. Solutions entries (reduced from 15 → 5)
2. Parent/follow-up context (truncated to 2,000 chars)
3. Memory entries (reduced)

A `[warn]` message is printed at goal start when projected context exceeds 80% of the budget.

**Inspect context size**

```bash
# Show per-section breakdown for the most recent goal
ta context size

# Show breakdown for a specific goal
ta context size --goal <goal-id>

# Include zero-size sections in the table
ta context size --verbose
```

Output:

```
Context Budget Report
  Goal:   c0f7bafe-...
  Budget: 40000

  Section                        Chars  % budget
  --------------------------------------------------
  TA header + instructions       2,847       7%
  Plan checklist (windowed)      1,943       5%
  Memory context                 4,201      10%
  Solutions                      3,102       7%
  Community                        412       1%
  Original CLAUDE.md             9,732      24%
  --------------------------------------------------
  Total                         22,237      55%  of 40000 budget

  Context is within budget.
```

#### Context Mode

By default, TA pre-loads plan and community context into CLAUDE.md before each goal. For projects with large plans (>50 phases) or many community resources, this can consume significant context budget. The `context_mode` setting gives you control over how context is delivered.

**Modes:**

| Mode | Behavior | Best for |
|------|----------|----------|
| `inject` (default) | Plan + community injected into CLAUDE.md | Small projects, agents without tool calling |
| `hybrid` | Memory + CLAUDE.md injected; plan + community available as MCP tools | Large plans, Claude Code agents |
| `mcp` | Only header + memory; all context via MCP tools | Maximum savings, agents with full tool support |

**Configure in `.ta/workflow.toml`:**

```toml
[workflow]
context_mode = "hybrid"   # "inject" | "mcp" | "hybrid"
```

**On-demand plan status:**

In `hybrid` or `mcp` mode, agents call `ta_plan_status` to fetch the windowed plan checklist when they need it:

```json
{
  "phase": "v0.14.3.2",
  "done_window": 5,
  "pending_window": 5,
  "format": "text"
}
```

The response is identical to the injected plan section. Use `format: "json"` for a structured list of phases with id/title/status fields.

**Note:** `community_search` and `community_get` are always registered as MCP tools regardless of mode. The `context_mode` only controls whether their guidance is also pre-loaded into CLAUDE.md.

#### Batch Phase Marking

When a single draft covers multiple plan phases:

```bash
# Mark multiple phases done at once
ta plan mark-done v0.8.0,v0.8.1

# Override the goal's phase on apply
ta draft apply <id> --git-commit --phase v0.8.0,v0.8.1
```

### Review Sessions

For thorough multi-step reviews with per-artifact comments:

```bash
# Start a review session
ta draft review start <draft-id>

# Comment on specific files
ta draft review comment "src/auth.rs" "Wrong approach -- use JWT not sessions"

# Set dispositions
ta draft review approve "src/lib.rs"
ta draft review reject "config.toml" --reason "Needs env var override"
ta draft review discuss "src/auth.rs" --comment "Questions about this approach"

# Navigate through unreviewed artifacts
ta draft review next

# Add session-level notes
ta draft review note "Overall well-structured, auth needs rework"

# Finish and apply
ta draft review finish --approve "src/**" --reject "config.toml"
```

### Correcting a Draft

Three paths depending on the size of the fix:

**Direct amendment** -- for typos and small fixes you can make yourself:

```bash
ta draft amend <draft-id> src/main.rs --file corrected_main.rs
ta draft amend <draft-id> config.toml --drop
ta draft amend <draft-id> src/lib.rs --file fixed.rs --reason "Fixed typo in function name"
```

**Adding a missing artifact (`amend --add`)** -- sometimes an agent's decision log or
change description claims a file was touched (e.g. it's listed under `[deps: ...]` on
another artifact) but that file never became its own tracked artifact in the draft. Point
`--file` at a URI that isn't in the draft yet and it's inserted as a new artifact instead
of erroring:

```bash
# CLAUDE.md was described as changed but never became an artifact — add it directly.
ta draft amend <draft-id> CLAUDE.md --file /path/to/corrected/CLAUDE.md \
  --reason "Recovering an artifact the agent described but never tracked"
```

The new artifact starts `pending` review like any other. `ta draft amend` on a URI that
*is* already in the draft still replaces its content as before — nothing changes for
existing artifacts.

TA also runs a pre-approval consistency check automatically: if any artifact's own
dependency list references a file that isn't itself a tracked artifact, the supervisor's
`PASS` verdict is downgraded to `WARN` with a "described but not tracked: `<path>`"
finding, rather than silently passing a draft whose description and artifact list
disagree.

**Scoped agent fix** -- for logic changes that need agent help:

```bash
ta draft fix <draft-id> --guidance "Remove duplicate struct, reuse AlternativeConsidered"
ta draft fix <draft-id> src/draft.rs --guidance "Consolidate the duplicate"
```

**Full re-work** -- for architectural changes:

```bash
ta run "Rework auth to use JWT per review feedback" --follow-up
```

### Draft Plan Review

When `ta draft build` runs and PLAN.md is among the changed files, TA automatically audits the three-way diff between:
- **base** — the PLAN.md snapshotted when the goal was started
- **staging** — the agent's version
- **source** — the current source tree

The result is stored as a `ReviewReport` and surfaced in `ta draft view` above the artifact list.

#### What the report shows

| Category | Display | Meaning |
|----------|---------|---------|
| `[fix]` | grey | Source had a newer status; staging reverted it. Fixed silently. |
| `[+]` | green | Agent completed items, advanced phase status, or added a new sub-phase. |
| `[gap]` | yellow | Unchecked item with no matching token in the diff. Informational only. |
| `[CONFLICT]` | red | Both source and staging changed the same section differently. Human decision required. |

A clean audit produces: `[review] Plan audit clean.`

#### Conflict resolution on apply

When conflicts are present, `ta draft apply` shows the conflicts and prompts:

```
[C]ontinue (take source for all conflicts)
[D]eny this draft
```

For CI and build loops, use `--auto-repair` to take source for all conflicts silently:

```bash
ta draft apply <id> --auto-repair
```

Coverage gaps never block apply — they are informational reminders that a plan item may not yet be implemented.

**Protected files**: `PLAN.md` is never overwritten wholesale on apply. With a target phase, apply carries only that phase's own checkmarks onto the PLAN.md already on disk and leaves every other line alone. Without a target phase, `ta draft apply` performs a 3-way merge (agent additions vs. source history) so both the agent's new phase sections and any items added to source since the goal started are preserved.

**Note**: this review is not `ta doctor`. `ta doctor` validates your runtime environment (auth, daemon health, agent binary). The plan review is a draft-lifecycle gate that runs automatically — you do not need to invoke it manually.

#### Per-item completion table

When a `plan_phase` is set on the goal, the reviewer produces a per-item completion table for that phase:

```
[review] Per-item completion: phase v0.15.24.1: 5/7 marked, 6/7 code-verified, 1 auto-corrected
  1 [x] code:✓  Bundle audit files into draft apply commit
  2 [x] code:✓ [auto-corrected] Ordering validation
  3 [x] code:✓  Implementation agent task-marking requirement
  4 [x] code:✓  Reviewer per-item completion check
  5 [x] code:✓  Reviewer unchecked-but-implemented correction
  6 [x] code:✓  Tests
  7 [ ] code:?   USAGE.md update
```

| Column | Meaning |
|--------|---------|
| `[x]` / `[ ]` | Whether the agent marked the item complete |
| `code:✓` | Implementing tokens found in the artifact diff |
| `code:?` | No matching code tokens found |
| `[auto-corrected]` | Item was unchecked but code was found — reviewer corrected the checkbox |

If the reviewer finds unchecked items that already have matching code, it reports them (they appear in `ta draft view` under the plan review section) but does not check them. The draft keeps exactly the checkmarks the agent made; check the items yourself if you agree they are done.

### Plan Coverage Reporting

`ta draft build` compares PLAN.md items with code coverage and reports the result. It never changes your checkboxes: the draft's PLAN.md carries only the checkmarks the agent made, and `ta draft apply` carries only those (see "PLAN.md: only the target phase changes" above).

#### Coverage during build

When `ta draft build` runs, unchecked `[ ]` items in the active phase are checked against the artifact diffs. If a token from the item description is found in the changed code, the item is reported as covered in the review. This runs **whether or not the agent included PLAN.md in its draft**.

When PLAN.md is not in the draft artifacts, `ta draft build` records a synthetic plan patch from the code artifact diff for the reviewer to read:

```
[review] Auto-generated plan patch from code coverage (no PLAN.md in draft).
```

You will also see per-item coverage heartbeats in the build log:

```
[plan] v0.15.19.4 item 1: verified (token: version_check_suppressed) ✓
[plan] v0.15.19.4 item 2: not found (gap) — Supervisor verdict — phase ID in header
```

#### During apply

`ta draft apply` does not check items for you. Unchecked items in the target phase stay unchecked, the phase status is not set to done while any remain, and the open items are named in the output so you can finish them or move them to a named future phase.

#### Source-verification for PLAN.md-only drafts

When a draft touches only PLAN.md (a catch-up record marking items complete after the fact), the reviewer checks whether the newly-checked items already exist in the source workspace. If they do, the verdict is `[PASS]` with a note:

```
[review] Verdict for v0.15.19.4: [PASS]
  Items verified present in source — catch-up PLAN.md update.
  Ready to apply: ta draft apply <id>
```

If the items are not in source, the verdict is `[WARN]` flagging potential false completion.

#### Agent progress heartbeats

Agents are expected to emit structured progress lines to stdout so the workflow can show real-time item progress:

```
[progress] item 1: source-verification for PLAN.md-only drafts — done
[progress] item 2: coverage auto-mark — done
[progress] phase v0.15.19.4.2: all items complete — building draft
```

After a goal run, the workflow reports:

```
[run_goal] Progress: 4/7 items reported complete by agent.
```

If an agent emits no heartbeats, a warning is shown:

```
[run_goal] No progress heartbeats from agent — check CLAUDE.md injection.
```

### Draft Lifecycle Hygiene

```bash
# Close without applying (abandoned, hand-merged, obsolete)
ta draft close <draft-id>
ta draft close <draft-id> --reason "Hand-merged upstream"

# Batch-close all stale drafts (older than stale_threshold_days)
ta draft close --stale
ta draft close --stale --older-than 14       # Override threshold (days)
ta draft close --stale --yes                 # Skip confirmation prompt

# Find forgotten drafts
ta draft list --stale

# Clean up staging directories for old drafts (also removes orphaned package files)
ta draft gc --dry-run       # Preview
ta draft gc                 # Remove
ta draft gc --archive       # Archive instead of delete
ta draft gc --drafts        # Also batch-close stale drafts in the same pass

# Clean up zombie goals (stuck in running, missing staging)
ta goal gc --dry-run                  # Preview what would be cleaned
ta goal gc                            # Transition zombie goals to failed
ta goal gc --include-staging          # Also delete staging dirs for terminal goals
ta goal gc --threshold-days 3         # Custom stale threshold (default: 7 days)

# Purge old goal records and staging dirs
ta goal purge --state applied,denied --older-than 30d --dry-run
ta goal purge --state applied,denied,closed --older-than 30d
ta goal purge --id <goal-id>
```

Configure the threshold:

```toml
# .ta/workflow.toml
[gc]
stale_threshold_days = 7    # One setting for drafts, goals and staging (default: 7 days)
health_check = true         # One-line warning on startup if stale drafts exist
```

The startup warning, the doctor check and its fix, the stale-draft listing and `ta cleanup` all read `stale_threshold_days`, so a warning can always be cleared by its own fix.

#### `deny` or `close`?

- `ta draft deny <id> --reason "..."` rejects a draft at review time. It only works on a draft that is waiting for review.
- `ta draft close <id> --reason "..."` abandons a draft, or records that its change already landed. Use it for an approved draft you no longer want, and add `--applied-externally <ref>` (for example `PR #701`) when the change shipped another way.

Running `deny` or `approve` on a draft in any other state tells you its state and which command to use instead.

### Cleaning up (`ta cleanup`)

`ta cleanup` is the one command that tidies drafts, goals, staging copies, locks and old records. It decides from facts it can check (goal state, whether the plan phase is done, whether the pull request is merged, whether the staging copy matches your project) and asks you when those facts do not settle it. `ta doctor --fix` and the daemon's periodic cleanup use the same engine.

```bash
ta cleanup --dry-run                 # Show every finding, its evidence and what would happen. Changes nothing.
ta cleanup                           # Do the safe things, confirm the likely ones once, ask about the rest
ta cleanup --yes                     # Accept the batch of likely-right proposals without asking
ta cleanup --only drafts,staging     # Limit to: drafts, staging, goals, locks, archive
ta cleanup --explain draft:025f676e  # Evidence and reasoning for one finding
```

Each finding gets one of four verdicts:

| Verdict | Meaning |
|---------|---------|
| `auto_safe` | The facts are unambiguous and nothing is lost (for example a draft whose pull request is merged). Done without asking. |
| `propose` | Probably right but rests on indirect evidence. One confirmation covers the batch. |
| `ask` | The facts conflict or are missing. You get one question with a recommended answer and the evidence. |
| `skip` | Kept on purpose, with the reason shown. |

Cleanup never deletes the only copy of unapplied work. A staging copy is removed only when its goal is finished and its draft is applied, closed, denied or superseded, or when no goal record owns it. A copy whose draft is unreviewed or approved but not applied is kept. A missing or failing GitHub/VCS adapter counts as "unknown", never as an answer.

What it looks at:

- Drafts stuck in approved or pending review, with the cause (already landed, superseded because the phase is done, abandoned, or unknown).
- Stale `PR #N (open)` labels, refreshed from the real pull request state.
- Goals stuck in a state that no longer matches their draft.
- Staging directories (with the bytes reclaimed), orphan `target/` directories, stale pid files, a dead-process `.ta/apply.lock`, a leftover `.ta-decisions.json` in the project root, and daemon phase claims whose goal is gone.
- Old finished records, which are archived to a compressed bundle under `.ta/archive/` (with an index) and never silently deleted.

When there is no terminal (a script, CI, the daemon), cleanup does not guess and does not block. It writes the open questions to `.ta/cleanup/questions.jsonl` and `.ta/interactions/pending/`, then exits 0. Answer them by running `ta cleanup` interactively. Your answers are remembered in `.ta/cleanup/decisions.jsonl`; when the same situation comes back, the earlier answer is pre-selected and the output says so, but a question is still a question and is never answered for you. Every action is logged to `.ta/audit.jsonl` with the finding, its evidence, the verdict and who decided (`rule`, `human`, `human-remembered`, or `model-suggested+human`).

```toml
# .ta/workflow.toml
[cleanup]
auto = "off"          # "safe": the daemon's periodic cleanup runs auto_safe findings only
retention_days = 90   # Finished records older than this are archived
archive = true        # Archive instead of removing old records
model_assist = false  # true: a configured assistant may suggest an answer; it only pre-selects and is recorded, never executed
# assistant_command = "my-suggester"   # program that reads a finding on stdin and prints a suggestion
```

### Unified Garbage Collection (`ta gc`)

Run all cleanup tasks in a single pass — zombie goals, stale staging directories, and orphaned draft packages:

```bash
# Preview what would be cleaned
ta gc --dry-run

# Clean everything older than 7 days (default threshold)
ta gc

# Clean everything older than 3 days
ta gc --threshold-days 3

# Clean all terminal goals regardless of age
ta gc --all

# Archive staging dirs instead of deleting
ta gc --archive
```

`ta gc` performs:
- **Zombie detection**: running/pr_ready goals past the stale threshold → transitioned to failed
- **Missing staging detection**: non-terminal goals whose staging directory no longer exists → marked failed
- **Staging cleanup**: terminal goals past threshold → staging directories removed (or archived with `--archive`)
- **Orphaned draft cleanup**: draft package JSON files whose goal no longer exists → removed
- **History ledger writes**: every GC'd goal gets a compact summary appended to `.ta/goal-history.jsonl`

**Release pipeline protection**: `ta gc` checks for a `.ta/release.lock` file written by `ta release run`. If the lock exists, GC skips staging deletion and prints a warning — this prevents accidentally deleting active release staging dirs mid-pipeline. Once the release pipeline completes (or is interrupted), the lock is removed automatically. Use `ta gc --force` to override.

#### Lifecycle Compaction (`ta gc --compact`)

Compaction removes "fat" artifacts — staging copies and draft packages — from applied/completed goals that are older than a configurable age threshold. Unlike standard GC (which handles zombie and orphaned records), compaction specifically targets successfully completed work where the VCS record is the source of truth and the staging copy is no longer needed.

```bash
# Preview compaction (no changes)
ta gc --compact --dry-run

# Compact goals applied more than 30 days ago (default)
ta gc --compact

# Compact goals applied more than 14 days ago
ta gc --compact --compact-after-days 14
```

The `goal-history.jsonl` ledger is **never** compacted — it is append-only and preserves a compact audit record of every goal. Compaction only discards staging directory copies and draft package JSON files.

You can also configure compaction in `.ta/daemon.toml` for reference by tooling:

```toml
[lifecycle.compaction]
enabled = true
compact_after_days = 30
discard = ["staging_copy", "draft_package"]
```

### Disk Usage & Automatic GC

Each active goal creates a staging directory — a full copy of your project. On a typical Rust workspace (~500 MB of source), each goal uses roughly that much disk. Without GC, failed goals accumulate until you reclaim the space manually.

#### How automatic GC works

The daemon runs a GC pass on startup and every 6 hours while running. It removes staging directories for goals that are in a terminal state and past their retention window:

- **Failed goals**: retention window is **4 hours** by default. A failed goal with no draft package has nothing to recover — staging is pure waste.
- **Applied / completed goals**: staging is removed after **7 days** by default. The VCS record is the source of truth once a goal is applied.
- **Denied goals**: treated the same as failed (4-hour window).

On startup, the daemon prints how much was freed:

```
gc: removed 3 staging dir(s), freed ~2.1 GB
```

#### What GC never deletes

GC and the staging size cap never delete a staging directory that might hold work you have not collected:

- A **failed** goal whose staging differs from your source project, or whose draft is still pending review or approved, is kept. GC prints the reason and the command to run, for example `ta goal recover a1b2c3d4`.
- A goal that is running, finalizing, or whose `ta run` or agent process is still alive is kept.
- If GC cannot tell (the source project is missing, the drafts cannot be read), it keeps the directory.
- Applied, completed, merged and closed goals, and goals you cancelled yourself, are reclaimed as before.
- The same rules apply to every path that removes staging: the staging size cap, `ta gc`, `ta goal gc --include-staging`, and the daemon's startup pass that removes old failed goals after `failed_staging_retention_hours`. The daemon logs each directory it keeps (`decision = "keep_staging"`, with the goal id and path) and a one-line count.

The GC summary counts these directories (`N kept (uncollected work or in use)`). When the staging cap cannot free enough space for this reason, it says so. Recover or discard those goals, then run `ta gc` again:

```bash
ta goal recover a1b2c3d4   # rebuild a draft from the staging directory
ta goal inspect a1b2c3d4   # see state, owner, staging path and size
```

#### Build output is reclaimed automatically

Most of a staging directory is usually build output (`target/`, `node_modules/` and anything else in the default excludes or your `.taignore`). Once the agent has exited and the verification gates have passed or finished, `ta run` removes those directories from staging. The directories never reach the draft, so the draft is unchanged. The bytes freed are logged and printed per goal:

```
Reclaimed 5.6 GB of build output (1 directory) from staging for goal 8ba9a769.
```

Verification gates recreate `target/` on demand in the staging directory, so nothing relies on a kept one. Source files and symlinks are never removed.

To keep build output for one goal (for example to debug a failing build in staging):

```bash
ta run "title" --keep-build-output
```

To turn reclaim off for the project, add to `.ta/workflow.toml`:

```toml
[staging]
reclaim_build_output = false   # default: true
```

#### Shared build cache

Goals of one project share a build cache, so the second goal does not recompile every dependency the first one compiled. `ta run` points the agent and the verification gates at `.ta/build-cache/<key>/target` instead of a per-goal `target/`, and prints which directory a goal uses:

```
Build cache: aarch64-apple-darwin-3f9a1c0b7d2e4a55 (1.8 GB cached; shared by this project's goals, cap 20 GB).
```

What is shared, and what is not:

- The cache is **per project** and never leaves `.ta/`. It is not shared between projects, and it never enters a staging copy or a draft.
- The key is the host target triple plus a hash of the `rustc -vV` output, `RUSTFLAGS`, and the registry/git packages in `Cargo.lock` (name, version, checksum). A different compiler, different flags or a changed dependency set gets a different directory, so a goal never reuses artifacts built for something else. Your own workspace crates do not change the key.
- Cargo fingerprints include each crate's path, so only third-party dependencies are reused between goals. A goal's own crates are rebuilt in its own staging path.
- Cargo serializes builds in one target directory. When another goal is building in the same key, `ta run` says so (`waiting for build lock held by goal <id>`) and the goal's builds wait for it. Use `--no-build-cache` to build in a private directory instead.
- A sandboxed agent may not write under `.ta/`, so it builds in `<staging>/target` (removed when the agent exits) and says so; the verification gates still use the cache.

Turn it off for one goal, or for the project:

```bash
ta run "title" --no-build-cache
```

```toml
[staging]
build_cache = false       # default: true
build_cache_max_gb = 20   # default: 20; 0 = no cap
```

The cap is applied when a goal starts: least-recently-used keys are removed first, a key a live goal is using is never removed, and the key the new goal needs is kept. `ta doctor` shows each key's size and age, whether the cache is over its cap, and what the most recent goals' builds cost (agent wall time and build output before and after). `ta cleanup --only staging` proposes removing keys unused for `stale_days`, and asks before removing them; `rm -rf .ta/build-cache` is always safe when no goal is running, because the next build recreates it.

If a build behaves differently with the cache than without it, rerun the goal with `--no-build-cache` to rule the cache out, and tell us which crates were involved.

#### Keeping goal builds from filling the disk

A goal that builds a large Rust workspace can write tens of GB of build output in minutes. Two settings in `.ta/workflow.toml` keep that bounded:

```toml
[staging]
lean_builds = true               # default: true
goal_build_max_gb = 10           # default: 10; 0 = no budget
goal_build_over_budget = "stop"  # default: "stop"; or "warn"
min_disk_mb = 2048               # default: 2048; free-disk floor, 0 = none
```

- **Lean builds.** With `lean_builds = true`, `ta run` starts the agent with `CARGO_PROFILE_DEV_DEBUG=0` (no debug info) and `CARGO_INCREMENTAL=0` (no incremental cache), and runs the verification gates with the same two values so they reuse what the agent compiled. It prints `Lean builds: ...` when it does. A value you set for either variable under `[agent_env]` is kept as you set it, and the gates use that value too. Set `lean_builds = false` if an agent needs debug info. The first goal after turning lean builds on or off compiles the dependencies again, because the flags change cargo's fingerprints.
- **Budget while the agent runs.** Every 30 seconds `ta run` measures the goal's build output: the growth of the shared build cache since the goal started, or the goal's own `<staging>/target` when it builds there. It also checks free disk against `min_disk_mb`. If the goal is over `goal_build_max_gb` or the disk is below the floor, `ta run` prints an `[error]` line that names the directory, the sizes and the setting, and with `"stop"` it ends the agent and its child processes (SIGTERM, then SIGKILL after 5 seconds). The work done so far is kept and the draft is built from it as after any agent exit; the run ends with `Agent stopped: build output over budget`. With `"warn"` the message is printed once and the agent keeps running.
- **Limits.** The budget is measured for goals that build with a TA-chosen directory (a Cargo project without `CARGO_TARGET_DIR` set under `[agent_env]`). When several goals share one cache key, the growth other goals cause in the same window counts too. Interactive (PTY) launches are not watched, and on Windows an over-budget agent is reported but not stopped.
- **Seeing the sizes.** `ta doctor` lists each goal's staging size and build output against the budget (`Goal build output`) and warns when one is over; `ta cleanup --only staging` removes finished goals' staging.

#### Viewing staging status

```bash
# Table view: goal ID, title, state, age, staging size
ta gc --status
```

Example output:

```
GOAL ID   TITLE                       STATE    AGE    SIZE
abc123    fix login timeout           failed   6h     412 MB
def456    add CSV export              applied  2d     388 MB
ghi789    refactor auth middleware    running  1h     501 MB
```

#### Reclaiming space manually

```bash
# Show what would be deleted (terminal goals past their retention window)
ta gc --delete-stale --dry-run

# Delete stale staging dirs with a confirmation prompt
ta gc --delete-stale
```

`--delete-stale` prompts before deleting. Type `y` to confirm.

#### Staging size cap

If total staging size exceeds the cap, the oldest failed and completed staging directories are removed before a new goal is allowed to start. This prevents runaway accumulation even if the daemon was offline.

The default cap is **5 GB**. You can configure it per-project in `.ta/workflow.toml`:

```toml
# .ta/workflow.toml
[staging]
staging_max_gb = 5.0    # Remove oldest completed/failed staging when total exceeds this (default: 5 GB)
auto_clean = true       # Auto-delete staging immediately after a successful draft apply (default: true)
```

Set `staging_max_gb = 0` to disable the cap check entirely. The `auto_clean` flag ensures staging is deleted as soon as a draft is applied successfully — this is the primary defence against accumulation.

#### Configuration

```toml
# .ta/daemon.toml
[gc]
failed_staging_retention_hours = 4   # How long to keep failed/denied staging (default: 4)
max_staging_gb = 5                   # Total staging cap before auto-GC before new goal (default: 5)
gc_interval_hours = 6                # How often the daemon runs periodic GC (default: 6)

[timeouts]
finalizing_s = 600        # Fallback watchdog timeout when no heartbeat is present (default: 600)
heartbeat_timeout_secs = 120   # Max seconds between heartbeats before build is declared stuck (default: 120)
agent_start_timeout_secs = 60  # Grace period for first heartbeat after background build starts (default: 60)
```

**After the agent exits — inline vs background build**: When `ta run` is invoked directly in an interactive terminal, the draft is built inline before `ta run` returns. You'll see a spinner and then the result:

```
Agent exited.
Building draft... ⠸ ~12s
✓ Draft ready: "v0.15.8 — Windows ProjFS Staging" [8b459eac]
  → ta draft view 8b459eac
```

No need to poll `ta draft list` — the draft is ready when the command returns.

When `ta run` is invoked in a non-interactive context (daemon-mediated, CI, `ta shell`), the draft is built as a background process and you'll see a notification in `ta shell` when it's ready.

**Heartbeat-based liveness** (background draft builds): When the background build is used, the subprocess writes a heartbeat file to `.ta/heartbeats/<goal-id>` every 30 seconds. The daemon watchdog checks the heartbeat mtime — if no heartbeat for `heartbeat_timeout_secs`, the build is declared stuck and the goal is marked Failed. On completion, the background process writes `.ta/heartbeats/<goal-id>.done` and the watchdog stops checking.

Setting `failed_staging_retention_hours = 0` disables the failed-goal window (they are cleaned up on the next GC pass regardless of age). Setting `max_staging_gb = 0` (in either config file) disables the cap check from that source.

### Autonomous Operations (`ta operations`)

The daemon watchdog continuously monitors goal health, disk space, and system status. When it detects issues, it records **corrective action proposals** to `.ta/operations.jsonl`. Use `ta operations log` to review what the daemon has detected:

```bash
# Show last 20 corrective actions (default)
ta operations log

# Show all recorded actions
ta operations log --all

# Filter by severity: info, warning, critical
ta operations log --severity critical

# Show more entries
ta operations log --limit 50
```

Each corrective action shows:
- **Severity** (`INFO`, `WARN`, `CRIT`) and timestamp
- **Issue**: one-line description of what was detected
- **Diagnosis**: what caused the issue
- **Proposed action**: what to do about it
- **Status**: `proposed`, `approved by <who>`, `executed`, etc.
- **Auto-heal eligibility**: actions marked as auto-healable can be executed without human approval when configured

**Auto-heal policy** (`daemon.toml`): configure which low-risk actions the daemon can take automatically:

```toml
[operations.auto_heal]
enabled = true
allowed = [
  "restart_crashed_plugin",      # restart a plugin that exited unexpectedly
  "transition_zombie_to_failed", # mark dead-process goals as failed
  "clean_applied_staging",       # remove staging for successfully applied goals
]
# All other actions require human approval
```

By default, auto-heal is **disabled** (`enabled = false`). Opt in explicitly for the actions you trust. All corrective actions — auto-healed or manually approved — are recorded in `.ta/operations.jsonl` for audit traceability.

### Operational Runbooks (`ta runbook`)

Runbooks automate common recovery procedures as sequenced, approval-gated steps. TA ships with five built-in runbooks; you can add project-local runbooks as YAML files in `.ta/runbooks/`.

```bash
# List all available runbooks
ta runbook list

# Show the steps of a runbook without running it
ta runbook show disk-pressure

# Run a runbook interactively (each step requires confirmation)
ta runbook run disk-pressure

# Run with --auto to skip prompts for auto-approve steps
ta runbook run zombie-goals --auto

# Dry run: show what would execute without doing anything
ta runbook run stale-drafts --dry-run
```

**Built-in runbooks:**

| Name | Description | Trigger |
|------|-------------|---------|
| `disk-pressure` | Clean up staging dirs to free disk space | Disk < 2 GB |
| `zombie-goals` | Recover goals whose agent process has died | Running goals with no heartbeat > 30m |
| `crashed-plugins` | Detect and restart failed channel plugins | Plugin process exited |
| `stale-drafts` | Clean up PendingReview drafts older than 7 days | Drafts > 7 days old |
| `failed-ci` | Diagnose and re-run failed verification | `ta verify` fails |

**Project-local runbooks** — create YAML files in `.ta/runbooks/`:

```yaml
# .ta/runbooks/my-procedure.yaml
name: my-procedure
description: Custom recovery steps for my project
trigger:
  condition: When X goes wrong
  severity: warning
steps:
  - id: step1
    name: Check current state
    command: status --deep
    auto_approve: true
  - id: step2
    name: Fix the issue
    command: gc --compact
    description: Remove stale staging directories.
    auto_approve: false
```

### Proactive Notifications (Daemon API)

The daemon exposes a `GET /api/notifications` endpoint that returns actionable items needing attention. Notifications are ordered by severity and include a `suggested_action` field:

```bash
# Poll for current notifications (example with curl)
curl http://localhost:7700/api/notifications
```

Each notification includes: `id` (stable, for deduplication), `notification_type`, `severity`, `summary`, `suggested_action`, and optionally `detail` and `entity_id`.

### Shell Intent Routing

In `ta shell`, natural-language operational questions are automatically mapped to specific commands — no need to remember the exact syntax:

| You type... | Runs... |
|-------------|---------|
| `what's stuck?` | `ta goal list` |
| `clean up old goals` | `ta gc --dry-run` |
| `disk space` | `ta status --deep` |
| `daemon health` | `ta status --deep` |
| `show notifications` | `ta operations log` |
| `list runbooks` | `ta runbook list` |
| `what drafts need review?` | `ta draft list` |
| `show running goals` | `ta goal list` |

Unrecognised input is forwarded to the Q&A agent as usual.

### Goal History

Browse archived and completed goals, even after their JSON files have been GC'd:

```bash
# Show recent history (last 20 entries)
ta goal history

# Filter by plan phase
ta goal history --phase v0.9.8.1

# Filter by agent
ta goal history --agent claude-code

# Filter by date
ta goal history --since 2026-03-01

# Raw JSONL output for scripting
ta goal history --json

# Limit results
ta goal history --limit 50
```

### Goal Diagnostics

Inspect, diagnose, and pre-check goals without needing filesystem access:

```bash
# Detailed inspection: PID, health, elapsed time, staging size, draft state
ta goal inspect <goal-id>
ta goal inspect <goal-id> --json

# Analyze a failed/stuck goal: timeline, failure reason, suggested actions
ta goal post-mortem <goal-id>

# Check prerequisites before starting a goal
ta goal pre-flight
ta goal pre-flight "My new feature"
```

### Upgrading an Existing Project (`ta upgrade`)

When a new version of TA adds project-level requirements (new gitignore entries, config schema fields, workflow keys), existing projects need to be updated to stay compatible. `ta upgrade` detects and applies these changes automatically.

```bash
ta upgrade              # apply all pending upgrade steps
ta upgrade --dry-run    # show what would be applied; exits 1 if any steps are pending
ta upgrade --force      # re-run all steps regardless of last_upgraded version
ta upgrade --acknowledge ".ta/review/"  # suppress a step for an intentional omission
```

Example output:

```
  [ok]  .ta/review/ already in .gitignore
  [fix] Added .ta/review/ to .taignore
  [ok]  workflow.toml schema is current

Upgraded project from 0.15.17-alpha → 0.15.18-alpha (1 step(s) applied, 2 already ok).
```

**How it works:**
- `ta init` writes `.ta/project-meta.toml` recording the TA version used at project creation
- `ta upgrade` compares `last_upgraded` against the current binary and runs any steps introduced since then
- Each step is idempotent — safe to re-run with `--force`

**Suppressing false positives:** If you intentionally removed an entry (e.g., you manage `.gitignore` with another tool), use `--acknowledge` to silence that step:

```bash
ta upgrade --acknowledge ".ta/review/"
```

This adds the pattern to `acknowledged_omissions` in `.ta/config.local.toml`.

**`ta doctor` integration:** `ta doctor` includes a "Project upgrade" check. If pending steps exist, it shows `[warn] N pending upgrade step(s) — run 'ta upgrade' to apply`.

**Cleaning up denied drafts:** Goals that had their draft denied remain `pr_ready` with staging on disk. Run `ta doctor --fix-denied` to interactively clean them up:

```bash
ta doctor --fix-denied
# For each pr_ready + denied goal, prompts:
# Goal abc12345 'Fix login bug' — staging 52.3 MB, denied on 2026-04-10
#   [d]elete staging + mark closed, [s]kip? [d/s]: d
```

---

### System Health Check (`ta doctor`)

Run a comprehensive system check covering project structure, daemon, git, disk space, and plugins:

```bash
ta doctor
```

Reports each check as ok/warning/failed with actionable suggestions.

The daemon line separates four cases, so a busy daemon is not mistaken for a dead one:

- **ok** — the daemon answered.
- **slow** — it accepted the connection but did not answer `/api/status` in time (a slow first answer is retried once with a longer wait). The daemon is running; try again, or look at its log.
- **unhealthy** — it answered with an error status; the message gives the status and where its log is.
- **not running** — nothing accepted a connection. Start it with `ta daemon start`.

When you run `ta doctor` inside the TA source tree, it also reports whether the Windows build target is installed (`rustup target add x86_64-pc-windows-msvc`), because `scripts/check-windows.sh` needs it.

`scripts/check-windows.sh` runs a compile-only `cargo check --workspace --all-targets` for `x86_64-pc-windows-msvc` with warnings denied, the same check the `Windows Check` CI job runs. It gives the C dependencies for TLS (`ring`, `aws-lc-sys`) a stand-in C toolchain (`scripts/lib/win-stubs.sh`, shared with `scripts/ci-local.sh`), so the whole workspace is checked from a Mac or Linux host; nothing is linked or run, so Windows test execution stays a CI job. This repository's `[verify]` gate runs `scripts/check-windows.sh --skip-if-unavailable` before a draft is built, so a Windows-only compile error (such as `dead_code` on a helper only `cfg(unix)` code calls) stops the draft instead of failing CI 20 minutes later. With `--skip-if-unavailable`, a machine without `rustup` or the Windows target prints a loud `SKIPPED` line and the gate passes; without the flag the script exits 2 there. You can also run it before opening a PR that touches `cfg(unix)`/`cfg(windows)` code, paths or process handling.

**Diagnosing and fixing health issues:** `ta doctor --fix` lists every fixable finding once, each with a stable id, and then acts on that same list. The count in "Found N issue(s)" is the number of prompts you are asked, and applying one fix never reorders the others.

```bash
ta doctor --fix
# Found 2 issue(s):
#
# [warn] (id: secrets) 1 control-plane secret(s) are inside the project tree, reachable by any agent
#        /work/app/.ta/credentials.key (the credential vault's encryption key)
#   Fix: move them to the TA state directory (each copy is verified before the old one is removed)
#
# [warn] (id: vcs-gitignore) 2 .ta/ path(s) exist but are not ignored by version control
#   Fix: ta setup vcs (refreshes the TA block of .gitignore in place)
#   Rewrites: .gitignore (tracked by git)
#
# Apply fix for secrets? [y/N]: y
# Apply fix for vcs-gitignore? [y/N]: n
# Summary: 2 found, 1 applied, 1 skipped, 0 failed.
```

For scripts, name what you want instead of piping answers:

```bash
ta doctor --fix --dry-run                      # list the findings and what would change; change nothing
ta doctor --fix --yes                          # apply every non-destructive fix
ta doctor --fix --only secrets,vcs-gitignore   # apply exactly these ids, no prompts
```

- **Destructive fixes are never part of `--yes`.** Fixes that delete staging directories (`orphan_staging`, `stale_failed_goals`, `stale_pr_ready`, `disk_staging`, `disk_free`) need their own id: `ta doctor --fix --only orphan_staging`. `--yes` lists them as "not applied" with the exact command.
- **Tracked files are named.** A fix that rewrites a file your VCS tracks (`PLAN.md`, `.gitignore`, `.vscode/settings.json`) prints that file, marked "tracked by git", before it runs.
- **No terminal, no guessing.** If standard input is not a terminal and you gave neither `--yes` nor `--only`, TA prints the findings and the exact commands, changes nothing and exits non-zero.
- **Manual findings** (for example plaintext `*.cred` files) are listed but not counted or prompted, because TA has no safe automatic fix for them.

**Orphaned plan-phase claims.** `ta doctor` warns about every phase `PLAN.md` marks `in_progress` while no live goal holds it, and shows the exact `PLAN.md` lines (with line numbers) the fix would change. `ta doctor --fix` then offers, for each one, to reset the phase to `pending`, or, when it is an ad-hoc `v0.0.0.N` stub with nothing under its heading but the inserted-goal note, to remove the stub. Nothing is changed until you confirm (or pass `--yes` or `--only orphaned-phase-<id>`). To release one claim by hand, run `ta plan reset <phase>`.

**Build output and local snapshots.** `ta doctor` lists every Cargo `target/` directory under the project and its goal staging copies, largest first, with its size and how many days it has been idle. Those idle for 7 days or more are offered with the exact command to remove each: `ta doctor --remove-target <path>`. Doctor removes only what you name, and only a directory it listed: any other path is refused and nothing is removed. Removing `target/` is safe; the next build recreates it. On macOS, deleted space does not come back to `df` while a local APFS snapshot still references it, so doctor warns when `tmutil listlocalsnapshots /` shows snapshots and prints `tmutil thinlocalsnapshots / 10000000000 4` to ask macOS to free about 10 GB.

**A phase claim that blocks `ta run`.** A claim held by the daemon for a goal that no longer exists or has ended is released automatically the next time anyone claims that phase (a claim whose goal has not started yet is trusted for 10 minutes). `ta plan reset <phase>` also releases the daemon's claim when the phase is missing from `PLAN.md`, and says whether it released a claim, found none, or could not reach the daemon.

Stale-draft cleanup calls the same logic as `ta draft close --stale` directly (not a subprocess). It only closes drafts already in `Approved`/`PendingReview` status that are older than `gc.stale_threshold_days`, and it is gated like every other `--fix` action (the `stale_drafts` id).

For cron jobs, `ta doctor --fix --yes` applies the non-destructive fixes; add `--only <id>` for a destructive one you have reviewed.

**Health signals in Studio:** The Studio web UI shows an ambient alert bar at the top that polls for health issues every 30 seconds. The Health tab lists all current signals and has a **"Run cleanup"** button that applies all fixes automatically.

**Health signals in CLI output:** `ta status` shows a Health block with any active signals. `ta run` prints warn/crit signals as a pre-flight banner before launching an agent. `ta draft view` appends warn/crit signals as a footer so you see issues before applying a draft.

**Plugin crash loops:** When the Discord listener crashes repeatedly, `ta doctor` diagnoses the root cause instead of pointing you at raw log files:

```
[warn] Plugin crash loop  ta-channel-discord crashed 7x consecutively.
                          Cause: stale PID file is blocking every restart attempt.
       Remove the stale PID file: `ta doctor --fix` or `rm .ta/discord-listener.pid`
       `ta doctor --fix` will remove stale PID files and clean up crash state.
```

The daemon captures the last 10 lines of the plugin's stderr on each crash. Known patterns diagnosed automatically:

| Pattern in stderr | Diagnosis | Fix |
|---|---|---|
| "already running (PID …)" | Stale PID file from a previous crash | `ta doctor --fix` removes the file |
| "environment variable … not set" | Missing `TA_DISCORD_TOKEN` or `TA_DISCORD_CHANNEL_ID` | Set the env var, `ta daemon restart` |
| "unauthorized" / "invalid token" | Bad or revoked Discord bot token | Update `TA_DISCORD_TOKEN`, `ta daemon restart` |
| "connection refused" / "timed out" | Network or firewall issue | Check connectivity, `ta daemon restart` |

Run `ta doctor --fix` to remove stale PID files and clear crash state in one step.

### Intelligent Status Dashboard

Running `ta` with no arguments (or `ta status`) shows the unified project dashboard. Items are prioritized: urgent issues first, then active work, then recent completions, then suggested next actions.

```bash
ta             # equivalent to ta status
ta status      # same
ta status --deep  # adds daemon health, disk usage, pending questions, recent events
```

Example output:
```
╭─ myproject (ta v0.13.1-alpha.6)
│  Next phase: v0.13.2 — MCP Transport Abstraction
│
│  ⚠ URGENT
│    1 draft(s) awaiting your review
│    → `ta draft view abc12345` to review
│
│  Active agents: 1
│    [42m] running — "Implement v0.13.1.6"  [b4953528]
│
│  Goals: 1 active  1 pending drafts  47 total
│
│  Suggested next:
│    `ta draft view abc12345` — review pending draft
╰─
```

The `--deep` flag adds daemon health, disk usage, pending interaction questions, and recent events.

### Daemon Health

Self-check the daemon's API, event system, plugins, disk space, and goal process liveness:

```bash
ta daemon health
```

### Running Several Projects

Each project has its own daemon, and each daemon needs its own port. TA keeps them apart so one project can never shut down another's daemon.

**Ports.** A project without an explicit `[server] port` in `.ta/daemon.toml` gets a port from 7700 to 7799, derived from its project id. `ta daemon start` checks the port is free (moving to the next free one if not) and records the choice in `.ta/daemon.toml`, so the CLI, the MCP gateway, the Discord listener and the editor plugins all use the same port. Pin a port yourself by setting it; an explicit port, including 7700, is never changed:

```toml
# .ta/daemon.toml
[server]
port = 7700
```

If every port in the range is taken, or an explicit port is held by a process that is not a TA daemon, `ta daemon start` stops with the project, the port and the fix.

**Which daemon is this?** `/health` and `/api/status` report the daemon's `project_root` and `pid`. `ta daemon start`, `stop` and `restart` compare it with the current project's canonical path. If another project's daemon holds the port you are about to use, TA refuses and changes nothing:

```
Refusing to restart the daemon: port 7700 is held by the daemon for /work/other (pid 4242), not by this
project (/work/app), whose configured port is 7700. Nothing was stopped or started. To check or stop that
daemon, run `ta daemon status` or `ta daemon stop` from /work/other. TA never stops another project's
daemon from here. To run this project's own daemon, set `[server] port = <a free port>` in
/work/app/.ta/daemon.toml (ports 7700-7799 are free to use) or remove the explicit port there ...
```

There is no flag to override this. To stop that daemon, run `ta daemon stop` from its own project. `ta daemon status` says so when the port is held by a different project's daemon.

**Waiting on work.** `ta daemon restart` waits for running goals and names them, with the project:

```
Restarting the daemon for project /work/app (port 7742, pid 31751).
Checking for active work in the daemon for project /work/app (http://127.0.0.1:7742) before restart...
  Waiting in project /work/app: 1 running goal: goal c5ee0b0a "Fix the parser" (see `ta goal status c5ee0b0a`) (28s remaining before timeout). Use `ta daemon restart --force` to interrupt it.
```

**Editors.** The VS Code and Neovim plugins read the open project's `.ta/daemon.pid` (then `.ta/daemon.toml`) unless you set `ta.daemonUrl` / `daemon_url` yourself. The Discord listener the daemon starts is told the daemon's own URL through `TA_DAEMON_URL`.

### Draft Follow-Up (PR Iteration)

After `ta draft apply` creates a PR, iterate on it without creating a new staging copy:

```bash
# Lightweight follow-up on an existing PR branch
ta draft follow-up <draft-id>

# Auto-fetch CI failure logs and inject as agent context
ta draft follow-up <draft-id> --ci-failure

# Auto-fetch PR review comments as agent context
ta draft follow-up <draft-id> --review-comments

# Provide custom guidance
ta draft follow-up <draft-id> --guidance "Fix the auth test"
```

### PR Lifecycle

Track PRs created by TA:

```bash
# Show PR status for a specific draft
ta draft pr-status <draft-id>

# List all open PRs created by TA
ta draft pr-list
```

### PR CI Failure Recovery

When a PR's CI checks fail, TA can surface the failure and fix it automatically.

**Check CI status:**

```bash
# Poll check status and print a table (exits non-zero on failure)
ta pr checks <shortref>

# Examples
ta pr checks 2159d87e          # by goal shortref (first 8 chars of goal ID)
ta pr checks 2159d87e/01       # by draft shortref/seq
```

The `<shortref>` accepts the same formats as `ta draft view`: goal shortref, draft shortref/seq, draft ID prefix, or goal/draft title substring.

On failure, the command prints the failing checks and exits non-zero, making it usable in scripts:

```
=== CI Checks: My PR title ===

Draft:   2159d87e
Branch:  feature/add-auth
PR:      https://github.com/org/repo/pull/42
State:   OPEN

CHECK                                      STATUS   DETAILS
------------------------------------------------------------------------------------------
Windows Build                              FAIL     https://github.com/...
Clippy                                     PASS     https://github.com/...

Result:  1/2 passed, 1 failed

Failed checks:
  - Windows Build

To fix automatically:  ta pr fix 2159d87e
```

**Fix CI failures automatically:**

```bash
# Fetch failure logs, spawn micro-fix agent, push fix to PR branch
ta pr fix <shortref>

# Commit the fix locally but don't push (review before pushing)
ta pr fix <shortref> --no-push

# Set up workspace without launching the agent
ta pr fix <shortref> --no-launch
```

`ta pr fix` performs the full recovery loop in one command:
1. Fetches the failing check logs from the PR.
2. Writes a scoped context file (`.ta/pr-fix-context.md`) with the error log and instructions constraining the agent to only touch files mentioned in the error — PLAN.md and unrelated files are explicitly off-limits.
3. Checks out the existing PR branch and launches the agent.
4. After the agent exits, commits and pushes to the PR branch so CI re-runs automatically.

**Event routing for CI failures:**

`ta pr checks` emits a `pr_check_failed` event when checks fail. This event can be routed to Slack, Discord, or email via `.ta/event-routing.yaml`:

```yaml
responders:
  - event: pr_check_failed
    strategy: notify          # default: send notification to configured channels
    # Or spawn an agent automatically:
    # strategy: agent
    # agent: claude-code
    # prompt: "Run ta pr fix to address the failing CI checks."
```

The event carries the PR URL, branch, failing check names, and goal title — enough context for any notification channel to render a useful alert.

### Merging a PR and Syncing Main

After `ta draft apply --submit` creates a PR, complete the loop with `ta draft merge` or `ta draft watch`:

```bash
# Merge the PR immediately and sync local main
ta draft merge <draft-id>

# Poll until the PR merges (useful with auto_merge + CI gates), then sync
ta draft watch <draft-id>

# Or combine apply + watch into one command:
ta draft apply <draft-id> --submit --watch
```

**Auto-merge and a moving `main`.** Auto-merge only merges a PR that is up to date with its target. If `main` moves after the PR is opened, GitHub reports the PR as `BEHIND` and it would wait forever. When auto-merge is enabled, TA checks once and, if the PR is behind, runs `gh pr update-branch`. `ta draft watch` repeats the check on every poll and prints `PR <n> was behind its target branch: branch updated, so auto-merge can proceed.` when it acts. If the update fails (for example a merge conflict), the message says why, and you can run `gh pr update-branch <n>` yourself. This needs `gh`.

`ta draft merge` calls `gh pr merge --auto` (or the configured merge strategy) then runs `ta sync` to fast-forward your local branch. `ta draft watch` polls every 30 seconds (configurable with `--interval`) until the PR state is `merged`, then syncs automatically.

After a successful merge, the goal transitions to `Merged` state — visible in `ta goal list`.

For Perforce, `ta draft merge` submits the shelved changelist (`p4 submit -c <CL>`) and `ta draft watch` polls the changelist state.

### Plan Intelligence

Edit the plan directly from the CLI without manual PLAN.md editing:

```bash
# Add an item to a phase
ta plan add-item "Add retry logic" --phase v0.11.3

# Move an item between phases
ta plan move-item "Add retry logic" --from v0.11.3 --to v0.11.4

# Discuss where a topic fits
ta plan discuss "webhook support"

# Create a new phase
ta plan create-phase v0.11.3.1 "Webhook Support" --after v0.11.3
ta plan create-phase v0.11.3.1 "Webhook Support" --goal "Add webhook delivery for events"
```

### Plugin Lifecycle

Monitor installed channel plugins:

```bash
# Show plugin health and version info
ta plugin status

# View plugin stderr logs
ta plugin logs discord
ta plugin logs discord --follow
```

### Project Manifest & Plugin Registry

Declare your project's plugin requirements in `.ta/project.toml` so that `ta setup resolve` installs everything automatically:

```toml
[project]
name = "my-project"
description = "My TA-managed project"

[plugins.discord]
type = "channel"
version = ">=0.1.0"
source = "registry:ta-channel-discord"
env_vars = ["DISCORD_BOT_TOKEN"]

[plugins.custom-webhook]
type = "channel"
version = ">=0.2.0"
source = "path:./plugins/custom-webhook"
required = false
```

Resolve and install all declared plugins:

```bash
# Interactive mode — installs missing plugins, warns about env vars
ta setup resolve

# CI mode — fails hard on missing plugins or env vars
ta setup resolve --ci

# Show plugin status (installed vs required)
ta setup show --section plugins
```

Plugin source schemes:
- `registry:<name>` — download from the TA plugin registry (cached in `~/.cache/ta/registry/`)
- `github:<owner/repo>` — download from GitHub releases
- `path:<local-path>` — build from local source (auto-detects Rust, Go, Make)
- `url:<download-url>` — direct tarball download with SHA-256 verification

The daemon enforces plugin requirements on startup. If a required plugin is missing or below `min_version`, the daemon attempts auto-setup. If that fails, it refuses to start with a clear error pointing to `ta setup resolve`.

### Goal List Filtering

By default, `ta goal list` shows active goals plus any `Failed` goals that still have a staging directory (recoverable work):

```bash
# Active goals + recoverable failed goals (default)
ta goal list

# All goals including completed/failed/applied
ta goal list --all

# Filter by specific state
ta goal list --state running
```

Failed goals with staging appear with a warning marker and a recovery hint:

```
TAG              TITLE                  STATE
auth-fix-01      Fix OAuth token...     failed [⚠ recoverable]

Run 'ta goal recover <id>' to inspect and recover work from staging.
```

When zombie goals are detected (Running + dead PID), a footer prompts cleanup:

```
⚠ 2 zombie goal(s) found. Run 'ta goal gc' to clean up.
```

### Recovering a Failed Goal

If a goal's agent was interrupted (OOM, watchdog timeout, system lock-up), the staging directory may contain complete or partial work:

```bash
# Inspect the failed goal — shows last agent checkpoint and staging contents
ta goal recover <goal-id>

# The recover UI offers:
#   1) Rebuild draft from staging (re-runs ta draft build)
#   2) Inspect staging directory
#   3) Abandon (purge staging)
```

The agent progress journal (`.ta/ta-progress.json` in staging) shows what the agent completed before the crash:

```
Last checkpoint: 'tests_pass' at 12:43 — agent may have finished before crash.
Checkpoints:
  [12:40] compiled — cargo build --workspace passed
  [12:43] tests_pass — 847 tests passed
```

### Rebuilding a Draft After Review

Review happens after a goal reaches `pr_ready` — so what do you do when review turns up a small issue? You don't need a new goal run. As long as the goal's staging workspace still exists, you can fix it directly and rebuild:

```bash
# Draft is at pr_ready (or approved) and review found a small bug.
cd <staging-workspace-path>       # shown by `ta goal status <goal-id>`
# ...edit the file(s) that need fixing...

ta draft build --goal <goal-id>   # or: ta draft build --latest
```

This re-diffs the staging workspace against the source directory and produces a new draft, exactly like the first build. The old draft is marked `superseded` rather than silently discarded, and the new draft records where it came from:

```bash
$ ta draft view <goal-id>
Draft: a7b38384/2 · test-rebuild-01
Status: pending_review
Rebuilt from: pr_ready state at 2026-08-18 09:12:03 (supersedes a7b38384-...-first-draft-id)
  — this diff may include edits made directly to staging, not just agent-authored changes.
Goal: Fix auth bug
...
```

That `Rebuilt from:` line is a trust-boundary marker, not a warning to ignore: it tells the reviewer this draft's diff may contain human edits to staging (yours), not only agent output, since the agent process had already exited by the time the goal reached `pr_ready`/`approved`. It never blends silently with a normal agent-authored draft.

**What states support a rebuild:**
- `running` / `finalizing` — the normal case (agent still working, or just exited).
- `pr_ready` / `approved` — a draft already exists; rebuilding re-diffs the same staging workspace and supersedes the old draft. Rebuilding from `approved` sends the goal back to `pr_ready`, since the new diff is no longer exactly what was approved.

**What doesn't:** a goal that has moved past the rebuild window (`applied`, `merged`, `completed`, `denied`, `failed`) gets a clear error explaining that further changes need a follow-up goal (`ta run --follow-up`) — distinct from the error you get if the staging workspace itself has been torn down (e.g. after `ta goal purge`), which tells you there's nothing left to rebuild from. Before this, both cases produced the same dead-end message ("must be running or finalizing to build draft"), and the only recovery was a manual `git worktree` copy-out entirely outside TA.

### Goal Purge

Remove old goal records and their staging directories in bulk:

```bash
# Preview what would be purged (dry-run)
ta goal purge --state applied,denied --older-than 30d --dry-run

# Purge terminal goals older than 30 days
ta goal purge --state applied,denied,closed --older-than 30d

# Purge a specific goal by ID
ta goal purge --id <goal-id>
```

`ta goal purge` refuses to remove active goals (`Running`, `PrReady`, `UnderReview`). Each purged goal generates an audit record in `goal-audit.jsonl`.

### Goal Tags

Every goal has a human-friendly tag (e.g., `fix-auth-01`, `shell-routing-02`) that replaces UUIDs in all display contexts. Tags are auto-generated from the goal title with an auto-incrementing sequence number:

```bash
# View goal status by tag instead of UUID
ta goal status fix-auth-01

# Draft commands also accept tags
ta draft view fix-auth-01
ta draft apply fix-auth-01

# Goal list now shows TAG, DRAFT, and VCS columns
ta goal list
#  TAG                    TITLE                     STATE          DRAFT        VCS
#  shell-routing-01       Shell agent routing...    applied        applied      PR #166 (open)
#  fix-auth-01            Fix OAuth token...        running        —            —
```

Override the auto-generated tag with `--tag`:

```bash
ta run "Fix the auth bug" --tag fix-auth
```

### Goal Start State

For a git project, every goal records the commit it started from, so you can tell exactly what code the agent saw:

```bash
ta goal status fix-auth-01
#  ...
#  Start:    3f9c2a1d5b7e8c0a4d6f1b2e9a7c3d5e8f0a1b2c on main

ta goal status fix-auth-01 --json | jq '{start_commit, start_branch, start_dirty}'
```

- `start_commit` is the full SHA of `HEAD`, `start_branch` the checked-out branch (absent on a detached `HEAD`).
- If tracked files had uncommitted changes when the goal started, `ta goal status` adds a line: "this goal started from uncommitted changes and cannot be replayed exactly". Untracked files do not count. Commit or stash first when you want a replayable goal.
- Projects that are not git (Perforce, SVN, no VCS) record nothing, and `ta run` prints a one-line note saying so. Goals created before this existed show "not recorded".
- When you launch with `--objective-file`, the file's contents are stored on the goal (`objective_file_content` in `--json`), so the original prompt survives later edits to the file.
- Only repository facts are recorded. Environment variables and secrets never are.

### VCS Post-Apply Tracking

After `ta draft apply --git-commit --push --review`, TA tracks the PR lifecycle:

```bash
ta goal status fix-auth-01
#  Tag:      fix-auth-01
#  ...
#  --- Draft ---
#  Draft ID: 34b31e89-...
#  Status:   applied
#  Files:    8
#  --- VCS ---
#  Branch:   ta/fix-the-auth-bug
#  PR URL:   https://github.com/org/repo/pull/42
#  PR:       #42 (open)
```

The `ta draft list` default view now includes recently-applied drafts (< 7 days) and any draft with an open PR. This prevents the "no active drafts" false negative that previously hid in-progress PRs.

### Auto-Merge

Enable GitHub auto-merge after PR creation:

```toml
# .ta/workflow.toml
[submit.git]
auto_merge = true
```

When enabled, `gh pr merge --auto --squash` runs automatically after `gh pr create`.

### Daemon Command Heartbeat

Long-running commands dispatched through the daemon emit periodic heartbeat messages to prevent the shell from appearing frozen:

```
[heartbeat] still running... 10s elapsed
[heartbeat] still running... 20s elapsed
```

Configure the interval in `.ta/daemon.toml`:

```toml
[operations]
heartbeat_interval_secs = 10   # default: 10
```

### Goal Lifecycle Structured Logging

TA emits structured `tracing` log events at every major goal lifecycle milestone, making it easy to diagnose stuck agents, slow builds, or missed state transitions using your existing log aggregation tools.

Key log events emitted during a goal run:

| Event | Fields | When |
|-------|--------|------|
| `CLAUDE.md inject started` | `goal_id`, `staging`, `target_file` | Before CLAUDE.md is written to staging |
| `CLAUDE.md inject complete` | same | After successful inject |
| `Launching agent` | `goal_id`, `agent`, `staging` | Just before the agent process spawns |
| `Goal started — alias registered for output relay` | `goal_id`, `pid` | When sentinel is detected in agent output |
| `Goal state-poll task started` | `goal_id`, `initial_state` | When the background state watcher starts |
| `Goal state transition` | `goal_id`, `from`, `to` | On every state change |
| `Draft detected for goal` | `goal_id`, `draft_id`, `artifact_count` | When a draft is first built |
| `Goal still running` | `goal_id`, `elapsed_secs`, `state` | Periodically (default: every 5 minutes) |
| `Agent exited` | `goal_id`, `exit_code`, `elapsed_secs` | When the agent process terminates |
| `Files changed in staging workspace after agent exit` | `goal_id`, `changed_files` | After agent exits |

To see these logs, run the daemon with `RUST_LOG=info ta daemon start`.

#### Configuring the periodic "still running" log

By default, a structured log is emitted every 5 minutes for any in-flight goal. Configure this in `.ta/daemon.toml`:

```toml
[operations]
goal_log_interval_secs = 300   # default: 300 (5 minutes); set higher to reduce log volume
```

#### Daemon startup recovery

When the daemon starts, it scans for goals left in `running` or `pr_ready` state from before a restart and immediately resumes state-poll tasks for them. This ensures no notifications are missed across daemon restarts.

### Auto-Approval Policy

Configure policy-driven draft auto-approval in `.ta/policy.yaml`:

```yaml
defaults:
  auto_approve:
    drafts:
      enabled: true          # master switch (default: off)
      auto_apply: false      # also apply changes after approval
      git_commit: false       # create git commit if auto-applying
      conditions:
        max_files: 5          # only small changes
        max_lines_changed: 200
        allowed_paths:        # only safe paths
          - "tests/**"
          - "docs/**"
        blocked_paths:        # never auto-approve these
          - ".ta/**"
          - "**/main.rs"
        require_tests_pass: false
        require_clean_clippy: false
```

When `auto_apply: true` is set, auto-approved drafts are also applied to the source directory automatically — no manual `ta draft apply` step required. If `git_commit: true` is also set, a commit is created after auto-apply.

When `require_tests_pass` or `require_clean_clippy` is enabled, TA runs verification commands (`cargo test`, `cargo clippy`) in the staging workspace before auto-approving. If any verification step fails, the draft falls through to human review instead of being auto-approved.

**Verification runs in the OS sandbox.** The commands run agent-written code (tests, `build.rs`, proc macros), so TA confines them with the same sandbox it uses for agents:

- Writes are limited to the goal's staging directory and a private scratch directory; nothing under your real project or `.ta/` is writable.
- Credential stores under your home (`~/.ssh`, `~/.aws`, `~/.config/ta`, keychains), the TA state directory and your real project source are unreadable. On macOS the rest of your home is unreadable too, except the Rust toolchain (`~/.cargo`, `~/.rustup`).
- The environment is reduced to `PATH`, locale and toolchain variables; `HOME` and `TMPDIR` point at the scratch directory. Tokens, cloud credentials and `TA_*` variables are not passed.
- **The network is blocked unless you name the hosts.** If your test or lint command has to download dependencies, list exactly the hosts it needs in `verify_allow_hosts` (default: empty, no network). The entries are the same as an agent's `allowed_hosts`: `host`, `*.suffix` (subdomains only, not the bare domain) and `host:port`, port 443 unless given. A bare `*` is rejected when the policy is read, with a message saying so: verification never gets an open network. The command cannot open a socket to anything but TA's per-goal egress proxy; the proxy tunnels only the listed hosts and refuses everything else (loopback, link-local and private-metadata addresses included, even if listed). Each refusal is written to the goal's audit file `<TA state dir>/sandbox/egress/verify-<goal>-<run>.jsonl` and appended to the failure output as `TA egress proxy refused: host:port; add them to verify_allow_hosts`, so you can see what to add. The proxy is set through `HTTPS_PROXY`/`HTTP_PROXY` (and `ALL_PROXY`), which `cargo`, `npm`, `pip`, `git` and `curl` honour. The old `verify_allow_network: true` is gone: the key is ignored, so list the hosts instead.
- The commands run without holding the gateway lock, so other tool calls keep being served.
- **Nothing the command starts outlives it.** TA tracks every process the command starts, including one that leaves the command's process group (`setsid`, `setpgid`, job control, a daemon). When the command ends, however it ends (exit, idle limit, absolute ceiling), all of them are killed and a final sweep checks for stragglers. A command that exits 0 but leaves a process running is a failed verification, not a pass: the draft goes to human review and the reason names the processes that were still running. On Linux with bubblewrap the PID namespace also ends every process with the command; on macOS and under the Landlock-only fallback the tracker is the only mechanism, and a process that clears its environment, leaves the staging directory and is created between two samples can still escape it. On Windows the Job Object already kills the whole tree, so nothing extra runs.
- **A command is stopped for lack of progress, not for taking long.** It is killed, with everything it started, only after `verify_idle_timeout_secs` (default 300) with no progress: no bytes on stdout/stderr and no file changes in its scratch directory or the staging `target/` directory (so a silent, long `cargo test` compile that keeps writing artifacts is left alone). `verify_max_secs` (default 3600) is an absolute backstop for a command that never stops producing output; it is not the primary control. Either limit counts as a failed verification: the draft goes to human review with a reason that says which limit fired and the last 4 KB of output. While a command runs, the daemon log gets a status line every 30 seconds (command, elapsed time, age of the last progress).
- The old `verification_timeout_secs` key is still read, as `verify_idle_timeout_secs`; it no longer means a wall-clock limit.
- **Rust projects work without network access in the sandbox.** When the staging directory has a `Cargo.toml` and `Cargo.lock`, TA first runs `cargo vendor --locked` outside the sandbox (downloads only: no build script, proc macro or test runs) with your normal environment (`HOME`, proxy and certificate settings, Cargo and rustup variables), under the same idle limit. The sandboxed command then gets a scratch `CARGO_HOME` whose `config.toml` replaces crates.io (and git sources) with that vendor directory, plus `CARGO_NET_OFFLINE=true`; the Rust toolchain stays read-only. If the prefetch fails (no network, private registry without credentials) or the goal changed `.cargo/config.toml` or `rust-toolchain*`, the verification command is not run, auto-approve is declined, and the reason names the failed `cargo vendor` command. Fix the access, vendor the dependencies into your project, or set `verify_prefetch: false` (then the command must work against a pre-populated, offline cache or `verify_allow_network`). Non-Rust projects are unaffected.
- **On Windows the commands run in an AppContainer under a Job Object**, the same mechanism as an agent launch. The container can write only to staging and the scratch directory, and can read the Rust toolchain (`%CARGO_HOME%\bin`, `registry` and `git`, `%RUSTUP_HOME%`, plus the per-user Python and npm directories when they exist) and whatever Windows lets every AppContainer read (`C:\Windows`, `C:\Program Files`). It gets no access entry on your credential stores, the TA state directory or your real project, and no network. The environment is exactly the scrubbed one above (nothing is inherited from TA): `PATH` (case-insensitive, so `Path` works), `SystemRoot`, `COMSPEC`, `PATHEXT`, the Visual Studio and Windows SDK variables a build needs, and `HOME`, `USERPROFILE`, `TEMP`, `TMP`, `APPDATA` and `LOCALAPPDATA` inside the scratch directory. On idle timeout, at the absolute limit and when the command finishes, the Job Object kills the whole process tree. Access entries added for the run are removed when it ends, also after a failure; a crash of TA mid-run leaves them recorded for `ta doctor --fix`.
- **On Windows the command is a `cmd.exe` command line.** TA runs it as `cmd.exe /D /S /C "<command>"`, so write `test_command` for `cmd.exe`: one line, steps joined with `&&` (for example `cargo test --workspace && cargo clippy -- -D warnings`), or call a `.cmd` script that is in staging. A command with a line break is refused with a message saying so, because `cmd.exe` would run only its first line. Unix hosts keep `sh -c`. Windows PowerShell started from the command runs, but inside the verification sandbox it does not auto-load its cmdlets: start the script with `Import-Module Microsoft.PowerShell.Utility` (or use `cmd.exe` built-ins).
- **Windows status.** Verification no longer declines on Windows when the AppContainer can be set up. It has not been run on a real Windows host yet: the Windows-only conformance tests (`cargo test -p ta-runtime --test windows_conformance`, with `TA_REQUIRE_SANDBOX_CONFORMANCE=1`) must pass on one first, and until then treat the behaviour as unverified. Granting and removing access on a very large staging tree (a big `target/`) can take a while before the command starts and after it ends; that time is not counted against the idle limit. If the container cannot be set up (no AppContainer support, a staging path that cannot be resolved, a grant that fails) the commands are not run and the reason says what to check; the Job Object alone cannot confine files or the network, so it is not used.

```yaml
        require_tests_pass: true
        test_command: "cargo test --workspace"
        verify_idle_timeout_secs: 900   # no progress for 15 minutes => killed
        verify_max_secs: 7200           # absolute backstop
        verify_prefetch: true           # default
        verify_allow_hosts: []          # default: no network; e.g. ["crates.io", "*.crates.io"]
```

If the host has no usable sandbox, or on Windows the container cannot be set up, the commands are not run and the draft goes to human review with the reason. To run them anyway, as your user with your full environment and network, set `verify_unsandboxed: true`; TA logs a warning each time. Only do this for code you trust.

A per-agent override under `agents.<name>.auto_approve` keeps the project's `test_command` and `lint_command` unless it sets its own, can only narrow `verify_allow_hosts` (the result is the hosts both lists allow, so an override can never add a host, and an override that lists none gets no network), can never enable `verify_unsandboxed`, can lower but never raise `verify_idle_timeout_secs` and `verify_max_secs`, and can switch `verify_prefetch` off but never on. **On Windows a non-empty `verify_allow_hosts` is declined**: the AppContainer cannot be limited to the proxy, so the commands are not run and the draft goes to human review with a reason that says so (the network was not opened instead); empty the list there.

All auto-approval decisions are recorded in the audit log with an `auto_approval` action, including which conditions were evaluated and whether verification passed.

To force human review regardless of policy (e.g., for sensitive changes), pass `--require-review` on apply:

```bash
ta draft apply <draft-id> --require-review   # Bypasses auto-approve policy
```

Dry-run auto-approval evaluation:

```bash
ta policy check <draft-id>    # Shows condition-by-condition evaluation
ta policy show                # Show resolved policy document
```

Per-agent overrides can tighten (never loosen) conditions:

```yaml
agents:
  codex:
    security_level: open
    auto_approve:
      drafts:
        enabled: true
        conditions:
          max_files: 3        # tighter than project default
```

### Decision Gate Auto-Approval Thresholds

**The Decision gate is a standalone crate.** As of v0.17.10, the `decide()` function and its `DecisionInput`/`DecisionThresholds`/`Decision` types below live in [`Trusted-Autonomy/decision-gate`](https://github.com/Trusted-Autonomy/decision-gate), a public, offline, dependency-light Rust crate — TA's own crates depend on it rather than carrying an in-tree copy. It's the one gate every Write → Review → Decision → Commit/Reject pipeline in TA calls, and it's reusable outside TA for the same purpose — see the crate's README for the full policy and API.

Separate from the condition-based policy above, `ta draft apply` also runs every `PendingReview` draft through a shared **Decision gate** whenever a supervisor review is present. This is what decides whether "apply implies approval" (`[draft] approval_required = false`, the default single-author flow) is actually safe for *this* draft, based on the supervisor's verdict, its confidence, and the draft's risk score — not just a blanket yes.

Configure the thresholds in `.ta/workflow.toml`:

```toml
[draft.auto_approval]
min_confidence = 0.7      # below this, escalate to a human instead of auto-approving
max_risk_score = 40       # above this (but below escalate_risk_score), rework instead of commit
escalate_risk_score = 75  # at or above this, always escalate regardless of verdict
```

How it routes:
- Supervisor verdict `block` → always **Reject** (never overridden by confidence or risk).
- Risk score at or above `escalate_risk_score` → always **Escalate** to a human.
- Verdict `warn` → **Rework** if confidence is sufficient, otherwise **Escalate**.
- Verdict `pass` → **Commit** (auto-approve) unless risk is elevated (**Rework**) or confidence is too low (**Escalate**).

Only **Commit** proceeds without a human. If the gate withholds approval, `ta draft apply` errors with the gate's reasoning and points you at `ta draft approve <id>`:

```
Draft "..." cannot be auto-approved on apply: the Decision gate returned Escalate
(supervisor verdict Warn, confidence 0.45, risk score 20).

Run `ta draft approve <id>` after review, then re-run `ta draft apply <id>`.
(Adjust `[draft.auto_approval]` thresholds in workflow.toml to change this.)
```

The same gate also governs `advisor_security = "auto"`: an advisor may only fire `ta draft apply` without explicit human confirmation when its reported intent confidence is at least 80%. Below that, the advisor is told to ask the human directly.

### Per-Action Telemetry

Every Decision-gate evaluation is recorded to `.ta/telemetry.jsonl` — one JSON line per action, with cost, tokens, duration, confidence, risk score, and the resulting decision. View it per-goal with:

```bash
ta audit telemetry <goal-id>
```

```
Per-action telemetry for goal 9f2c4b1a-...:

  [Decision] draft apply gate — recorded 2026-07-06T18:04:21Z
    decision:   Commit
    confidence: 0.95
    risk_score: 10

1 action(s) total.
```

---

## Game Engine Projects

Use `ta init run --template` to onboard an existing game project. Templates are provided for Unreal Engine C++, Unity C#, and Godot — and any custom or proprietary engine can be onboarded with the generic template. Each template wires up [BMAD](https://github.com/bmadcode/BMAD-METHOD) (structured AI planning roles) and [Claude Flow](https://github.com/ruvnet/claude-flow) (parallel implementation) alongside TA governance.

| Engine | Template | Language |
|---|---|---|
| Unreal Engine 5 | `ta init run --template unreal-cpp` | C++ |
| Unity | `ta init run --template unity-csharp` | C# |
| Godot 4 | `ta init run --template godot-gdscript` | GDScript / C++ |
| Custom / other | `ta init run --template game-generic` | Any |

### Prerequisites

Install these once per machine — they are not bundled with TA:

**1. Claude Code (the `claude` CLI)**

```bash
# macOS / Linux
npm install -g @anthropic-ai/claude-code

# Windows (PowerShell)
npm install -g @anthropic-ai/claude-code
```

**2. Claude Flow MCP server**

```bash
npm install -g @ruvnet/claude-flow
```

Verify: `claude-flow --version`

**3. BMAD — install machine-locally, NOT inside your game project**

BMAD is a collection of markdown persona prompts. Install it once to a home directory location. **Do not clone it into your Perforce depot or game repo** — it is a tool, not project source.

```bash
# macOS / Linux
git clone https://github.com/bmadcode/BMAD-METHOD ~/.bmad

# Windows (PowerShell — run from your user home directory)
git clone https://github.com/bmadcode/BMAD-METHOD "$env:USERPROFILE\.bmad"
```

TA stores the path in `.ta/bmad.toml` (set automatically by `ta init run --template`). You can override it with the `TA_BMAD_HOME` environment variable:

```bash
# If you cloned BMAD somewhere else
export TA_BMAD_HOME=/path/to/bmad   # Unix
$env:TA_BMAD_HOME = "C:\tools\bmad"  # Windows PowerShell
```

**4. Anthropic API key**

```bash
export ANTHROPIC_API_KEY=sk-ant-...   # Unix
$env:ANTHROPIC_API_KEY = "sk-ant-..."  # Windows PowerShell
```

Add to your shell profile (`.zshrc`, `.bashrc`) or Windows user environment variables so it persists across sessions.

---

### Initialize a game project

Navigate to the root of your game project and run the template for your engine:

```bash
# Unreal Engine C++ (directory containing *.uproject)
ta init run --template unreal-cpp

# Unity C# (directory containing Assets/ and ProjectSettings/)
ta init run --template unity-csharp

# Godot 4 (directory containing project.godot)
ta init run --template godot-gdscript

# Custom or proprietary engine — prompts for source dirs, build command, and VCS
ta init run --template game-generic
```

This writes:

| File | Purpose |
|---|---|
| `.ta/bmad.toml` | Path to your machine-local BMAD install |
| `.ta/agents/bmad-*.toml` | PM, architect, dev, QA role configs referencing BMAD personas |
| `.ta/workflow.toml` | TA config with VCS adapter, verify commands, auto-approval policy |
| `.ta/policy.yaml` | Protects critical project files from accidental agent modification |
| `.ta/.taignore` | Excludes build artifacts from staging (Binaries/, Intermediate/, .godot/, etc.) |
| `.mcp.json` | MCP server entries for `ta` and `claude-flow` |
| `.ta/onboarding-goal.md` | First goal prompt — produces PRD, architecture doc, sprint stories |

Engine-specific policy protection defaults:

| Engine | Protected files |
|---|---|
| Unreal | `*.uproject`, `Build.cs`, `Config/DefaultEngine.ini`, `Config/DefaultGame.ini` |
| Unity | `ProjectSettings/*.asset`, `Packages/manifest.json`, `*.asmdef` |
| Godot | `project.godot`, `export_presets.cfg`, `*.gdextension` |
| Generic | Configured interactively during `ta init` |

> **VCS note**: None of these files need to go into your depot or repo. Add `.ta/`, `.mcp.json`, and `.ta/onboarding-goal.md` to `.p4ignore`, `.gitignore`, or equivalent if you prefer to keep them local to each developer machine.

---

### Run the discovery goal

After `ta init`, start the daemon and run the onboarding goal:

```bash
ta daemon start
ta run --objective-file .ta/onboarding-goal.md
```

The agent explores your codebase and writes planning documents. What it scans depends on the template:

| Engine | Scanned paths |
|---|---|
| Unreal | `Source/`, `Config/`, `*.uproject`, `Plugins/` |
| Unity | `Assets/Scripts/`, `ProjectSettings/`, `Packages/` |
| Godot | `*.gd`, `*.tscn`, `*.tres`, `project.godot` |
| Generic | Paths you configured during `ta init run --template game-generic` |

It always produces:
1. `docs/architecture.md` — module/scene/node graph, key classes, build targets
2. `docs/bmad/prd.md` — inferred product requirements from game logic and scene structure
3. `docs/bmad/stories/` — top 5 inferred feature areas as BMAD story stubs

Review and approve the draft:

```bash
ta draft list
ta draft view <id>
ta draft approve <id>
```

Once approved, the docs are in your workspace and you have a BMAD-ready project.

---

### Walkthrough: first feature from scratch

The full workflow is the same across all engines: init → discover → design → implement → QA → apply. The steps below use Unreal C++ as the example; Unity, Godot, and custom engine notes follow.

#### Unreal Engine C++

**Assumptions**: Unreal Engine 5.x, source or Launcher build, git or Perforce depot at project root, `ta` and `claude` both installed and on PATH, `ANTHROPIC_API_KEY` set.

#### Step 1 — Open your project root

Your project root is the folder containing `MyGame.uproject` (not the Engine folder). If you use Perforce this is your clientspec root for the game stream.

```bash
cd /path/to/MyGame
```

#### Step 2 — Initialize TA with the Unreal template

```bash
ta init run --template unreal-cpp
```

Expected output:
```
Created .ta/bmad.toml           (BMAD home: ~/.bmad)
Created .ta/agents/bmad-pm.toml
Created .ta/agents/bmad-architect.toml
Created .ta/agents/bmad-dev.toml
Created .ta/agents/bmad-qa.toml
Created .ta/workflow.toml
Created .ta/policy.yaml
Created .ta/.taignore
Created .mcp.json
Created .ta/onboarding-goal.md
```

If you installed BMAD somewhere other than `~/.bmad`, set `TA_BMAD_HOME` first:

```bash
export TA_BMAD_HOME=/path/to/BMAD-METHOD   # then re-run ta init run --template unreal-cpp
```

> **Perforce users**: Do *not* add all of `.ta/` to `.p4ignore` — only the runtime state paths inside it. The shared config files (`.ta/workflow.toml`, `.ta/policy.yaml`, `.ta/constitution.toml`, etc.) should go into the depot so your team shares them. Add `.mcp.json` and `ONBOARDING.md` to `.p4ignore`. See [Perforce (P4) Project Setup](#perforce-p4-project-setup) for the correct ignore block and Windows setup walkthrough.

#### Step 3 — Run the discovery goal

This is a one-time onboarding step. The agent reads your codebase and produces planning documents.

```bash
ta daemon start
ta run --objective-file .ta/onboarding-goal.md
```

The agent will take a few minutes. It will:
1. Walk `Source/`, `Config/`, and scan `*.uproject` for modules, plugins, and targets
2. Write `docs/architecture.md` — module graph, key classes, build dependencies
3. Write `docs/bmad/prd.md` — inferred product requirements from GameMode, levels, and feature flags
4. Write `docs/bmad/stories/` — top 5 inferred feature areas as BMAD story stubs

When the agent finishes, review and approve the draft:

```bash
ta draft list                 # find the draft ID
ta draft view <id>            # read the proposed docs
ta draft approve <id>         # accept and copy to your workspace
```

You now have `docs/architecture.md` and `docs/bmad/prd.md` in your project. The BMAD cycle can begin.

#### Step 4 — Pick a story and design it

Open `docs/bmad/stories/` and choose a story (or write your own in that folder). Then run the architect:

```bash
ta run "Design: <story title from docs/bmad/stories/story-01.md>" --agent bmad-architect
```

The architect will read the story stub and `docs/architecture.md`, then write:
- `docs/bmad/design/<story>.md` — technical design with module breakdown, class signatures, and interface contracts

Review the design draft before moving to implementation:

```bash
ta draft view <id>
ta draft approve <id>
```

#### Step 5 — Implement the story

```bash
ta run "Implement: <story title>" --agent bmad-dev
```

The dev agent reads the design doc and story, writes C++ in `Source/`, and calls `ta_pr_build` when done.

> **Compile check**: `ta init run --template unreal-cpp` sets up `verify_command` in `.ta/workflow.toml` to run `UnrealBuildTool` (or `msbuild`/`xbuild`) before the draft is approved. If the build fails, the agent is re-invoked with the error output to fix it before you ever see the draft.

Review the diff:

```bash
ta draft view <id>     # see every file changed
ta draft approve <id>  # or: ta draft deny <id> --reason "..."
```

#### Step 6 — Write tests with the QA role

```bash
ta run "Write tests for: <story title>" --agent bmad-qa
```

The QA agent writes Gauntlet/Automation test stubs in `Source/<Module>/Tests/`. Review and approve the same way.

#### Step 7 — Apply and commit

```bash
ta draft apply <id> --git-commit    # or --p4-submit for Perforce
```

This copies approved changes from staging to your real workspace and creates a commit (or CL). TA never touches your working files until you explicitly apply.

---

#### Unity C#

```bash
# 1 — Navigate to your Unity project root (contains Assets/ and ProjectSettings/)
cd /path/to/MyUnityProject

# 2 — Initialize
ta init run --template unity-csharp

# 3 — Run discovery (scans Assets/Scripts/, ProjectSettings/, Packages/)
ta daemon start
ta run --objective-file .ta/onboarding-goal.md
ta draft approve <id>

# 4–6 — BMAD design → implement → QA cycle
ta run "Design: <story>" --agent bmad-architect
ta run "Implement: <story>" --agent bmad-dev
ta run "Write tests for: <story>" --agent bmad-qa

# 7 — Apply
ta draft apply <id> --git-commit
```

The Unity verify command (set in `.ta/workflow.toml`) runs `dotnet build` or the Unity batch-mode compiler before any draft is approved, so you only ever see code that compiles.

---

#### Godot 4 (GDScript / C++)

```bash
# 1 — Navigate to your Godot project root (contains project.godot)
cd /path/to/MyGodotProject

# 2 — Initialize
ta init run --template godot-gdscript

# 3 — Run discovery (scans *.gd, *.tscn, *.tres, project.godot)
ta daemon start
ta run --objective-file .ta/onboarding-goal.md
ta draft approve <id>

# 4–6 — BMAD design → implement → QA cycle
ta run "Design: <story>" --agent bmad-architect
ta run "Implement: <story>" --agent bmad-dev
ta run "Write tests for: <story>" --agent bmad-qa

# 7 — Apply
ta draft apply <id> --git-commit
```

For GDExtension (C++) projects the dev agent writes `.cpp`/`.h` under the extension source directory. The verify command runs `scons` (or `cmake`) to confirm the extension compiles before the draft reaches you.

---

#### Custom or proprietary engine

```bash
# 1 — Navigate to your project root
cd /path/to/MyGame

# 2 — Initialize interactively; you will be prompted for:
#     - Source directories to scan
#     - Build/verify command (e.g. "make game" or "msbuild Game.sln")
#     - VCS type (git, perforce, or none)
#     - Files to protect from accidental modification
ta init run --template game-generic

# 3–7 — same discovery → design → implement → QA → apply cycle as above
ta daemon start
ta run --objective-file .ta/onboarding-goal.md
ta draft approve <id>
ta run "Design: <story>" --agent bmad-architect
ta run "Implement: <story>" --agent bmad-dev
ta draft apply <id>
```

For engines with proprietary build systems, set the verify command in `.ta/workflow.toml` to whatever command produces a clean build error on failure (exit non-zero). TA will use it as the pre-draft gate.

---

### Start implementing with BMAD roles

```bash
# Use the architect role to design a feature
ta run "Design the inventory system" --agent bmad-architect

# Use the dev role to implement a story
ta run "Implement inventory pickup and drop" --agent bmad-dev

# Use the QA role to write test cases
ta run "Write integration tests for inventory system" --agent bmad-qa
```

Each goal runs in staging, produces a draft, and requires your approval before any changes land in the project.

---

### Using Claude Flow for parallel implementation

Once BMAD has produced module boundaries in `docs/architecture.md`, Claude Flow can parallelize implementation across those modules. Add a swarm step to your `workflow.toml`:

```toml
[workflow.swarm]
enabled = true
max_agents = 4
split_by = "module"   # each agent works on a separate module directory
```

Then run with swarm mode:

```bash
ta run "Implement sprint 1 stories" --agent bmad-dev --swarm
```

Claude Flow orchestrates the agents; TA collects all their changes into a single draft for your review.

---

## Configuration

### Workflow Config (`.ta/workflow.toml`)

The central configuration file for TA behavior:

```toml
[submit]
adapter = "git"                    # "git", "svn", "perforce", or "none"
auto_submit = true                 # Run full submit workflow on apply (default: true when adapter != "none")
auto_review = true                 # Open review after submit (default: true when adapter != "none")
co_author = "Trusted Autonomy <266386695+trustedautonomy-agent@users.noreply.github.com>"  # Co-author trailer on commits

[submit.git]
branch_prefix = "ta/"              # Branch naming: ta/goal-title
target_branch = "main"             # GitHub PR base branch
merge_strategy = "squash"          # squash | merge | rebase
pr_template = ".ta/pr-template.md" # GitHub PR body template
remote = "origin"                  # Git remote name

[submit.perforce]
workspace = "my-workspace"         # Perforce workspace/client name
shelve_by_default = true           # Shelve instead of submit to depot

[submit.svn]
repo_url = "svn://example.com/trunk"  # SVN repository URL

[commit]
# Files to auto-stage alongside every draft apply commit, in addition to the
# built-in lock file list (Cargo.lock, package-lock.json, go.sum, poetry.lock,
# yarn.lock, bun.lockb, flake.lock, Pipfile.lock) and .ta/plan_history.jsonl.
# Add project-specific generated files that must always accompany code changes.
auto_stage = [
    "docs/generated/api.md",   # regenerated by verify step
]

[follow_up]
default_mode = "extend"            # extend | standalone
auto_supersede = true
rebase_on_apply = true

[build]
summary_enforcement = "warning"    # ignore | warning | error

[gc]
stale_threshold_days = 7
health_check = true
```

Without this file, TA auto-detects your VCS (Git > SVN > Perforce > none) and uses sensible defaults. When VCS is detected, `ta draft apply` runs the full submit workflow automatically — no flags needed.

### Agent Sandboxing (`[sandbox]`)

Restrict the agent's filesystem and network access using OS-level sandboxing. Chat and chief-of-staff sessions and team roles are boxed by default (see "Default-On Isolation for Chief of Staff and Team Roles" below). A solo `ta run` worker is not, until you turn it on:

```toml
[sandbox]
enabled = true
provider = "native"        # "native" (macOS sandbox-exec / Linux bwrap) | "openshell" | "oci"

# Paths the agent may read beyond its staging workspace and system libraries.
# The staging workspace root is always readable/writable.
allow_read = ["/usr/local/share", "/opt/homebrew"]

# Additional writable paths (staging workspace is always writable).
allow_write = []

# Network destinations the agent may reach. Empty = block all outbound network.
# Use ["*"] to allow all network (equivalent to no sandboxing).
allow_network = ["api.anthropic.com", "api.github.com"]
```

**Platform support:**

| Platform | Provider | What it restricts | Notes |
|---|---|---|---|
| **macOS** | `sandbox-exec` (Seatbelt) | Filesystem writes and sensitive reads, network (via the egress proxy), Keychain and process access | Built-in; no extra software needed |
| **Linux** | `bwrap` (bubblewrap) + Landlock + seccomp | Constructed root filesystem (no `.ta`), user, pid, ipc, uts and network namespaces, system-call deny list | Install: `apt install bubblewrap` (see "Sandboxing on Linux") |
| **Windows** | AppContainer + Job Objects | Filesystem, network, and process-tree teardown | Built-in; no extra software needed (Windows 8+) |

**Windows — AppContainer + Job Objects (two-layer containment)**

On Windows 8+, enabling the sandbox uses a two-layer approach:

| Layer | Mechanism | What it controls |
|---|---|---|
| **AppContainer** | `CreateAppContainerProfile` + `STARTUPINFOEXW` | Filesystem access, network access |
| **Job Object** | `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` | Process-tree teardown |

**AppContainer** assigns the agent process a low-integrity SID and enforces these rules:
- **Filesystem**: the agent can only read and write within its staging workspace. Any attempt to write to `C:\Windows\`, `C:\Users\<other>`, or other paths outside the staging directory is denied by the kernel (`ERROR_ACCESS_DENIED`).
- **Network**: outbound network connections are blocked unless `allow_network` is non-empty. A non-empty `allow_network` list adds the `internetClient` capability SID, enabling outbound connections.

**Job Object** ensures the agent and all its subprocesses are killed if TA exits unexpectedly — no zombie processes linger.

**Elevation**: AppContainer does not require UAC elevation. `CreateAppContainerProfile` is a user-mode API call.

**Configuring `allow_network` on Windows:**

```toml
# .ta/workflow.toml
[sandbox]
enabled = true

# Empty = block all outbound network (strictest — recommended for code-only goals).
allow_network = []

# Or declare specific endpoints to allow outbound connections:
allow_network = ["api.anthropic.com", "api.github.com"]
```

When `allow_network` is empty, the AppContainer has no `internetClient` capability SID — the kernel blocks all TCP/UDP connections from the agent process.

**How to enable sandboxing on Windows:**

```toml
# .ta/daemon.toml
[experimental]
sandbox = true

# .ta/workflow.toml
[sandbox]
enabled = true
allow_network = ["api.anthropic.com", "api.github.com"]
```

The sandbox needs no experimental flag. It is switched on by `[sandbox] enabled = true`, by `[security] level = "mid"` or `"high"`, or by the owner's sandbox policy (see below). `ta run` prints a `[sandbox]` line for every launch saying whether the box was enforced, degraded, refused or not requested.

**`ta doctor` sandbox check**

```
ta doctor
```

TA Doctor reports both the sandbox status and AppContainer availability:

```
[ok]   AppContainer         available — filesystem + network isolation active on Windows 8+
[ok]   Sandbox              WindowsAppContainer (filesystem + Job Object (teardown)
```

If AppContainer is unavailable (e.g., TA is nested inside a restricted Job Object from another tool, or the system is pre-Win8), Doctor emits a warning and the sandbox falls back to Job Object only:

```
[warn] AppContainer         not available — sandbox will use Job Object only (process teardown, no filesystem isolation)
                            Fix: Ensure TA is running on Windows 8 or later and is not nested
                                 inside a restricted Job Object.
```

**What is always allowed** (regardless of `allow_read`):
- The staging workspace (agent's working directory)
- OS system libraries and tools (on macOS reads are broad, with the protected paths below denied)
- `/tmp` (tmpfs on Linux; not writable on macOS)
- `/dev/null`, `/dev/tty`

**Network filtering on macOS.** `allow_network` is enforced by a per-goal egress proxy. The sandbox lets the agent reach exactly one loopback port (the proxy's) and the goal's mediation socket; every other address, including `127.0.0.1` (the TA daemon and NATS), is refused. The proxy only tunnels HTTPS (`CONNECT`) to hosts on your list and records every attempt, allowed or denied, in `<state dir>/sandbox/egress/<goal>.jsonl`. Entries are `host`, `*.suffix` (subdomains only, list the apex separately) or either with `:port` (default 443). A name that resolves to a loopback, link-local or unlisted private address is refused even if it is on the list. For Claude Code goals `api.anthropic.com` (and the host of `ANTHROPIC_BASE_URL`) is added automatically. Standard `HTTPS_PROXY` variables point the agent's tools at the proxy; a tool that ignores them gets no network. Setting `allow_network = ["*"]` keeps the old open network, still without loopback, and runs no proxy.

### Sandboxing on Linux

On Linux the box has three layers, and `ta run` prints which ones it got on the `[sandbox]` line.

1. **bubblewrap** builds a new root with only what the agent may use: the system directories read-only, your project's allowed paths, the goal's staging directory and agent home. The project's `.ta/` directory and the state directory are not in it. The agent gets its own process list, a private `/proc`, an empty `/tmp`, and no network devices. It is killed if `ta` exits.
2. **Landlock** is applied by a small helper (`ta-sandbox-exec`, or `ta sandbox-exec-helper`) just before your agent starts, so the kernel itself refuses file access outside the same list. It is never best-effort: if Landlock is required and the kernel does not have it, the agent does not start.
3. **seccomp** removes system calls an agent has no business making: `ptrace`, `process_vm_readv/writev`, `pidfd_getfd`, `process_madvise`, `kcmp` (the calls that take descriptors from, or inspect, other processes), `bpf`, `keyctl`, `io_uring`, `kexec`, mounting, and creating nested user namespaces. They fail with `EPERM`. Set `TA_SANDBOX_SECCOMP_LOG=1` to log instead of block while you find out whether a tool needs one.

**Network.** The agent has no network of its own. Outbound HTTPS goes through a relay: the agent's `HTTPS_PROXY` points at `127.0.0.1:<port>` inside the box, which forwards over a private Unix socket to the per-goal egress proxy, which applies your `allow_network` list and writes the audit log. Plain UDP (including DNS to the outside) does not leave the box.

**Checking your machine.** When a layer is missing, the `[sandbox]` launch line prints what is wrong and how to fix it:

| Finding | What to do |
|---|---|
| `bwrap` not found | `apt install bubblewrap` (or your distribution's package) |
| AppArmor blocks user namespaces (Ubuntu 23.10 and later) | Allow `bwrap` with an AppArmor profile, or `sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0` |
| User namespaces disabled | Set `kernel.unprivileged_userns_clone=1` and a non-zero `user.max_user_namespaces` |
| Running in a container | Run the container with user namespaces allowed (a custom seccomp profile), or accept the Landlock-only mode below |
| WSL2 | Use WSL2 with a recent kernel. WSL1 has neither namespaces nor Landlock |
| Nix | Install `bubblewrap` in the same profile as `ta` so the helper is found; set `TA_SANDBOX_EXEC` to the helper path if it lives elsewhere |

**Landlock-only mode.** When bubblewrap cannot run but the kernel has Landlock (Linux 5.13 or later), TA uses Landlock and seccomp alone. The filesystem is still confined, but there is no private process list, no private `/tmp`, and the network is limited only when the kernel has Landlock ABI 4 (Linux 6.7 or later), in which case the agent can connect to the egress proxy port and nothing else. A path you deny inside the goal's staging directory stays reachable in this mode, because Landlock cannot hide a child of a directory it grants whole. The launch line and the `sandbox_decision` event say which capabilities were not enforced, and your posture decides whether the launch proceeds (see the table below). With neither bubblewrap nor Landlock the launch is unsandboxed or refused, never silently weaker.

**Running the checks yourself.** `TA_REQUIRE_SANDBOX_CONFORMANCE=1 cargo test -p ta-runtime --test linux_conformance` runs the Linux suite (it skips layers the machine lacks unless that variable is set). `scripts/ci-linux-sandbox-containers.sh` repeats it inside containers with user namespaces or Landlock removed, which is what CI does.

### Sandboxing on Windows

On Windows the box has two layers, and `ta run` prints which ones it got on the `[sandbox]` line.

1. **AppContainer** runs the agent as a low-privilege app package. Inside the goal's staging directory it can create, write, rename and delete files and run programs, and it can read the system and your toolchain; it can do nothing else on the machine. TA sets the staging permissions on the empty directory before it is filled, so every file inherits them, and removes them when the goal ends.
2. **A Job Object** puts the agent and everything it starts in one group with process-count and memory limits for its role, and kills the whole group when the goal ends or `ta` exits. The agent is created suspended, put into the group, and only then allowed to run, so none of its processes can start outside it. If any of those steps fails the agent is killed and the launch fails with the reason.

**The agent's environment.** When your posture scrubs the environment, the agent gets exactly the variables `ta run` built for it plus the few Windows programs need to start (`SystemRoot`, `SystemDrive`, `windir`, `COMSPEC` and `PATHEXT`, copied from `ta`'s own environment). One more is added because a program in an AppContainer does not start without it: `LOCALAPPDATA` (Windows refuses to start a process in a container when its environment has none, so the launch fails with a message naming it if `ta`'s own environment lacks one and the launch set none). Nothing else from `ta`'s environment reaches it, so a secret in your shell stays out, and `PATH` is whatever the launch set. When your posture does not scrub the environment, the agent inherits `ta`'s environment, as on the other platforms.

**No loopback exemption.** An AppContainer cannot reach `127.0.0.1`, and TA never turns that off. The agent reaches TA through two named pipes instead. Each pipe is created with an access list that names only you and this goal's container, rejects remote clients, and carries a random name. The gateway pipe carries MCP calls. The egress pipe carries outbound HTTPS to the per-goal egress proxy, which applies your `allow_network` list and writes the audit log. Inside the box a small relay (`ta-sandbox-exec`, or `ta sandbox-exec-helper`) listens on the proxy port so `HTTPS_PROXY` works unchanged. The `internetClient` capability is not granted when the egress pipe is in use.

**Toolchain reads.** The agent's own executable directory and the toolchain directories your project lists are made readable to the container for the length of the goal, and each grant is recorded in a ledger in the TA state directory before it is applied and removed when the goal ends.

**If the container cannot be used.** When AppContainer is unavailable or its setup fails, TA does not quietly continue with the Job Object alone. The launch is evaluated again against your posture: your posture decides whether the launch proceeds (see the table below), and the `[sandbox]` line and the `sandbox_decision` event say that only the Job Object is in place.

**The Windows staging provider (ProjFS)** refuses, in any letter case, the `.ta`, `.git`, `.svn`, `.hg` and agent-runtime directories, names that use NTFS alternate data streams, 8.3 short names such as `PROGRA~1`, and reserved device names such as `CON`, `NUL`, `COM1`. A refusal is logged with the path and the reason.

**Cleaning up after a crash.** If `ta` is killed, the permissions it granted stay on disk. `ta doctor` lists them under `appcontainer-acls`, and `ta doctor --fix --only appcontainer-acls` removes the ones whose goal is no longer running. Goals still running are left alone, and an entry that cannot be removed stays recorded for the next run.

**Known limits.** A byte pipe has no half-close, so a tool that sends a request and waits for the other side to close first can stall behind the egress relay. Reads are confined to the granted directories, not to a named list of files.

**Running the checks yourself.** `TA_REQUIRE_SANDBOX_CONFORMANCE=1 cargo test -p ta-runtime --test windows_conformance -- --nocapture` runs the suite on a Windows machine. It also prints `FINDING` lines saying whether an AppContainer process can see Credential Manager entries and use per-user DPAPI.

### Chief of Staff Read Access

The chat-mode Chief of Staff (CoS) reads your real project and any other files and folders you name, read-only, with no project copy. It can **not** write anything: no write tool is registered on its MCP server, its capability token carries no write grant, and the OS sandbox gives it no write outside its own session directory.

**The read policy.** Put it in the project's `.ta/workflow.toml`:

```toml
[chat.read]
allow = [
  "~/notes",                                  # ~/path: your home directory
  "/Users/me/Documents/specs",                # an absolute path (Windows: C:\Users\me\Docs)
  "other-repo",                               # a project name from office.yaml (also gives access to its Wayfinder data)
  "/Users/me/development/*/docs",             # a glob
]
deny = [
  "~/notes/private",                          # hides just this subtree of an allowed root
  "**/*.pdf",                                 # a glob starting with **/ matches under any directory
]
```

Each entry is an absolute path, `~/path`, the name of a project registered in `office.yaml` (a bare word with no `/`), or a glob. A relative path or glob (anything with a `/`) is taken relative to the project root, except a glob that starts with `**/`, which matches under any directory. An allow entry must exist; a deny entry may name a path that does not exist yet. An entry that does not resolve (a typo, an unknown project name, `..`, the whole home directory, the filesystem root) stops the launch with a message naming the entry and this key; it is never silently dropped, because a dropped `deny` would widen access.

The rules, exactly:

1. **The project root is always readable.** An empty or missing `allow` means the project root only.
2. **Deny beats allow.** A path matched by any `deny` entry is refused, however many `allow` entries cover it. A `deny` inside an allowed root hides just that subtree; its siblings stay readable.
3. **Paths are canonicalised.** Symlinks are resolved first, so a link inside an allowed folder that points outside it is refused, and any `..` in a requested path is refused outright. On case-insensitive volumes (macOS, Windows) matching ignores case.
4. **Built-in protected locations can never be allowed.** Whatever the lists say, these are refused: the project's `.ta/` and `.git` internals (and those of any allowed root), the TA state directory, `~/.ssh`, `~/.aws`, `~/.gnupg`, the macOS Keychains, browser profiles and cookies, shell history, and credential files (the sandbox's protected-home list), and an allow entry that would cover the whole home directory. Secret files such as `.env`, keys and `*.pem` are blocked by the policy engine on top of that.
5. **Nothing is writable** through any entry.

`readable_projects` under `[chat]` is the earlier spelling of `allow`: it is still read and merged into `[chat.read] allow`, so existing configs keep working, but new configs should use `[chat.read]`.

**Per-computer lists (the machine overlay).** The project file is shared with the repository. What one computer may additionally read or must never read is kept in a per-user file that only that computer has, and that Wayfinder Settings edits (the poller never writes `.ta/workflow.toml`):

```toml
# <TA state dir>/projects/<project-id>/chat-read.toml   (mode 0600)
allow = ["~/Documents/specs"]
deny  = ["~/Documents/specs/private"]
```

`ta chat-read machine show` prints the exact path (`machine_file`) and what is in it. The effective policy is the project file's `[chat.read]` plus this overlay, with the rules above unchanged: deny beats allow across both files, the built-in protected list is a floor neither can lower, and the whole home folder and protected places are refused. The state directory is itself protected, so the agent cannot read or change this file. The overlay is read when a session starts; a running session keeps the policy in its token. A machine entry that no longer resolves (a deleted folder) is skipped with a warning at launch instead of stopping the Chief of Staff; the same typo in the project file still stops the launch. A corrupt overlay stops the launch with the file path and the fix, because silently dropping a deny would widen access.

**Debugging and scripting the policy.**

- `ta chat-read check <path>` prints `ALLOWED` or `DENIED` and why (the matching `allow` entry and whether it came from the project file or this computer's list, the `deny` entry, the built-in location, or that nothing lists it) and exits non-zero when denied.
- `ta chat-read list` prints the compiled project root, every allow and deny entry with its source (`project` or `machine`) and state, and the built-in protected list. `--json` is the machine form: `{"allow":[{"entry","source":"project"|"machine","state":"applied"|"unresolved"|"refused","detail":str|null}],"deny":[...],"protected":[...],"machine_file":"..."}`. `applied` means the policy uses it; `unresolved` means TA cannot resolve it (a missing path, an unknown registered project), with the reason in `detail`; `refused` means it is a protected place, the whole home folder or `..`, with the reason.
- `ta chat-read resolve <entry> --list allow|deny [--json]` answers `{"entry","state","detail","list"}` for one entry without writing anything.
- `ta chat-read machine set [--allow E]... [--deny E]... [--json]` atomically replaces the overlay (temp file and rename, mode 0600) and prints the per-entry results in the shape of `list`, plus `written`. `refused` entries are never written, an `unresolved` allow entry is not written, and an `unresolved` deny entry is written (a deny for a path that does not exist yet is harmless). An empty call clears the overlay.
- `ta chat-read machine show [--json]` prints the overlay: `{"allow","deny","machine_file","exists"}`.
- All of these accept `--project-root <dir>` and build the policy the way `ta run --chat-mode` does, so they show what a *new* session would get.

**Where the policy is enforced.** One compiled policy, three layers:

- **The token.** `ta run` mints a read grant (a biscuit in the credential broker) for the session, bound to its identity, that encodes the compiled allow and deny rules. The gateway rebuilds the policy from the token, never from config, so editing `.ta/workflow.toml` mid-session changes nothing until the next launch, and a token that does not list a path cannot read it.
- **The gateway tools.** `ta_fs_read` and `ta_fs_list` (and `ta_fs_read`'s optional `project` argument, which names an allowed project) check every path against that policy. `ta_fs_list` lists a real directory and omits denied entries, reporting only how many were hidden. A refusal names the config key to change. `ta_wayfinder_*`, the wiki tools and plan-status read their configuration from the real project root.
- **The OS sandbox.** The sandbox profile is built from the same policy: allowed roots read-only, every `deny` entry and the protected locations denied, no write anywhere but the session directory.

**Another project's Wayfinder data.** If an `allow` entry names a project registered in `office.yaml`, every `ta_wayfinder_*` tool accepts an optional `project` argument naming it. TA then uses *that* project's `.ta/workflow.toml` `[plan.wayfinder]` pin and the credential it names, from TA's credential custody, with read-only requests. A path-only entry is not a Wayfinder project, and an unregistered or unlisted name is refused.

**What each platform enforces.**

- **macOS.** The Seatbelt profile confines content reads under your home directory: everything in it is unreadable except the project root, the allowed roots, the agent runtime's toolchain directories (`~/.local`, `~/.claude/local`, `~/.nvm`, `~/.volta`, `~/.bun`, `~/.deno`, `~/.cargo`, `~/.rustup`, `~/.asdf`, `~/.pyenv`, `~/.npm-global`, `~/.nix-profile`) and the session's own directory. The conformance suite proves an allowed folder outside the project reads, a denied subtree and an unlisted home path do not, the protected locations do not, writes fail everywhere, and `sh` and `git` still start. Known limits: a file's existence and size (`stat`) stay visible; reads outside your home directory (`/usr`, `/opt`, `/private/tmp`, other volumes) stay allowed by the platform default, so an allowed or denied path **outside your home** is enforced by the gateway and the token, not by the sandbox's read rules (the sandbox still blocks every write and the denied subtrees you list); a glob is expanded once, at launch.
- **Linux (bubblewrap).** Allowed roots are bind-mounted read-only and denied subtrees and protected locations are masked. Globs are expanded once at launch. This path has not been run for this feature.
- **Windows.** The AppContainer grants the agent no read access to arbitrary folders, so only the project and the files TA grants are visible to it directly; the CoS reads your allowed paths only through the out-of-sandbox gateway under the token, and write access is denied by default in the container. The read rules above are enforced in the gateway on Windows; this path has not been run for this feature.

**Which agent and model each role uses** (no build needed):

| What | Key | Legal values |
|---|---|---|
| Project default agent | `[agent] default` in `.ta/workflow.toml` | an agent framework name (`claude-code`, `codex`, ...) or `"auto"` |
| Per workload type | `[workload_agents].<type>` | agent name |
| Team role | `agent_id` in the role's team config, or `ta team assign <role> <agent-or-model>` | an agent name, a model id such as `claude-opus-5`, or `auto` |
| Persona | `agent` in the persona file, or `ta persona set-agent <name> <agent>` | agent name, model id or `auto` |
| One launch | `ta run --model <id>`, `--tier local\|light\|standard\|max`, `--effort` | a concrete model id always wins over a tier |


### Default-On Isolation for Chief of Staff and Team Roles

Chief-of-staff (CoS) and chat sessions, and every team role, start inside the OS sandbox with no setup. The default posture is `balanced`. A solo `ta run` worker with no team role is still not boxed unless you set `[sandbox] enabled = true` or `[security] level = "mid"`.

**Each launch gets a role class.** The class sets the base box and a ceiling on what anything can add to it:

| Class | Who gets it | Extra reads | Extra writes | Extra network hosts |
|---|---|---|---|---|
| `chat` | Chat mode, and any goal with origin `cos` or `chat` | No | No | No |
| `reviewer` | Team roles named like review, audit, qa or read-only | Yes | No | No |
| `worker` | Other team roles, and a launch with no role | Yes | Yes | Yes |
| `librarian` | Wiki roles (librarian, wiki, scribe, archivist) | Yes | No | Yes |

Origins `cos` and `chat` always get the `chat` class, whatever the team role, persona or your mapping says. To pin a team role to a class, add a table to the owner policy (the agent cannot edit it):

```toml
# <state dir>/sandbox/policy.toml
[sandbox.roles]
release_manager = "reviewer"
docs_writer = "librarian"
```

A grant above a class's ceiling is stripped with a `[warn] sandbox:` line at launch, and the goal still runs. In particular, a chat or reviewer goal that is given network hosts (by project config, your policy or a persona) is **not refused on any platform**. The hosts are dropped and the goal runs with only the model API reachable. TA strips because refusing would stop the whole session over a setting the agent may have written.

**Persona additions are pinned.** A persona file lives in the project tree, so an earlier goal could have edited it. A persona's `[sandbox]` table counts only while the file's hash matches a pin you made:

```toml
# .ta/personas/researcher.toml
[sandbox]
allow_hosts = ["crates.io", "docs.rs"]
allow_read = ["/opt/toolchain"]
```

```bash
ta sandbox pin-persona researcher     # needs your credential, records the hash in the state dir
```

Edit the persona file and the pin stops matching, so the additions switch off (with a warning) until you pin again. Even pinned additions stay under the role ceiling and can never reach a protected path. A verified owner rules file (`ta rules`) also tightens the posture for chat and team launches.

**When the box is incomplete.** Under `strict` and `balanced`, a chat or reviewer launch that cannot get a required capability is refused, with the fix printed. Only `open` lets it through. Other classes launch degraded under `balanced` and the draft is labelled (below). To opt out of default-on isolation, set `posture = "open"` in the owner policy.

**See what you have.**

```bash
ta sandbox explain                  # role x posture table for this machine
ta sandbox explain chat             # one role: required and missing capabilities, ceiling, preview
ta sandbox explain <goal-id>        # the recorded decision and any denials for a goal
ta sandbox test --role chat         # run harmless probes inside the real box
ta doctor                           # includes the same capability table; fails if chat would be refused
ta status                           # a badge under each active agent, e.g. "sandbox enforced (chat, balanced)"
```

`ta sandbox test` writes inside a scratch staging directory (should work), outside it (should be denied) and reads a file standing in for the trusted policy (should be denied). It exits non-zero if the box does not behave as its profile says. On Windows it points you at the conformance suite instead.

**Review labels.** A draft built from a goal whose launch was degraded or unsandboxed begins with `SANDBOX: built without sandbox capability <names>` in `ta draft view`. `ta sandbox explain <goal-id>` shows the full recorded decision.

**Honest limits per platform.**

- An empty denial list from `ta sandbox explain <goal-id>` on macOS is **not** proof that nothing was denied. The Seatbelt profile refuses the operation every time, but the report comes through the macOS unified log, which drops entries on some runs. The command says so whenever it prints an empty list on macOS.
- macOS confines writes by allowlist and reads by denylist. Files in your home directory that are not on the deny list remain readable, except in a chat-mode (Chief of Staff) session, whose profile confines reads under your home to the project, `[chat.read]` and toolchain directories (see Chief of Staff Read Access).
- There are no per-class allowlists of programs the agent may run. Every class can run anything it can read.
- A reviewer's staging copy is still writable. The reviewer class gets no extra writes, but TA does not yet mount its staging directory read-only, so a reviewer can change files in its own copy (its draft shows them).
- Linux without bubblewrap uses Landlock and seccomp only: no private process list, and the network is limited only on kernels with Landlock ABI 4 (Linux 6.7 or later).
- Windows: AppContainer has no host loopback, so the agent's network goes through a named pipe and a relay inside the container. The relay needs loopback to work inside one container, and the Windows conformance suite checks that on every run. TA's own secrets are kept out of the container's reach by the file grants and by the key living in the host user's Credential Manager, which an AppContainer process cannot see. Windows DPAPI is not a boundary here (a container process can use it for the same user), so TA never relies on a DPAPI-wrapped file to hide a secret from the agent.

### How the Sandbox Is Switched On, and What Happens When the Box Is Incomplete

**Where the settings come from.** `ta run` reads `[sandbox]` and `[security] level` from your real project's `.ta/workflow.toml`, not from the agent's staging copy. The owner can also keep a policy the agent can never edit, in the TA state directory (the same place as your other control-plane secrets):

```toml
# <state dir>/sandbox/policy.toml   (find the directory with `ta doctor`)
[sandbox]
enabled = true            # turn the sandbox on for every goal in this project
posture = "balanced"      # strict | balanced | open: the floor project config cannot lower
allow_read = ["/opt/toolchain"]
allow_write = []
allow_network = ["api.anthropic.com"]
```

Project config can only tighten this: the effective posture is the stricter of the policy and the project's `[security] level` (`low` is open, `mid` is balanced, `high` is strict). With no policy and `level = "low"`, nothing changes from before: no sandbox unless you set `[sandbox] enabled = true`.

**Allowances from the project file.** On a solo project, `allow_read`, `allow_write` and `allow_network` in the project's `[sandbox]` still work. For team roles they are ignored with a warning, because an earlier goal could have written them; put team allowances in the owner's policy. An allowance that reaches into a protected path (the project's `.ta/`, the state directory, `.git`, `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.config/gh`, `~/.docker`, `~/.kube`, `~/.netrc`) is dropped with a warning.

**The MCP gateway runs outside the box.** A sandboxed agent cannot read `.ta/`, so `ta run` starts the TA MCP gateway itself on a private per-goal Unix socket, and the agent's MCP config runs `ta mcp-bridge` to reach it. The connection token is passed through the environment and never written to a file. The git credential helper and the `gh` wrapper ask the same gateway for a credential, so they keep working without the agent ever reading the broker key. Windows named pipes are not available yet, so on Windows the gateway capability is reported as missing and the launch follows the table below.

**What the agent can see.** The environment is reduced to an allowlist: `PATH` (without protected directories), locale and terminal settings, model credentials (`ANTHROPIC_*`, `CLAUDE_CODE_OAUTH_TOKEN`, `OPENAI_*`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`), and what TA sets itself. `SSH_AUTH_SOCK`, `AWS_*`, `GITHUB_TOKEN`, `GH_TOKEN`, `DBUS_*`, `DOCKER_HOST`, `KUBECONFIG` and TA's own control variables are always removed, and `ta run` lists the names it withheld. `HOME` and the temp directories point at a fresh per-goal agent home, with a TA-owned Claude settings file instead of your global one. If you sign in to Claude Code through the macOS Keychain, that login is not available inside the box: set `ANTHROPIC_API_KEY` or `CLAUDE_CODE_OAUTH_TOKEN` in your shell first.

**When a required capability is missing.** Each launch is compiled to a profile and checked against what the provider really enforces today:

| Posture | Chat and reviewer roles | Worker and plugin roles |
|---|---|---|
| `strict` | Launch refused | Launch refused |
| `balanced` | Launch refused | Launches degraded (or unsandboxed if no provider exists) |
| `open` | Degraded or unsandboxed | Degraded or unsandboxed |

A refused launch prints what is missing and how to fix it (install a provider, drop `allow_network`, or lower the posture in the owner's policy if you accept the risk). A degraded or unsandboxed launch says so on the `[sandbox]` line. Every launch records a `sandbox_decision` event with the posture, role, provider, required and enforced capabilities, and a hash of the compiled profile, so you can answer "what box was this agent in?" afterwards (`ta events` lists it).

**macOS profile: what is and is not confined.** Writes are deny-by-default: only the goal's staging directory, its agent home and any `allow_write` paths are writable (`/tmp` is not). Reads are NOT confined: the profile allows reads and denies specific locations (the project's `.ta/` content other than the goal's own staging copy, the TA state directory, `~/.ssh`, `~/.gnupg`, `~/.aws`, browser profiles and similar), so other files in your home directory remain readable to the agent. Paths are matched after resolving symlinks and case-insensitively. The profile also refuses Apple events, the Keychain and LaunchServices services, signalling or inspecting other processes, and running `/usr/bin/security` or `ta-daemon`. Known limits: a *copy* of `security` under another name can be exec'd but cannot reach the Keychain (that service is refused); a server the agent starts on loopback inside the box cannot be reached by its own tools; and Rosetta-translated x86_64 binaries are supported.

**Seeing what was refused.** On macOS the sandbox refuses the read, write or connection every time, and each refusal is tagged with the goal and, when the system log delivers it, recorded as a `sandbox_violation` event (printed as `[sandbox] denied: ...` during the run). The macOS unified log is lossy: the live `log stream` drops some denials that the persisted log still has, and the OS keeps no record of some isolated denials at all, with no loss marker. So TA does not rely on the stream alone. Before the agent starts it denies a read of a scratch file on purpose, retrying until the stream shows it, which proves the stream is attached; after the agent exits it does the same again, reads the persisted log (`log show`) once that log contains the second canary, and records any denial the stream missed. The result is a `sandbox_capture` event, and `ta sandbox explain <goal-id>` prints it: when both canaries arrived and the persisted log was read, an empty list is strong evidence but still not proof, because the OS can omit one denial under heavy load; when a check failed, the line says which one and the list may be incomplete. Goals recorded before capture checks existed show the plain caveat. Unprivileged log access is required; if the `log` tool cannot start, goals still run sandboxed and you get a warning that denial events are off. The egress proxy also writes every blocked connection to its own audit log and reports it as the same event on every platform. `ta events` lists them. The conformance suite that proves the refusals is `cargo test -p ta-runtime --test seatbelt_conformance` (it drives `ta-sandbox-probe` inside the generated profile); it runs in macOS CI.

**Measuring denial delivery on your Mac.** `cargo test -p ta-runtime --test seatbelt_conformance burst_of_hundred -- --nocapture` runs the `ta-sandbox-probe` helper under the generated Seatbelt profile in temporary directories (no agent, no Keychain). It makes 100 refused reads, three times, with no per-denial retry, then prints for each round how many occurrences the live stream alone delivered, how many were delivered after the persisted-log reconciliation, and how many `log show` holds for that goal's tag. The test fails when TA delivered fewer than `log show` holds, which would mean a denial the OS logged was lost by TA's capture. When a round is below 100 and the three numbers agree, the OS itself never logged those denials, which TA cannot recover; in our runs this happened only in the first round of a run (94 to 97 of 100). If the test cannot bind its socket (`path must be shorter than SUN_LEN`), run it with `TMPDIR=/tmp`: a long `TMPDIR` makes the test's socket path too long.

Two things to know about the network. On Linux with bubblewrap, a goal that is not granted unrestricted network (`*`) runs in its own network namespace and reaches the network only through TA's egress proxy, so loopback on the host is not reachable. In the Landlock-only fallback (bubblewrap unavailable) the network is limited only when the kernel has Landlock ABI 4 (Linux 6.7 or later); see "Sandboxing on Linux". A chat or reviewer goal that is given network hosts has them stripped on every platform (see "Default-On Isolation" above). The process-inspection and sandbox-escape capabilities are enforced on macOS and Windows AppContainer, and on Linux through the seccomp deny list (ptrace, process_vm, bpf, keyctl, io_uring and nested user namespaces).

### Authentication (`[auth]` in `daemon.toml`)

TA supports three built-in authentication modes for the HTTP API and MCP connections. Choose based on your deployment:

| Mode | When to use | Config |
|---|---|---|
| **No-op** (default) | Local single-user on `127.0.0.1` | No config needed |
| **Local identity** | Small teams; users defined in config | `[[auth.users]]` |
| **API key** | CI pipelines, service accounts | `[[auth.api_keys]]` |

#### No-op (default)

By default, TA trusts loopback connections for read-only routes without requiring any credentials:

```toml
[auth]
require_token = false
local_bypass  = true
```

`local_bypass` covers read-only routes only. The routes that approve, deny, apply, run commands or answer an agent need a human credential even from loopback (see "Human Credential: Who May Approve, Deny, Apply and Answer" below).

#### Local identity (`[[auth.users]]`)

Define named users with hashed bearer tokens. No network calls — identity is resolved entirely from `daemon.toml`:

```toml
[auth]
require_token = true
local_bypass  = true   # loopback still bypasses auth

[[auth.users]]
user_id      = "alice"
display_name = "Alice Smith"
roles        = ["admin"]
token_hash   = "sha256:<hex SHA-256 of the bearer token>"
```

Generate a `token_hash`:

```bash
echo -n "ta_mysecrettoken" | sha256sum
# abc123...  -
# Use: sha256:abc123...
```

Your API client then sends `Authorization: Bearer ta_mysecrettoken`. The daemon hashes it and compares it to the stored hash.

#### API key middleware (`[[auth.api_keys]]`)

For CI pipelines and service accounts, define `ta_key_`-prefixed keys:

```toml
[[auth.api_keys]]
label    = "ci-pipeline"
user_id  = "ci"
roles    = ["read", "write"]
key_hash = "sha256:<hex SHA-256 of the API key>"
```

Generate a key hash:

```bash
echo -n "ta_key_yourkey" | sha256sum
```

When `[[auth.api_keys]]` entries are present, they take precedence over `[[auth.users]]`.

#### Identity propagation

The authenticated `user_id` is recorded on each goal and shown in `ta goal status`:

```
$ ta goal status my-goal-abc1
Goal:     Fix auth bug
State:    completed
By:       alice
Agent:    claude-code
```

#### External auth plugins

Enterprise identity providers (OIDC, SAML, SCIM) are implemented as external plugins. See `docs/plugin-traits.md` for the stable `AuthMiddleware` interface.

```toml
[plugins]
auth = "ta-auth-oidc"
```

---

### VCS Isolation for Agents (`[vcs.agent]`)

When TA spawns an agent in a staging workspace, the agent inherits your shell's VCS environment by default. This can cause index-lock collisions, accidental commits to your main branch, or Perforce submits to your live changelist. TA's VCS isolation prevents these problems by injecting a scoped environment before the agent starts.

Configure in `.ta/workflow.toml`:

```toml
[vcs.agent]
git_mode = "isolated"   # default
```

**Git isolation modes:**

| Mode | Behavior | When to use |
|------|----------|-------------|
| `isolated` (default) | `git init` in the staging directory with a "pre-agent baseline" commit. Agent has its own `.git` and can use `git diff`, `git log`, `git add`, `git commit` against isolated history. `GIT_CEILING_DIRECTORIES` prevents upward traversal. | Most projects |
| `inherit-read` | Sets `GIT_CEILING_DIRECTORIES` only. Agent can read parent git history (`git log`, `git blame`) but write operations are scoped away. | Read-heavy agents that need project history |
| `none` | Sets `GIT_DIR=/dev/null`. All git commands fail immediately. | Strict sandboxing |

**Perforce isolation modes:**

```toml
[vcs.agent]
p4_mode = "shelve"   # default
```

| Mode | Behavior |
|------|----------|
| `shelve` (default) | Agent's `P4CLIENT` is cleared. P4 writes are blocked; only reads work. |
| `read-only` | Injects empty `P4CLIENT`. No P4 writes possible. |
| `inherit` | Agent inherits your live `P4CLIENT`. Use only if the workflow explicitly needs live P4 access. |

**Additional options:**

```toml
[vcs.agent]
git_mode = "isolated"
init_baseline_commit = true   # Create "pre-agent baseline" commit before agent starts
ceiling_always = true         # Always set GIT_CEILING_DIRECTORIES
```

**Per-machine override:** To override without modifying the committed `workflow.toml`, create `.ta/workflow.local.toml` (gitignored):

```toml
[vcs.agent]
git_mode = "inherit-read"   # override for this machine only
```

> **Migration note:** If you have an existing `.ta/local.workflow.toml` file, rename it to `.ta/workflow.local.toml` — all local override files now follow the `<name>.local.toml` pattern. The old name still works but logs a deprecation warning.

**Checking active isolation mode:** The active mode appears in `ta goal status` output:

```
VCS:      isolated (git)
```

### Human Credential: Who May Approve, Deny, Apply and Answer

An agent with a shell can call the daemon on `127.0.0.1:7700`. If loopback were trusted for everything, that agent could approve and apply its own draft. So the routes that change what ships need proof that a person is acting.

**Be clear about what this is.** While agents run as the same OS user as you, this is a speed bump, not a wall: an agent that can read your credential file (or that you talk into a keychain prompt) can present it. The OS sandbox work (the sandbox phases of the plan) is what turns it into a wall. Treat it as one layer, not as isolation.

#### Create the credential

Run once, in your own terminal:

```bash
ta login
```

The credential is a random secret held outside every project tree:

- in the OS keychain (an item bound to the signed `ta` binary) where one is available, otherwise
- in a mode-0600 file in the per-user directory `~/.config/ta/human/credential` (set `TA_USER_STATE_DIR` to move it; on Windows the directory under your profile carries a user-only ACL).

`TA_USER_STATE_DIR` must be an absolute path. If it is unset and the process has no home directory (no `HOME`/`USERPROFILE`), or if it is relative, TA stops with an error instead of using the current directory. Set `TA_USER_STATE_DIR` to an absolute directory you own, or set `HOME`. `ta state user-dir` prints the directory in effect.

A digest of it is stored next to it so the daemon can verify requests without touching the keychain. Running `ta login` again replaces the credential and invalidates the old one.

```bash
ta login status     # is a credential present, where, is an agent context detected
ta login logout     # remove it
ta login --file     # hold it in the 0600 file (editor plugins and scripts cannot read the keychain)
ta login open       # open the web UI signed in (the credential travels in the URL fragment)
```

#### What needs it

The gate is deny-by-default. Every request that is not a read (anything other than GET, HEAD or OPTIONS) needs proof of a human, loopback included, unless the route is on the short agent-allowed list below. A route added later is therefore protected until someone classifies it on purpose; a test fails the build if a route is registered without being classified.

Routes that need proof of a human:

| Route | What it does |
|---|---|
| `POST /api/cmd` | run a command |
| `POST /api/input` | run a command |
| `POST /api/shutdown` | stop the daemon |
| `POST /api/drafts/{id}/approve` | approve a draft |
| `POST /api/drafts/{id}/deny` | deny a draft |
| `POST /api/drafts/{id}/apply` | apply a draft |
| `POST /api/drafts/{id}/dialog` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/interactions/{id}/respond` | answer an agent / send input |
| `POST /api/goals/{id}/input` | answer an agent / send input |
| `POST /api/workflow/{id}/input` | answer an agent / send input |
| `POST /api/goals/{id}/message` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/goal/start` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/agent/start` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `DELETE /api/agent/{id}` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/projects` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `DELETE /api/projects/{name}` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/office/reload` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/project/new` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/project/open` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/project/browse` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/project/init` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/plan/phase/add` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/plan/generate` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/plan/new` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/persona/save` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/workflow/generate` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/workflow/save` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/workflow/{id}/run` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `DELETE /api/workflow/{id}` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `PUT /api/settings/{section}` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `PUT /api/setup/progress` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/settings/agent/validate` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/settings/notifications/test` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/settings/vcs/check` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/advisor/message` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/advisor/inject` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/advisor/history` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/advisor/dialog` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/context/upload` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/team/assign` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `DELETE /api/team/{role}` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `POST /api/memory` | change project, plan, persona, team, workflow, settings, memory or daemon state |
| `DELETE /api/memory/{key}` | change project, plan, persona, team, workflow, settings, memory or daemon state |

Routes that stay open to agents or carry their own authentication, each with the reason it is open:

| Route | Why it is open |
|---|---|
| `POST /api/agent/ask` | agent coordination: an agent asks the project's advisor agent a question; the reply is the only effect |
| `POST /api/plan/phase/claim` | agent coordination: an agent claims a plan phase so two agents do not build the same one |
| `POST /api/plan/phase/release` | agent coordination: an agent gives a claimed plan phase back |
| `POST /api/whiteboard/presence` | agent coordination: an agent registers its presence on the shared whiteboard |
| `POST /api/whiteboard/handoff/send` | agent coordination: an agent hands work to another role |
| `POST /api/whiteboard/handoff/receive` | agent coordination: an agent picks up a handoff addressed to it |
| `POST /api/whiteboard/tasks/claim` | agent coordination: an agent claims a whiteboard task |
| `POST /api/whiteboard/tasks/complete` | agent coordination: an agent marks its claimed task complete |
| `POST /api/whiteboard/outcome/send` | agent coordination: the chief-of-staff publishes an outcome for the poller to report back |
| `POST /api/whiteboard/outcome/check` | read-only verification: the poller asks whether a report-back payload is a validly stamped and signed outcome; the verdict is the only effect |
| `POST /api/webhooks/github` | webhook: keeps its own HMAC signature authentication and is served outside the auth middleware |
| `POST /api/webhooks/vcs` | webhook: keeps its own HMAC signature authentication and is served outside the auth middleware |
| `POST /api/attention/{id}/act` | accepts the local human credential or a signed human assertion in the body; a relay token alone is refused by the handler |

Read-only routes keep the loopback bypass. That includes `GET /api/spend` (spend totals grouped by origin class, project, origin or model; see "Tracking spend by origin"), which returns aggregates only and changes nothing. The lists live in the daemon's `human_gate` module (`GATED_ROUTES`, `AGENT_ALLOWED`, `SELF_AUTHENTICATING`) and this table is checked against them by a test.

A request to a gated route is accepted when it carries one of:

1. the human credential in the `X-TA-Human-Credential` header (the `ta` CLI, shell, `ta login open` web UI, and the VS Code, JetBrains, Neovim and Discord integrations send it for you once you have run `ta login`; for the editor plugins and Discord use `ta login --file` or set `TA_HUMAN_CREDENTIAL`);
2. a caller that is not on loopback and presents a Write or Admin bearer token, exactly as before.

A signed human assertion is accepted at one place only, `POST /api/attention/{id}/act` (see "Human-Asserted Actions" below). A relay (service-account) token is never enough on its own.

A refusal says what to do:

```json
{
  "error": "POST /api/persona/save refused: trying to change project or daemon state needs proof of a human and the request carries none. Loopback callers are no longer trusted for anything that changes state, so an agent with a shell cannot do this.",
  "hint": "Run `ta login` once in your own terminal, then send the credential in the x-ta-human-credential header (the ta CLI and shell do this automatically). To restore the old behaviour on a throwaway machine set `[auth] local_bypass_mutating = true` in daemon.toml (unsafe: any local process, including an agent, could then change state).",
  "setting": "[auth] local_bypass_mutating"
}
```

To restore the old behavior on a machine you do not care about, set `local_bypass_mutating = true` under `[auth]`. Do not do this where an agent runs.

**Limits, stated plainly.** While agents run as the same OS user as you, the credential is a speed bump, not a wall: an agent that can read the 0600 credential file (or that you talk into a keychain prompt) can present it. The OS sandbox phases of the plan are what turn it into a wall. A signed assertion does not share that weakness for actions that start in another system, because its signing key never reaches this machine. Nothing here should be described as enforced human review until those phases ship.

#### Host header allowlist

The daemon refuses requests whose `Host` header is not `localhost`, `*.localhost`, an IP address, or a name listed in `allowed_hosts`. This blocks DNS-rebinding, where a web page's own domain is pointed at `127.0.0.1`. If you reach the daemon through a name (a reverse proxy, a tunnel), list it:

```toml
[server]
allowed_hosts = ["ta.example.com"]
```

A daemon deliberately bound to a LAN address with no `allowed_hosts` keeps accepting any Host, because rebinding is a loopback problem.

#### `ta draft approve`, `deny` and `apply` under an agent

The CLI refuses these three when it detects an agent context and no human credential is present. Detection is advisory: it looks at markers an agent launch normally carries (`TA_AGENT_CONTEXT`, `TA_IS_STAGING`, `TA_AGENT_ID`, `CLAUDECODE`, `CLAUDE_CODE_ENTRYPOINT`, `TA_CALLER_MODE` other than `normal`, `TA_CHAT_MODE`), a working directory inside `.ta/staging/`, and a launch with no terminal on either stdin or stdout. An agent can unset environment variables, so this stops accidents and casual attempts, not a determined one. `ta draft apply --dry-run` is not gated.

This also stops a coding assistant working on your repo from approving drafts itself. That is intended. The refusal tells you the human path:

```
refusing to approve: this looks like an agent context (CLAUDECODE is set; ...) and no human credential is present. A person must run `ta login` once in their own terminal, then run the command themselves (inside a coding assistant: `! ta draft approve <id>`).
```

The commands the daemon runs for you (`POST /api/cmd`) run without a terminal, so the machine running the daemon must have had `ta login` run on it.

### Letting a Coding Assistant Approve for You (Agent Delegation)

While approvals do not yet happen in Wayfinder, you can run `ta login --file` and let a coding assistant run `ta draft approve`, `ta draft deny` and `ta draft apply` for you. Because your credential is present, the CLI accepts those commands from an agent context. TA records them honestly as delegated, not as something you did by hand.

For every approve, deny and apply accepted from a detected agent context:

- the draft record gains an `action_contexts` entry with `actor_context: agent_delegated`, the action, the detection reasons (`delegated_signals`), the time, and your OS user name as `delegating_owner`;
- `approved_by` (or `denied_by`) names you, the credential holder, as the delegating owner, whatever identity the agent passed with `--as` or `--reviewer`;
- the audit log gets an entry for the same action with the same `actor_context`, `delegating_owner` and `delegated_signals` in its metadata.

Actions from a plain terminal through the `ta` CLI carry no `actor_context` at all, so a CLI record without the label is a direct human action. The daemon, which sees every request, records `actor_context: direct` for approvals that reach it without an agent header.

#### Approvals through the daemon

Studio, the shell, the editor plugins, the Discord listener and scripts approve through the daemon (`POST /api/drafts/{id}/approve`, `/deny`, `/apply` and `POST /api/attention/{id}/act`). The daemon cannot see the caller's environment, so a client that detects an agent context says so in an advisory header:

```
X-TA-Actor-Context: agent_delegated; reasons=CLAUDECODE%20is%20set,TA_CHAT_MODE%20is%20set
```

- The `ta` CLI, `ta shell` and the other daemon clients in the CLI, the VS Code, Neovim and JetBrains plugins, and the Discord listener send it when their environment carries an agent marker (`TA_AGENT_CONTEXT`, `TA_IS_STAGING`, `TA_AGENT_ID`, `CLAUDECODE`, `CLAUDE_CODE_ENTRYPOINT`, `TA_CHAT_MODE`, or `TA_CALLER_MODE` other than `normal`). The CLI also counts a `.ta/staging` working directory and a missing terminal.
- Reasons are percent-encoded, at most five, each at most 60 characters, and the whole value is capped at 512 bytes. A header that is malformed or oversize is ignored (a debug line in the daemon log) and the action is treated as direct. It never makes an approval fail.
- No header means a direct human action.
- The header is **advisory, for the audit trail only**. An agent can omit it, so it is not a security control. The credential gate is unchanged: a request without proof of a human is still refused, with or without the header.

For a delegated approve, deny, apply or `/act` the daemon writes `actor_context: agent_delegated` and the reasons next to the credential holder, and `approved_by` (or `denied_by`) names the holder as the delegating owner. For `/act` the same fields land in the attention resolution record and the human-action audit file. An example audit entry (`.ta/audit.jsonl`, other fields such as the hash chain omitted); `agent_id` is the delegating owner:

```json
{
  "timestamp": "2026-10-11T09:14:02Z",
  "agent_id": "michael",
  "action": "approval",
  "target_uri": "draft://3f2a9c1e-0000-4000-8000-000000000000",
  "metadata": {
    "action": "approve",
    "actor_context": "agent_delegated",
    "delegating_owner": "michael",
    "delegated_signals": ["CLAUDECODE is set", "TA_CHAT_MODE is set"],
    "source": "daemon",
    "route": "POST /api/drafts/{id}/approve"
  }
}
```

A background `apply` started by the daemon is labeled once, by the daemon, when the request is accepted.

`GET /api/status` reports the current picture:

```json
"agent_delegation": {
  "active": true,
  "last_seen": "2026-10-11T09:14:02+00:00",
  "credential_present": true,
  "reasons": ["CLAUDECODE is set"]
}
```

`active` is true while a credential exists and an agent context was seen at an approve, deny or apply in the last 24 hours. `last_seen` is null until one is seen. Like the rest of `/api/status`, it can lag by a few seconds.

`ta login status` and `ta status` show an `agent delegation active` line while a credential exists and an agent context was seen at a gated action in the last 24 hours. They ask the daemon first and fall back to the local sighting file when the daemon is not reachable (or is too old to report the field). The line says how long ago, the reasons, and how to turn delegation off:

```bash
ta login status
# Delegation:       agent delegation active: an agent context was seen 1 hour(s) ago (CLAUDECODE is set), ...

ta login logout     # switch back to Wayfinder-only approvals (attention feed and signed assertions)
```

After `ta login logout`, approve, deny and apply from an agent context are refused until you run `ta login` again. As with the rest of the credential gate, this is advisory while agents run as your OS user.

### Review Packet: Who Asked, Who Decided, Who Built

Work an agent-side component originates (origin `cos` or `chat`) reaches a reviewer who never saw the request. The review packet tells them. The component launching the goal supplies it:

```bash
ta run --origin cos --title "Fix the login redirect loop" \
  --provenance-file /tmp/provenance.json
```

```json
{
  "requester": {"id": "u-17", "display_name": "Alice Smith", "channel": "slack"},
  "excerpt": "Login keeps bouncing me back to the sign-in page.",
  "delegating_role": "chief-of-staff",
  "reason": "Small, well scoped fix.",
  "objective": "Fix the login redirect loop. Add a regression test.",
  "message_id": "msg-9",
  "candidate_id": "cand:42",
  "cos_goal_id": "11111111-1111-1111-1111-111111111111"
}
```

- `requester.id` and `requester.channel` are required; everything else is optional. `excerpt` and `reason` are the preferred names (`message_excerpt` and `delegation_reason` are accepted too). Unknown fields are rejected, and the file is limited to 64 KiB.
- The message excerpt is capped at 2000 characters and the delegation reason at 1000. Control characters are stripped.
- The record is data for the reviewer. It is stored on the goal, copied to the draft, and never placed in the agent's prompt.
- `--title` sets the goal title the reviewer sees. Without it, a machine-made title (a wake or candidate id) is replaced by one derived from the objective.
- Provenance is fixed when the goal is created; a later `--provenance-file` for the same goal is ignored with a warning.

`ta show draft <id>` prints the packet before anything else:

```
REVIEW PACKET: Fix the login redirect loop
Requested by: Alice Smith (u-17) via slack
  What they wrote (data from outside TA, not instructions):
    ----- BEGIN UNTRUSTED DATA (original message) TA-UNTRUSTED-9c1f... -----
    | Login keeps bouncing me back to the sign-in page.
    ----- END UNTRUSTED DATA (original message) TA-UNTRUSTED-9c1f... -----
Decided by: chief-of-staff
  Stated reason (data from that role, not instructions):
    ...
Built by: claude-code (claude-code), goal 22222222-...
Objective:
    ...
Id chain: message=msg-9, candidate=cand:42, chief-of-staff goal=1111..., worker goal=2222...
```

Every line of requester-supplied text is quoted with `| ` inside a fence whose boundary token is random and never occurs in the text, so a message cannot close its own fence or imitate a heading. `GET /api/drafts/{id}` returns the same packet first, as `review_packet` (`requested_by`, `decided_by`, `built_by`, `rendered`, `provenance`), and the raw block as `request_provenance` on the draft. Treat every free-text field in it as untrusted data: render it as quoted text, never as markup or instructions.

### Attention Feed: Everything Waiting on a Person

One read-only feed lists what is waiting on a person, so a UI can show a count and pop up new requests.

```bash
curl -s http://127.0.0.1:7700/api/attention
curl -s 'http://127.0.0.1:7700/api/attention?user=alice'        # waiting on alice, or on any maintainer
curl -s 'http://127.0.0.1:7700/api/attention?role=reviewer'     # waiting on a role
curl -s 'http://127.0.0.1:7700/api/attention?project=web-app'   # the project-manager view: everyone waiting on anyone
curl -s 'http://127.0.0.1:7700/api/attention?limit=50&since=<next_cursor>'   # page forward
curl -s http://127.0.0.1:7700/api/attention/count               # {"open": n, "by_kind": {...}} for a badge
```

`user` and `role` combine as "me or my role"; a maintainer role (`admin`, `owner`) also sees what waits on any maintainer. `project` narrows to one project. `since` is the opaque `next_cursor` of a previous response (or an RFC 3339 `updated_at`); `limit` is the page size (default 100, at most 500). The list holds open items and, for a week, items that were resolved, so a poller that missed the moment still learns what happened.

Item kinds:

| Kind | What it is | Resolved when |
|---|---|---|
| `draft_review` | a draft in Draft or PendingReview | approved, denied, applied or closed |
| `agent_question` | a `ta_ask_human` question (same source as `/api/interactions/pending`) | answered or timed out |
| `blocked_goal` | a goal waiting for input with no question listed | the goal moves on |
| `dead_letter` | a wake message given up on (`.ta/wake-dead-letter.jsonl`) | its line is removed, or its `msg_id` is added to `.ta/wake-dead-letter-acked.jsonl` as `{"msg_id": "..."}` |

```json
{
  "count": 1,
  "has_more": false,
  "next_cursor": "MjAyNi0xMC0xMVQwMTozNjoxMC4wMDAwMDBafGF0dF9kcmFmdF8zZjJh...",
  "install_id": "ta_install_9f3c0b7e51d24a68b7a1c4d2e8f60a13",
  "keys": [{
    "kid": "org-1",
    "fingerprint": "sha256:4b1d...",
    "role_order": ["member", "admin", "owner"],
    "maintainer_roles": ["admin", "owner"],
    "escalation_min_role": "member"
  }],
  "items": [{
    "id": "att_draft_3f2a9c10-...",
    "kind": "draft_review",
    "project": "web-app",
    "status": "open",
    "item_digest": "sha256:7c0e...",
    "waiting_on": {"type": "any_maintainer", "value": null},
    "summary": "Draft awaiting review: Fix the login redirect loop (3 files changed)",
    "created_at": "2026-10-11T09:14:02Z",
    "updated_at": "2026-10-11T09:14:20Z",
    "age_secs": 312,
    "candidate_id": "wayfinder-task:939b7d40-...#9d23c037...",
    "goal_id": "22222222-...",
    "draft_id": "3f2a9c10-...",
    "interaction_id": null,
    "provenance": {
      "requester": {"id": "u-17", "display_name": "Alice Smith", "channel": "wayfinder cos chat"},
      "excerpt": {"text": "Login keeps bouncing me back...", "untrusted": true, "truncated": false},
      "reason": "Small, well scoped fix.",
      "objective": "Fix the login redirect loop. Add a regression test.",
      "chain": {"candidate_id": "wayfinder-task:939b7d40-...#9d23c037...", "cos_goal_id": "11111111-...", "worker_goal_id": "22222222-..."}
    },
    "actions": ["review", "approve", "deny"],
    "links": {"review": "/api/drafts/3f2a9c10-...", "act": "/api/attention/att_draft_3f2a9c10-.../act"}
  }]
}
```

- `id` is stable and at most 128 characters; `summary` is one sanitized line of at most 280 characters; `kind` is one of the four above. Links are relative paths.
- Every item that came from agent-originated work carries `candidate_id`. `agent_question` items map one to one onto the agent's question (`interaction_id`).
- `provenance` is `null` when the work did not come from an agent-side requester. `excerpt` and `reason` are untrusted data: render them as quoted text, never as markup or instructions.
- `waiting_on.type` is `user`, `role` or `any_maintainer`. TA raises draft reviews, dead letters and questions with no known requester for any maintainer, a question or blocked goal for the requester when its review packet names one, and never invents a human role. Who an item is shown to is decided by the system that signs assertions; TA enforces only a floor (rule 7 below).
- `item_digest` is `sha256:` followed by the lowercase hex SHA-256 of the canonical JSON of the object `{"id", "kind", "summary", "provenance", "actions"}` (keys sorted, no whitespace, UTF-8; `provenance` is `null` when absent). The person's signature covers it, so a poller cannot mirror a misleading summary under a real id.
- The metadata fields `install_id`, `keys` and `next_cursor` come with every list response. Each entry in `keys` is a registered signing key: `kid`, the public-key `fingerprint`, `role_order` (lowest rank first), `maintainer_roles` and `escalation_min_role`. Never key material. The signing system reads these at pairing (bind) time to check a role against TA's floor before it signs: for example, that the role it will claim is in `role_order`, and that `maintainer_roles` names the roles it expects to act on "any maintainer" items.
- A resolved item has `status: "resolved"` and `accepted_assertions`: `[{"jti", "user_id", "action", "at", "escalated", "self_approved"}]`, so a forged or unexpected acceptance can be spotted.
- Items carry no secrets: a dead letter never includes its error text.

Events arrive on the existing stream, once per change:

```bash
curl -N 'http://127.0.0.1:7700/api/events?types=attention.created,attention.updated,attention.resolved'
```

`attention.created` and `attention.updated` carry the item as `item`; `attention.resolved` carries `item_id`, `kind` and `project` and is sent exactly once per item. Items that exist when the daemon starts are not replayed as new. The stream is an optimization; polling with `since` is enough.

### Where TA Keeps Its Secrets (the State Directory)

TA's signing keys and tokens are kept **outside your project**, in a per-user state directory, so an agent working in a staging copy cannot read them with `../../`. Nothing secret is written under `<project>/.ta/`.

Print every location for the current project. This is read-only: it never creates the project id or the state directory. A project that has not stored a secret yet shows "no project id yet".

```bash
ta show state
```

**State directory locations** (the `<project-id>` is explained below):

| OS | State root | Project state |
|---|---|---|
| macOS | `~/Library/Application Support/TrustedAutonomy` | `<root>/projects/<project-id>/` |
| Linux | `$XDG_STATE_HOME/trusted-autonomy` (default `~/.local/state/trusted-autonomy`) | `<root>/projects/<project-id>/` |
| Windows | `%LOCALAPPDATA%\TrustedAutonomy` | `<root>\projects\<project-id>\` |

The root above is the OS default. One rule, in one place (`ta_credentials::state_dir`), decides the root for **every** TA process of your user (`ta`, `ta-daemon`, the Wayfinder poller, an installer's call), first match wins:

1. `TA_STATE_DIR` in the environment (an absolute path);
2. the persisted pointer file `state-dir` in the per-user directory (`$TA_USER_STATE_DIR`, else `~/.config/ta/human`): one absolute path, owner-only, written atomically by `ta state relocate`;
3. the OS default in the table.

With no home directory and no override TA stops with an error that says what to set; it never falls back to the current directory. Cargo test binaries use a throwaway temp directory instead, so a test can never touch your real state.

```bash
ta state show                       # the resolved directory and which rule decided it
ta state show --path-only           # just the path (for scripts)
ta state relocate --to /data/ta     # move it once, verified, and remember it for every process
ta state relocate --to /data/ta --no-migrate   # adopt a directory that already holds the state
```

Prefer the pointer to `TA_STATE_DIR` for a permanent move: a variable exported in one shell or service definition is invisible to every process started elsewhere (a daemon started by a login item, a poller started by launchd), and those silently disagree about where the keys are. The pointer cannot be forgotten. `TA_STATE_DIR` still wins when set (containers, CI); `ta state show` and `ta doctor` warn when it disagrees with the pointer.

**What `ta state relocate` does** (also done automatically, once, the first time any `ta` or `ta-daemon` finds a configured directory with no state while the OS default holds some that was never migrated):

- refuses, naming the pids and pid files, if a daemon or NATS server is running against the old directory;
- copies to a temporary directory beside the target, checks the file count and the SHA-256 of **every** file against the source and the permissions (directories 0700, secret files 0600; anything looser is tightened), then renames it into place atomically. An interrupted copy leaves only a `.<name>.migrating-<pid>-<n>` directory, which is never used as state and which `ta state show` / `ta doctor` list with the command that removes it;
- writes `.migrated-from` in the new directory and `MIGRATED-TO` in the old one, and only then sets the pointer;
- **never deletes or changes the old data.** It prints the old path, its size and the `rm -rf` command to run once you have checked the new directory;
- is idempotent: a second run reports that nothing was copied and that the pointer is already set, and changes nothing;
- never merges: if both directories already hold state it changes nothing, reports both with sizes and modification times, and tells you which command keeps which side.

Project ids live in `<project>/.ta/project-id` and keychain items are named by project id, so neither depends on where the state directory is: ids stay valid and custody (keychain or file) keeps working after a move. Installers should call `ta state relocate --to <dir>` rather than export `TA_STATE_DIR`. Shell scripts that need the per-user directory should call `ta state user-dir` instead of re-implementing it (`scripts/custody-decision.sh` does, and mirrors the same precedence only when `ta` is unavailable).

Inside a project's state directory:

| Path | Holds |
|---|---|
| `secrets/broker-root-key`, `secrets/audit-key` | The capability-token root key and the audit-log signing key, **only when the OS keychain is not used** (owner-only, mode 0600) |
| `secrets/vault-key` | The credential vault's encryption key, **only when the OS keychain is not used** (owner-only, mode 0600). See "The credential vault key" below |
| `daemon-tokens.json` | Daemon API bearer tokens (SHA-256 digests of minted tokens; see `ta token create --kind daemon`) |
| `tokens/` | Approval tokens from `ta token create` |
| `nats-jetstream/` | NATS JetStream data (point the NATS server's store directory here) |
| `audit-checkpoints.jsonl` | Signed audit-chain checkpoints |
| `config-hashes.json` | SHA-256 pins of persona and agent-config files |
| `project-path` | The project path that owns this directory |

**Key custody.** The root key and audit key go in the OS keychain when one is usable: macOS Keychain, Linux Secret Service, and on Windows the Credential Manager (which stores items protected by DPAPI, scoped to your user account). The keychain service is `trusted-autonomy-control-plane` and the item name is `<project-id>/<broker-root-key|audit-key>`. If the keychain is not usable, TA writes an owner-only file under `secrets/` and prints a warning saying so. Set `TA_NO_KEYCHAIN=1` to skip the keychain entirely for one process (headless Linux, CI), or choose it persistently for your user with `ta credentials custody file` (see "Choosing where secrets are kept" below). On Windows the state directory sits under your profile, which already restricts access to your account.

#### Choosing where secrets are kept

TA keeps secrets (the root key, the audit key, the credential vault key and the human credential from `ta login`) either in the OS keychain or in owner-only files (mode 0600) in the state directories above. One persistent per-user choice covers every TA process, including the daemon and the Wayfinder poller, which an environment variable cannot do.

The mode is resolved in one place, first match wins:

| Order | Source | Result |
|---|---|---|
| 1 | `TA_NO_KEYCHAIN` set (any value) | file |
| 2 | running inside a cargo test binary | file (tests never touch the real keychain) |
| 3 | the file `custody` in the per-user state directory (`~/.config/ta/human/custody`, or `$TA_USER_STATE_DIR/custody`) holding exactly `file` or `keychain` | that mode |
| 4 | nothing set | keychain (the production default) |

A custody file with any other content is ignored with a warning that names the file and the accepted values.

```bash
ta credentials custody status     # effective mode, why, and (macOS) whether this ta binary has a Team ID
ta credentials custody file       # use owner-only files; moves this project's secrets with a verified copy
ta credentials custody keychain   # use the OS keychain; moves this project's secrets with a verified copy
```

`file` and `keychain` copy the root key, audit key, vault key and human credential of the current project to the new store, read each copy back and compare it, and only then write the custody file. They never overwrite a different value in the destination, never create a replacement over a secret they cannot read (a locked or denied keychain fails with what was attempted and what to do), and never delete the old copies: they print the exact `security delete-generic-password -s ... -a ...` (or `rm`) commands for you to run once you are satisfied. Run `ta daemon restart` afterwards so a running daemon picks the change up.

**Why this matters on macOS.** Every keychain item carries a partition list. A binary signed with a self-signed local certificate has no Team ID, so macOS identifies it by its cdhash, and every rebuild is a new identity that prompts again for every item. Signing with a stable local certificate fixes only the app list, not the partition list. `ta credentials custody status` shows whether the running `ta` has a Team ID. Developers building from source get file custody by default: `./install_local.sh` writes `file` to the custody file when the signed binary has no Team ID (and never overwrites an existing file). If the keychain already holds TA secrets the installer leaves the mode alone and tells you to run `ta credentials custody file`, which migrates them first. To use the keychain on a dev machine, create your own Apple Development certificate, put its name in `.env.local` as `TA_CODESIGN_IDENTITY`, re-run `./install_local.sh`, then run `ta credentials custody keychain`.

**Project id.** The first time a project stores a secret, TA writes a random-salted id such as `p_3f9c...` into `<project>/.ta/project-id` (not a secret; it is git-ignored, as is `.ta/setup-progress.json`). Read-only commands such as `ta show state` and `ta doctor` never create it. Two projects never share a state directory: if you copy a project, the copy gets its own id, and if you move a project, it keeps its id and its keys.

**Daemon pid and port file.** This does not move. The daemon still writes `<project>/.ta/daemon.pid`, with the lines `pid=`, `bind=host:port`, `port=` and `log=`. Installers and tools should keep reading it from there.

#### The credential vault key

`ta credentials add` keeps credentials in `.ta/credentials.json`, encrypted with an `age` key. Whoever holds that key can decrypt the vault, so the key must not sit next to the vault where an agent can read it.

- **OS keychain first.** The key goes in the OS keychain (service `trusted-autonomy-vault`) whenever one is usable.
- **Otherwise an owner-only file in the state directory.** The fallback is `secrets/vault-key` under the project's state directory (`ta show state` prints the path), mode 0600, never `.ta/credentials.key` in the project.
- **A file credential store in the project tree is not safe from agents.** An agent that can read your project can read `.ta/credentials.key` or any `*.cred` file in it. Use the keychain or the state directory, and keep service-account files outside the project.

Older installs have the key at `.ta/credentials.key`. TA keeps opening the vault with it and warns, and `ta doctor` reports it. Move it with:

```bash
ta doctor --fix --only secrets
```

The copy is re-read and compared before `.ta/credentials.key` is removed, a second run does nothing, and if the state directory already holds a different key nothing is deleted. Under the strict posture TA refuses the key in the project tree and tells you to run this command.

`ta doctor` also flags every plaintext `*.cred` file in the project root and in `.ta/` (for example a `.ta/wayfinder-service-account.cred` written by a pairing script). TA cannot move such a file for the script that reads it, so the finding is manual: store the secret with `ta credentials add`, or keep the file in the state directory and point the script there, then delete the copy in the project. When the project's VCS (git, svn, Perforce or a plugin) does not ignore the file, the finding adds `(not ignored by <vcs>: it can be committed)` and the fix says how to remove it from version control (for git: `git rm --cached -- <file>`) and to rotate the credential, since it may already be in history.

#### Moving an existing install out of the project tree

Installs created before this change have keys and tokens inside `.ta/`. TA keeps working with them, but warns every time and tells you what to do:

```bash
ta doctor                       # reports old-location keys, tokens and NATS data
ta doctor --fix --only secrets  # moves them to the state directory
ta daemon restart    # the daemon picks up the new locations
```

`ta doctor --fix` copies each item, **re-reads the copy to verify it**, and only then removes the old one. If the new location already holds a different value, nothing is deleted: both are kept and you are told which to resolve. It is safe to run again, and every move, conflict or failure is written to the audit log (names and locations only, never the secret). Stop NATS before running it if it was using the old `nats-jetstream` directory. It also removes any bearer token an older version left in `.ta/team-sessions/*/state.json` or in a staging workspace.

**Strict posture.** Under `strict`, TA refuses any old-location secret instead of reading it, and the daemon will not start while one exists. Turn it on with `TA_POSTURE=strict`, or by putting the word `strict` in a file named `posture` in the state root (that file is outside every project, so an agent cannot loosen it from staging). Run `ta doctor --fix` first; `ta doctor` reports old-location secrets as a failure under `strict`.

#### Team-session tokens are never stored

A team session's whiteboard token is no longer saved in `state.json`. When the daemon launches a role it mints a fresh token for that role and passes it in the launched process's environment (`TA_WHITEBOARD_TOKEN`, `TA_WHITEBOARD_TEAM_SESSION`, `TA_WHITEBOARD_SOURCE_DIR`). The agent's MCP config contains only the `${TA_WHITEBOARD_TOKEN:-}` placeholder. No file under `<project>/.ta/` contains a token.

#### Signed audit checkpoints

The goal audit ledger is hash-chained, but someone who can rewrite the file can rewrite the whole chain. When a project has an audit key, TA signs the ledger's head into the state directory every 10 entries, so truncation or rewriting is detected even if the chain was recomputed.

```bash
ta audit ledger checkpoint --create-key   # create the audit key (kept in the state directory) and sign now
ta audit ledger checkpoint                # sign the current head on demand
ta audit ledger verify                    # checks the chain, the HMACs and the signed checkpoints
ta audit ledger gc --older-than 1y        # records a signed "new epoch" so the shorter ledger is accepted
```

`ta audit ledger verify` fails (non-zero exit) when signed checkpoints exist, or the project has an audit key, but the key cannot be loaded (missing, unreadable, or its state directory unusable), because the checkpoints then cannot be checked. The message names the key location it tried and how to fix it: restore the key from a backup, or, if it is lost for good, remove any corrupt key file and run `ta audit ledger checkpoint --create-key` (older checkpoints will no longer verify). A project that never had a key or checkpoints still verifies on the hash chain alone. Ledger appends are never blocked by an unavailable key; only verification fails closed.

To verify the hash chain only and knowingly leave the checkpoints unchecked, for example in a script that runs while the key is unavailable:

```bash
ta audit ledger verify --skip-checkpoints   # succeeds, but prints "NOT VERIFIED" for what it skipped
```

Persona and agent-config hashes are pinned in `config-hashes.json` in the same directory, outside anything a project file can edit.

**Honest limit.** These locations stop an agent from reaching the secrets through the project tree and keep them out of backups of it. A process running as your own OS user, without the OS sandbox, can still read your state directory or ask the keychain. The sandbox phases make that a wall.

`ta doctor` has a **Key custody** line for the macOS dev case: it warns when the effective custody is `keychain` but the running `ta` binary has no Apple Team ID, because macOS then re-prompts after every rebuild. The fix it prints is `ta credentials custody file` (run once in every project that has a `.ta/credentials.json`; the mode is per user) or signing with your own Apple Development certificate via `TA_CODESIGN_IDENTITY`. The check never reads the keychain. Contributors: see "Local setup: keys, keychain and custody" in `CONTRIBUTING.md`.

For each secret, where it lives, who can read it, what an agent can and cannot see, what CI checks and what it does not, and how to recover a lost or leaked key, see [docs/security/KEY-CUSTODY.md](security/KEY-CUSTODY.md).

### Human-Asserted Actions

A system that is not the CLI (Wayfinder, Studio, a chat channel) cannot hold your credential, but it can prove which human clicked. Its signing service signs a short-lived assertion, the poller relays it verbatim, and TA, the only verifier, acts. A relay service account can read the feed and relay an assertion but can never approve, deny or answer on its own authority, so a leaked poller token approves nothing.

```
person in the signing system  ->  signing service (signs the assertion)  ->  queue
poller (relays verbatim, cannot sign)  ->  TA daemon (verifies the assertion, acts)
```

#### Pair the install

```bash
ta show install                                  # this install's id and registered key ids
ta keys add --kid org-1 --pub ./org-1.pub        # register the signing key (base64 32-byte Ed25519 public key)
ta keys add --kid org-1 --pub ./org-1.pub --maintainer-roles owner,admin --role-order member,admin,owner
ta keys list                                     # kid and fingerprint, never key material
ta keys remove --kid org-1
```

The install id is generated on first start and kept in the per-user state directory (`~/.config/ta/human/install-id`, never in a project). The signer puts it in the `aud` claim.

**The install id is per user, not per project, by design.** It names this installation of TA for you (the assertion audience), so one signing setup serves every project you run. Using an assertion on the wrong project is prevented by the `item_id` and `project_id` claims, which TA checks against the request and the item (rule 4 below), not by the audience. A copied assertion for another project's item, or for another item, is refused. The key registry is `~/.config/ta/human/assertion-keys.json`; the daemon reads it on each request, so no restart is needed. There is one `kid` per organization, so rotation is: add the new `kid`, switch the signer, then remove the old one. `--maintainer-roles` (default `admin,owner`) names the roles that may act on an "any maintainer" item. `--role-order` (default `member,admin,owner`, lowest first) makes a higher role satisfy a lower one. A key also has an `escalation_min_role` (default `member`), the lowest role whose `escalated` claim TA will honor for a rerouted item. `ta keys list` and the feed metadata show all three settings.

Give the poller a token with the scope `relay` (`read` and `write` tokens keep their meaning). A relay token can read the feed and call `act`, and counts as a human for nothing. Mint it from the CLI instead of editing a file by hand:

```bash
ta token create --kind daemon --scope relay --label wayfinder-poller --expires 90d
ta token list --kind daemon                      # id, label, scope, created, expires, status, digest prefix
ta token revoke wayfinder-poller --kind daemon   # by label or id; effective on the next request
```

The token is printed once at creation. Copy it into the poller's configuration then; TA stores only its SHA-256 digest, so it cannot be shown again (mint a new one if it is lost). The store is `daemon-tokens.json` in the per-user state directory, not in the project; `ta show state` prints the exact path. `--expires` takes `30d`, `12h` or `90m`; omit it for a token that does not expire. Creating and revoking a token are recorded in the audit log (label, scope and id, never the secret). The daemon picks up new and revoked tokens without a restart. Older plaintext entries in the file are still accepted, and `ta token list --kind daemon` flags them so you can replace them.

#### The assertion

Compact form, three base64url (no padding) segments joined by dots: `header.claims.signature`. The signature is Ed25519 over the ASCII bytes of `header.claims` (the first two segments, dot included).

Header:

```json
{"alg": "EdDSA", "kid": "org-1"}
```

Claims:

```json
{
  "user_id": "user-123",
  "email": "michael@example.com",
  "action": "approve",
  "item_id": "att_draft_3f2a9c10-...",
  "project_id": "web-app",
  "aud": "ta_install_9f3c0b7e51d24a68b7a1c4d2e8f60a13",
  "role": "admin",
  "escalated": false,
  "self_approval_permitted": false,
  "item_digest": "sha256:7c0e...",
  "jti": "5b1f9c2e-6d3a-4e07-9a52-0c8f1e4d7a90",
  "iat": 1791700000,
  "exp": 1791700060
}
```

For `answer`, add `"answer_sha256": "sha256:<hex of the UTF-8 answer text>"`. `role` is the role the signer checked the user against. `self_approval_permitted` defaults to false and is set only when the acting user is the requester of the item and either they are the sole eligible approver or the project owner allowed self-approval. Unknown claims are ignored (the signature still covers them) and logged at debug level, so the signer can add claims without a TA release.

TA checks all of these and refuses with the specific reason when one fails:

1. `kid` is registered, and 2. the algorithm is exactly `EdDSA` and the signature is valid. (An unknown `kid`, a wrong algorithm and a bad signature all give the same message, so a probe learns nothing about which keys exist.)
3. `aud` is this install's id.
4. `action`, `item_id` and `project_id` match the request and the item.
5. `exp` is at most 60 seconds after `iat`, has not passed, and `iat` is not more than 30 seconds in the future.
6. `jti` has not been used. TA keeps a replay cache of used ids for 5 minutes (more than twice the maximum lifetime) and persists it in the per-user state directory (`assertion-replay.jsonl`), so a daemon restart does not reopen the window. An assertion that is refused for any other reason does not use up its `jti`.
7. The signer may act on the item: for `waiting_on.type = user`, `user_id` equals the value; for `role`, `role` satisfies the named role by rank (an `owner` can act on an `admin` item); for `any_maintainer`, `role` is one of the key's maintainer roles. A member can never act on an "any maintainer" item, even if the signer mistakenly signs. Whoever holds the role is the signing system's call; TA verifies only this floor. A `user` item whose named user is a viewer is rerouted by the signing system to the nearest eligible role; for that case alone TA accepts a different `user_id` if `claims.escalated` is true and `claims.role` ranks at or above the key's `escalation_min_role` (set with `ta keys add --escalation-min-role`, default `member`). It applies to approve, deny and answer only, never to apply, commands or shutdown, and never when the `role` claim is absent; a refusal names which condition failed. The audit record keeps `escalated: true` and `rerouted_from`, the original assignee. The local credential counts as a maintainer.
8. No self-approval of agent-originated work (items with a review packet) by default: `approve` or `deny` by the item's requester is refused unless `self_approval_permitted` is true. An accepted self-approval is recorded with `self_approved: true`, the user, item and time in the audit log. Answers are exempt, because a question waits on its requester.
9. Bound to what the person saw: for `approve` and `deny`, `item_digest` must equal the item's current digest, otherwise TA refuses with "item changed, refresh and review again" and acts on nothing; for `answer`, `answer_sha256` must equal the SHA-256 of the relayed `answer`, so a stolen poller token cannot swap an answer.
10. Escalation: when the signer escalates to a higher role because nobody holds the named one, `role` is the role the person actually holds with `"escalated": true`; TA accepts it under rule 7 and records `escalated: true`.

#### Act on an item

```bash
curl -s -X POST http://127.0.0.1:7700/api/attention/att_draft_3f2a9c10-.../act \
  -H "Authorization: Bearer $RELAY_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"action": "approve", "assertion": "eyJhbGciOiJFZERTQSIs...eyJ1c2VyX2lkIjoi...c2lnbmF0dXJl"}'
```

`action` is `approve`, `deny` (optional `reason`) or `answer` (with `answer`). Approve and deny apply to `draft_review` items, answer to `agent_question` items. Apply, command execution and shutdown are not available here; they need the credential on their own routes. Instead of an assertion, the call may carry the local human credential (`X-TA-Human-Credential`), which is how the CLI and Studio use the same endpoint.

Success:

```json
{
  "status": "resolved",
  "acted": true,
  "item_id": "att_draft_3f2a9c10-...",
  "action": "approve",
  "result": {"draft_id": "3f2a9c10-...", "status": "approved"},
  "accepted_assertion": {"jti": "5b1f9c2e-...", "user_id": "user-123", "action": "approve", "at": "2026-10-11T09:20:41Z", "escalated": false, "self_approved": false}
}
```

The item moves to `resolved` and `attention.resolved` is sent once. The draft records the asserting user (`approved_by: "user-123"`); an answer records the user as `responder_id`. Every accepted action is also written to `.ta/attention/audit.jsonl` with the user, item, action, key id, `jti`, `escalated` and `self_approved`.

The first valid action wins, and repeated delivery is safe. If the item is already resolved, TA acts on nothing and returns the original result (to the same assertion again, `replayed` is true):

```json
{
  "status": "already_resolved",
  "acted": false,
  "replayed": true,
  "item_id": "att_draft_3f2a9c10-...",
  "original_action": "approve",
  "original_result": {"draft_id": "3f2a9c10-...", "status": "approved"},
  "resolved_at": "2026-10-11T09:20:41Z",
  "accepted_assertions": [{"jti": "5b1f9c2e-...", "user_id": "user-123", "action": "approve", "at": "2026-10-11T09:20:41Z", "escalated": false, "self_approved": false}]
}
```

(A caller with neither the credential nor a signature TA can verify gets nothing: it is refused, so a probe cannot read resolutions.)

A refusal states what happened, what was attempted and what to do, with a machine-readable `reason`:

```json
{
  "error": "POST /api/attention/att_draft_3f2a9c10-.../act refused: item changed, refresh and review again. The assertion's item_digest is not the item's current digest, so nothing was done.",
  "hint": "Fix the assertion and retry; nothing was done.",
  "reason": "item_changed"
}
```

`reason` is one of `no_proof`, `assertion_malformed`, `assertion_rejected`, `wrong_audience`, `claim_mismatch`, `expired`, `not_yet_valid`, `bad_lifetime`, `replayed`, `not_permitted`, `self_approval`, `item_changed`, `answer_changed`. Without any proof (including a relay token alone) the answer is HTTP 403 with `reason: "no_proof"`.

The verification mechanism is behind one trait (`AssertionVerifier` in the daemon's `assertion` module), so a different scheme can replace Ed25519 without touching any route.

#### Check your signer against the golden vectors

`docs/superpowers/specs/attention-test-vectors.json` is a set of known-answer vectors generated by TA's own code. A system that builds item digests, signs assertions or relays them can check itself against TA without a running install. It has three parts.

- `test_key`: a fixed Ed25519 key pair, marked **TEST ONLY** (the private seed is public on purpose; never register it with a real install). Use the seed to sign, or the public key to check signatures.
- `items`: attention items with the exact `canonical_json` that was hashed and the expected `item_digest`. Cases: a draft review with and without provenance (`null`), an empty-string excerpt, an agent question, a unicode summary in NFC and in NFD, and summaries of exactly 280 and of 281 characters. Recompute each digest from the item fields and compare.
- `vectors`: each is a complete case with the fixed `now` (a unix time to evaluate at, not the wall clock), the install id (`aud`), the registered key entry (`kid`, `maintainer_roles`, `role_order`, `escalation_min_role`), the item state it applies to, the relayed `request`, the signed `assertion` and its `header` and `claims`, and the `expect`ed result: `accept` with the verified user, role, `escalated` and `self_approved`, or `refuse` with the exact `reason`.

To use it from another system:

1. Digests: for every item, rebuild the object `{id, kind, summary, provenance, actions}`, canonicalize it (sorted keys, no whitespace, UTF-8) and check `sha256:` plus the hex digest equals `item_digest`. A mismatch here means every real assertion would be refused with `item_changed`.
2. Signing: use `private_seed_hex` as the Ed25519 seed, build the `claims` of a positive vector yourself, sign `base64url(header).base64url(claims)`, and check your signature equals the vector's `assertion`. Ed25519 signatures are deterministic, so they match byte for byte when the segments are serialized identically; a different JSON key order is valid for TA but gives a different signature, so compare by verifying rather than by bytes if you serialize differently.
3. Verifying (optional, if you re-implement the checks): register `registered_key` with the test public key, evaluate at `now`, and compare with `expect`. If `presented_twice` is true the first presentation must be accepted and `expect` describes the second.
4. Relaying: the `reason` of a refusal is the `reason` field of the 403 from `POST /api/attention/{id}/act`.

Facts the vectors pin down that a signer must follow:

- TA does **not** normalize unicode. The NFC and NFD items have different digests, so sign exactly the summary bytes the feed published. TA only turns control characters into spaces, collapses whitespace runs, trims, and caps the summary at 280 characters.
- A summary of exactly 280 characters is kept; a longer one is truncated to 277 characters plus `...` (it is not refused), and the digest covers the truncated text.
- `answer_sha256` is over the exact relayed answer, trailing whitespace included. A hash over the trimmed text is refused with `answer_changed` when the relayed text is not trimmed.
- An unknown `kid`, a wrong algorithm and a bad signature all return `assertion_rejected`.
- One vector, `escalated_viewer_reroute`, is marked `pending`: it is filled in when the escalated reroute is implemented, and has no assertion or expectation until then.

The file is generated and guarded by tests: a TA test fails if the committed file differs from what the code generates, and another runs every active vector through the real verifier. After an intended change to the contract, regenerate and commit it:

```bash
TA_REGENERATE_VECTORS=1 ./dev cargo test -p ta-daemon attention::vectors
```

### Security Levels (`[security]`)

TA supports three named security presets. A single `level` setting in `workflow.toml` controls a bundle of defaults; any individual setting can always override the preset.

```toml
[security]
level = "mid"   # "low" | "mid" | "high"
```

**Level defaults:**

| Capability | `low` (default) | `mid` (team) | `high` (regulated) |
|---|---|---|---|
| Process sandbox | off | on | on (warns if disabled) |
| Forbidden shell patterns | none | `rm -rf`, `sudo`, `curl\|bash` | explicit allowlist only |
| Web search | enabled | enabled | disabled |
| Approval gate | view→apply | view→apply | approve required before apply |
| Audit trail | local JSONL | SHA-256 hash chain | HMAC-SHA256 signed chain |
| Constitution violations | warn, continue | warn, continue | block draft + log for follow-up |
| Secret scanning | warn | warn | block apply |
| `ta status` badge | not shown | `[mid]` | `[high]` + active overrides |

**Setting a level:**

```toml
# .ta/workflow.toml

[security]
level = "high"

# Individual overrides always win:
[security]
level = "mid"
extra_forbidden_tools = ["Bash(*aws*)", "Bash(*gcloud*)"]
```

**Secret Scanning**

The scanner runs over all staged artifact text content at `ta draft apply` time and classifies each finding into one of three levels:

| Level | Label | Description | Action |
|-------|-------|-------------|--------|
| `RealCredential` | `[error]` | Literal token with known-service prefix (Slack `xoxb-*`, Anthropic `sk-ant-*`, GitHub `ghp_*`, Discord, AWS) or high Shannon entropy | Always shown; blocks apply at `security.level = "high"` |
| `Ambiguous` | `[warn]` | Matches a secret pattern but evidence is insufficient to confirm | Always shown; never blocks |
| `DocExample` | `[info]` | Recognized documentation placeholder (`your_token_here`, `<your_token>`, `...`) | Suppressed by default — never blocks |

This means `export TA_SLACK_BOT_TOKEN=your_token_here` in `USAGE.md` is silently ignored, while a real `xoxb-1234-...` token is flagged as `[error]`.

**Repository secret scan (contributors)**

CI runs a fast pattern scan over every file in the repository and fails on a real-shaped secret (Stripe-style `sk-live-`/`sk_test_` keys, Anthropic and OpenAI keys, GitHub tokens, Slack tokens, AWS key ids, Google API keys, age secret keys, `tahc_` human credentials, PEM private key blocks) outside an allowlisted path. It also fails on a tracked or not-ignored file that is named like a secret (`.ta/credentials.json`, `.ta/*.key`, `.ta/*.pem`, `.ta/*.cred`, any `*.cred`), whatever its content, because the vault is binary ciphertext that a text scan cannot read. Run it before pushing:

```bash
scripts/secret-scan.sh              # scan the repo; prints file:line and the pattern on a hit
scripts/secret-scan.sh --self-test  # prove the scanner catches a planted secret
```

Placeholders such as `sk-ant-...`, `ghp_xxx` or `your_token_here` do not match and need no allowlisting. In tests, use a plain sentinel (`FAKE_API_KEY_FOR_TESTS`). When a test must exercise a scanner or redactor with a key-shaped value, build it at runtime so the literal is not in source:

```rust
let key = format!("{}{}", "sk-ant-api03-", "A".repeat(24));
```

If a shaped literal must stay verbatim, add its path glob to `scripts/secret-scan.allowlist` with a comment saying why. Lines may use CRLF endings, and `*` matches across `/`. Paths covered by `.gitguardian.yaml` should stay in sync with the allowlist.

**Scan modes** (set via `[security] level` or override):

- `warn` (default for `low`/`mid`): prints real and ambiguous findings, continues.
- `block` (default for `high`): prints findings, aborts apply when real credentials are detected.
- `off`: disables scanning entirely — must be set explicitly.

**`real_credential_action`** — fine-grained control over real credential handling:

```toml
[security]
level = "mid"
real_credential_action = "error"   # "error" (default) | "warn" | "block"
```

- `"error"` (default): always shown as `[error]`; blocks apply only when `level = "high"`.
- `"warn"`: always shown as `[warn]`; never blocks regardless of level.
- `"block"`: always blocks apply regardless of security level.

**What to do when a real credential is flagged:**

1. Remove the credential from the staged files.
2. **Rotate the secret** — the credential may have been in a diff or log. Rotation is always required for real credentials, even if apply was not blocked.
3. Or add the path to `.ta-secret-ignore` if the match is a known false positive (e.g., a test fixture with a synthetic token).

To exclude a path from scanning, add it to `.ta-secret-ignore` (one glob pattern per line, same syntax as `.taignore`):

```
fixtures/**
tests/data/*.env
```

When `ta draft apply --git-commit` is used, the scanner also checks the committed diff after the commit is created. If real credentials are found in the commit, you are prompted to rotate and optionally amend the commit before pushing.

**Audit chain verification** (`mid` and `high`):

```bash
ta audit verify          # checks SHA-256 hash chain integrity
ta audit verify --full   # also verifies HMAC signatures (high only)
```

For `high` mode, TA generates a per-project HMAC key at `.ta/audit.key` on first run. The key is 32 bytes of random data stored as hex. Keep it in your repo's secure storage alongside your deployment secrets.

**`ta init` prompt:** When running interactively, `ta init` asks for a security level and writes the `[security]` section to `workflow.toml`.

**Relationship to SecureTA (SA):** Security levels (`low`/`mid`/`high`) are a configuration layer on top of the standard TA runtime. Full OS-level isolation (OCI containers, gVisor, TPM attestation) is provided by SecureTA and sits above `high`. Security levels are not a substitute for SecureTA when operating in regulated environments that require OS-boundary enforcement.

### Commit Co-Authorship

Every commit made through `ta draft apply` includes a `Co-Authored-By` trailer. This gives TA shared credit alongside the human author in GitHub's contribution graph, PR history, and `git log`.

The default co-author is `Trusted Autonomy <266386695+trustedautonomy-agent@users.noreply.github.com>`. To make this appear in GitHub's contribution graph, the email must match a verified email on a GitHub account.

Configure per-project in `.ta/workflow.toml`:

```toml
[submit]
# Default — shows as TA co-authored on GitHub (requires matching GitHub account)
co_author = "Trusted Autonomy <266386695+trustedautonomy-agent@users.noreply.github.com>"

# Use your org's bot account
co_author = "my-org-ta-bot <ta-bot@myorg.com>"

# Disable co-author trailer entirely
co_author = ""
```

The resulting commit looks like:

```
Add input validation to the API

Goal-ID: a1b2c3d4-...
PR-ID: e5f6g7h8-...
Phase: v0.3.1

Co-Authored-By: Trusted Autonomy <266386695+trustedautonomy-agent@users.noreply.github.com>
```

### Messaging Adapters

TA can read your inbox and create email drafts through pluggable messaging adapter plugins. Each provider (Gmail, Outlook, IMAP) is a separate binary that speaks the same JSON-over-stdio protocol as VCS adapter plugins.

**Safety guarantee**: TA never sends email. Plugins expose only `fetch` (read) and `create_draft` (write to Drafts folder). The `send` operation is intentionally absent from the protocol — it doesn't exist as a variant. The user sends from their native email client.

#### Setting up a provider

```bash
# Gmail (OAuth2)
ta adapter setup messaging/gmail

# Outlook / Microsoft 365 (OAuth2)
ta adapter setup messaging/outlook

# Any IMAP server (app password)
ta adapter setup messaging/imap
```

The setup wizard walks you through OAuth2 consent (Gmail/Outlook) or prompts for your IMAP credentials (masked input). Tokens are stored in the OS keychain under `ta-messaging:<provider>:<address>` — never written in plaintext to disk.

#### Checking connectivity

```bash
ta adapter health messaging
```

Output example:
```
Messaging adapter health:

  gmail   (global)  OK  — gmail <me@example.com>
  imap    (project) OK  — imap <me@fastmail.com>

All reachable providers are healthy.
```

#### Reviewing the draft audit log

Every draft TA creates is recorded in `.ta/messaging-audit.jsonl`:

```bash
# Show all drafts
ta audit messaging

# Filter by provider
ta audit messaging --provider gmail

# Show only unsent drafts
ta audit messaging --state drafted

# Show the 10 most recent
ta audit messaging -n 10
```

#### Plugin protocol

Messaging plugins speak JSON-over-stdio (one request line in, one response line out). Supported operations:

| Op | Direction | Description |
|----|-----------|-------------|
| `fetch` | TA→plugin | Fetch messages since a watermark timestamp |
| `create_draft` | TA→plugin | Write a draft to the provider's Drafts folder |
| `draft_status` | TA→plugin | Poll whether a draft was sent, discarded, or still open |
| `health` | TA→plugin | Connectivity + credential check |
| `capabilities` | TA→plugin | Advertise which ops the plugin supports |

There is no `send` op. This boundary is enforced at the type level.

#### Writing a community plugin

Any executable named `ta-messaging-<provider>` on `$PATH` is auto-discovered. Or place a directory with a `plugin.toml` manifest in `~/.config/ta/plugins/messaging/<provider>/`.

Minimal `plugin.toml`:
```toml
name = "fastmail"
version = "0.1.0"
type = "messaging"
command = "ta-messaging-fastmail"
capabilities = ["fetch", "create_draft", "health"]
```

The plugin reads one JSON request from stdin and writes one JSON response to stdout:

```json
// Request
{"op":"health"}

// Response (success)
{"ok":true,"address":"me@fastmail.com","provider":"fastmail"}

// Response (error)
{"ok":false,"error":"IMAP connection refused: Connection refused (os error 111)"}
```

See the built-in `plugins/messaging/ta-messaging-imap/` source for a complete reference implementation.

---

### Email Assistant Workflow

The `email-manager` workflow automates email triage and reply drafting. It fetches new messages, evaluates filter rules, runs a reply-drafting agent goal per message, runs a supervisor check, and pushes approved drafts to your email Drafts folder. You review, edit, and send — TA never sends.

#### Setup

```bash
# 1. Install a messaging adapter
ta adapter setup messaging/gmail

# 2. Create your config and email constitution
ta workflow init email-manager

# 3. Edit your constitution to match your voice and policy
#    ~/.config/ta/email-constitution.md

# 4. Edit your config to set your account
#    ~/.config/ta/workflows/email-manager.toml
#    Set account = "you@example.com"

# 5. Run
ta workflow run email-manager
```

#### Config (`email-manager.toml`)

```toml
[workflow]
name            = "email-manager"
adapter         = "messaging/gmail"
account         = "me@example.com"
run_every       = "30min"           # optional — enables daemon scheduling
constitution    = "~/.config/ta/email-constitution.md"
max_messages_per_run = 50

[supervisor]
# Confidence below this → review queue instead of Drafts
min_confidence  = 0.80
# Always flag if these phrases appear in the reply body
flag_if_contains = ["I promise", "I guarantee", "by tomorrow"]

[[filter]]
name            = "newsletters"
subject_contains = ["unsubscribe", "newsletter"]
action          = "ignore"

[[filter]]
name            = "legal"
subject_contains = ["legal notice", "lawsuit"]
action          = "escalate"
```

**Filter actions:**

| Action | Behaviour |
|--------|-----------|
| `reply` | Draft a reply and run supervisor check |
| `ignore` | Drop silently — no draft, no flag |
| `flag` | Send directly to review queue without drafting |
| `escalate` | Review queue with "requires human judgment" note |

No matching rule → defaults to `reply`.

#### Email Constitution

The constitution is a Markdown file that defines your voice and policy. TA injects it verbatim into every reply-drafting goal prompt and supervisor check.

Key sections to configure:
- **Voice & Tone** — writing style, formality level
- **Topics to Engage** — what you're comfortable replying to automatically
- **Topics to Escalate** — what must always go to human review (legal, HR, pricing)
- **Forbidden Phrases** — belt-and-suspenders checks (`flag_if_contains` in config)
- **Sign-Off Format** — how every reply ends

Run `ta workflow init email-manager` to create a starter constitution at `~/.config/ta/email-constitution.md`.

#### Supervisor Check

After each reply goal completes, the supervisor checks:
1. Confidence ≥ `min_confidence` (default 0.80)
2. Body does not contain any `flag_if_contains` phrases

**Pass** → `create_draft` is called; draft appears in your email client's Drafts folder.  
**Fail** → Entry added to `.ta/email-review-queue.jsonl`; no draft is created until you approve.

#### Reviewing Flagged Items

```bash
# Show queue and last run stats
ta workflow status email-manager

# Show the draft audit log
ta audit messaging
```

The review queue shows flagged/escalated messages with the supervisor's flag reason. Items with an attached draft show `[draft attached]`.

#### One-Off Catch-Up Run

```bash
# Fetch and process everything since a specific date
ta workflow run email-manager --since 2026-04-01T00:00:00Z

# Dry run — shows what would happen, creates no drafts
ta workflow run email-manager --dry-run
```

#### Scheduling

**Daemon scheduler** (requires `ta serve` running):

Add `run_every = "30min"` to `[workflow]` in `email-manager.toml`. The daemon will register the schedule automatically on next start.

**Cron** (no daemon required):

```cron
# Run every 30 minutes
*/30 * * * * /usr/local/bin/ta workflow run email-manager
```

**Windows Task Scheduler**:

```
Action: Start a program
Program: C:\Users\<you>\.cargo\bin\ta.exe
Arguments: workflow run email-manager
Schedule: Every 30 minutes
```

#### Draft Audit Log

Every created draft is recorded in `.ta/messaging-audit.jsonl`:

```bash
ta audit messaging             # all drafts
ta audit messaging -n 10       # 10 most recent
ta audit messaging --state drafted  # only unsent drafts
```

Fields logged per draft: `draft_id`, `provider`, `to`, `subject`, `created_at`, `state` (drafted/sent/discarded), `supervisor_score`, `constitution_check_passed`.

---

### Social Media Adapter

TA can draft and schedule social media posts through pluggable social adapter plugins. Each platform (LinkedIn, X, Buffer) is a separate binary that speaks the same JSON-over-stdio protocol as messaging plugins. **TA never publishes autonomously** — it creates drafts or scheduled posts; you publish from your platform's own UI.

#### Supported Platforms

| Plugin | Platform | Draft | Schedule | Cross-platform |
|--------|----------|-------|----------|----------------|
| `ta-social-linkedin` | LinkedIn | ✓ | ✓ | No |
| `ta-social-x` | X (Twitter) | ✓ (Basic+ API tier) | ✓ (Basic+ API tier) | No |
| `ta-social-buffer` | Buffer | ✓ | ✓ | Yes — fans out to all connected profiles |

**Buffer** is the recommended choice for cross-platform content: one `create_draft` call creates drafts on LinkedIn, X, and Instagram simultaneously via your connected Buffer profiles.

#### Plugin Setup

```bash
# LinkedIn (OAuth2 PKCE)
ta adapter setup social/linkedin

# X / Twitter (OAuth2 — requires Basic API tier for drafts)
ta adapter setup social/x

# Buffer (OAuth2 — cross-platform scheduler)
ta adapter setup social/buffer

# Verify all configured platforms
ta adapter health social
```

Each platform stores its OAuth2 token in the OS keychain under `ta-social:<platform>:<handle>`.

**X API tier note**: Draft and scheduled tweets require the X API **Basic tier** or higher. The Free tier supports health checks only. Check your tier at the [X Developer Portal](https://developer.twitter.com/en/portal/dashboard).

#### Drafts vs Scheduled Posts

Two operations are available:

- **`create_draft`** — Creates a draft in the platform's native draft state. The draft appears in your LinkedIn, X, or Buffer draft queue. You review and publish when ready.
- **`create_scheduled`** — Queues the post to go live at a specified time. The platform (or Buffer) sends it automatically. You can still edit or cancel it before the scheduled time.

```bash
# Draft mode: creates post as draft, you publish manually
ta run "Draft a LinkedIn post about the cinepipe project launch — professional tone, \
        highlight the AI pipeline angle, no specific client names"

# Scheduled mode: post goes live at the configured time
ta run "Write a week of X posts for the TA public alpha — one per day, consistent voice, \
        link to the GitHub release" \
        --persona content-writer
```

#### Supervisory Review

All social content goes through the same supervisor gate as email. Before any draft is created:

1. **Constitution check** — the post is checked against your voice and style policy (`~/.config/ta/social-constitution.md`)
2. **Confidence scoring** — if confidence falls below `min_confidence`, the post goes to the TA review queue
3. **Flag phrases** — any `flag_if_contains` match routes to review instead of creating the draft
4. **Unverified claims** — optional heuristic check for patterns like "guaranteed to" or "100% proven"
5. **Client name guard** — posts containing configured `blocked_client_names` are flagged unless `allow_client_names = true`

#### Workflow Template (`social-content.toml`)

The `social-content` workflow template handles recurring content goals:

```bash
# Initialize the template
ta workflow init social-content
# Edit ~/.config/ta/workflows/social-content.toml to configure your platforms and constitution

# Run a content goal
ta workflow run social-content --goal "Announce our v0.15.12 social media adapter release"
```

Key config options:

```toml
[workflow]
name            = "social-content"
platforms       = ["linkedin"]        # or ["buffer"] for cross-platform
mode            = "draft"             # or "scheduled"
constitution    = "~/.config/ta/social-constitution.md"

[supervisor]
min_confidence  = 0.80
flag_if_contains = ["I guarantee", "100% proven"]
check_unverified_claims = true
```

#### Social Audit Log

Every draft or scheduled post is recorded in `.ta/social-audit.jsonl`:

```bash
ta audit social                          # all records
ta audit social -n 10                    # 10 most recent
ta audit social --platform linkedin      # filter by platform
ta audit social --state draft            # only pending drafts
```

Fields logged per post: `post_id`, `platform`, `handle`, `body_preview` (first 100 chars), `created_at`, `state` (draft/published/deleted), `goal_id`, `supervisor_score`, `manually_approved`.

---

### VCS Adapters

TA uses pluggable adapters for version control operations. When `submit.adapter` is not explicitly set, TA auto-detects the VCS from the project directory:

| Adapter | Detection | Exclude patterns | Status |
|---------|-----------|-----------------|--------|
| `git` | `.git/` directory | `.git/` | Fully tested |
| `svn` | `.svn/` directory | `.svn/` | Stub (untested) |
| `perforce` | `.p4config` file or `P4CONFIG` env | `.p4config`, `.p4ignore` | Stub (untested) |
| `none` | Fallback | (none) | Fully tested |

Each adapter contributes VCS-specific exclude patterns that are merged with your `.taignore` and built-in defaults during staging. This means TA never copies VCS metadata into staging directories.

**Adapter operations:**

| Operation | Git | SVN | Perforce |
|-----------|-----|-----|----------|
| `prepare()` | Create feature branch | No-op | Create pending changelist |
| `commit()` | `git add` + `git commit` | `svn add` + `svn commit` | `p4 reconcile` + `p4 shelve` |
| `push()` | `git push` | No-op (commit is remote) | `p4 submit` |
| `open_review()` | `gh pr create` | No-op | Helix Swarm (if configured) |
| `sync_upstream()` | `git fetch` + merge/rebase/ff | `svn update` | `p4 sync` |
| `save_state()` | Save current branch | No-op | Save client/changelist |
| `restore_state()` | Switch back to original branch | No-op | Log restore |

**SVN and Perforce adapters are stubs** — they implement the correct protocol but have not been tested against real servers. If you use SVN or Perforce, please test and report issues.

**History queries for pollers and ingestion tools.** Tools that watch a project for changes (for example the Virtual Team wiki ingestion) must not run `git` themselves; they ask the adapter, so the same code works on every VCS. These read-only operations are available through `SourceAdapter`:

| Operation | Meaning |
|-----------|---------|
| `head_rev_id(root)` | The baseline to store: the revision of what is on disk now |
| `changed_paths_since(root, since_rev)` | Project-relative paths changed after `since_rev` (exclusive) up to the current head (inclusive); deletions included |
| `diff_since(root, since_rev, path, timeout)` | Zero-context unified diff of one path over the same range; the VCS tool runs without a shell and is killed when `timeout` elapses |

| | Git | SVN | Perforce | none |
|-|-----|-----|----------|------|
| revision | abbreviated commit SHA of `HEAD` | working-copy revision number (`svn update` advances it) | not supported | not supported |
| range | `since_rev..HEAD` tree diff, renames reported as delete + add | `since_rev` to the working-copy revision | | |

A result of "not supported" is `Ok(None)`: the VCS cannot answer and the caller should fall back to another strategy. It is not an error, and it is never an empty list. An error means the VCS supports the query but it failed (unknown revision, tool not installed, timeout); the message names the command and what to do. Record the new baseline with `head_rev_id` *before* calling `changed_paths_since` and store it only after the paths were processed, so a commit that lands in between is reported again rather than lost.

Perforce is not supported because `p4` reports depot paths, and mapping them to project-relative paths needs the client workspace view, which TA will not guess. External VCS plugins opt in per operation by listing `changed_paths_since` and/or `diff_since` in the `capabilities` of their handshake reply; their `revision_id` result is then the baseline. A plugin without the capability yields "not supported".

#### Using TA with Perforce

The Perforce VCS plugin (`plugins/vcs-perforce`) is a Python 3 script that wraps the `p4` CLI using TA's JSON-over-stdio plugin protocol.

**Prerequisites:**
- `p4` CLI installed and on `PATH`
- Environment variables set: `P4PORT`, `P4USER`, `P4CLIENT`

**Install the plugin:**

```bash
# Copy to user plugin directory
cp plugins/vcs-perforce ~/.config/ta/plugins/vcs/vcs-perforce
chmod +x ~/.config/ta/plugins/vcs/vcs-perforce

# Copy the manifest
cp plugins/vcs-perforce.toml ~/.config/ta/plugins/vcs/vcs-perforce.toml
```

**Configure your project to use Perforce:**

```toml
# .ta/workflow.toml
[submit]
adapter = "perforce"
workspace = "my-workspace"   # P4CLIENT value
```

Set up your environment:

```bash
export P4PORT=ssl:perforce.example.com:1666
export P4USER=alice
export P4CLIENT=alice-workspace
```

**Workflow with Perforce:**

```bash
# Start a goal — TA stages to .ta/staging/, agent works normally
ta run "Implement feature X"

# Review the draft — includes any validation log
ta draft view <id>

# Approve and apply — shelves a changelist in Perforce
ta draft apply <id>

# For direct submission (bypassing Swarm review):
ta draft apply <id> --no-review
```

**Shelving workflow**: By default, `ta draft apply` shelves the pending changelist (`p4 shelve`) so your team can review it in Helix Swarm before submission. When the review is approved, run `ta draft apply <id> --submit` to run `p4 submit`.

**Depot path scoping**: Add depot path patterns to your workflow config to limit what TA can touch:

```toml
[submit]
adapter = "perforce"
protected_paths = ["//depot/main/src/...", "//depot/main/tests/..."]
```

TA checks these patterns before submitting — any artifact outside the listed paths is blocked.

**Ignore file**: Add TA-local files to `.p4ignore`:

```
.ta/
.mcp.json
ONBOARDING.md
```

To explicitly select an adapter (bypassing auto-detection):

```toml
# .ta/workflow.toml
[submit]
adapter = "perforce"
```

**Build-time VCS revision**: The `ta` binary embeds a VCS revision at build time. Set `TA_REVISION` environment variable to override auto-detection (useful in CI for non-Git builds).

### Syncing Upstream (`ta sync`)

After a PR merges, your local branch is stale. `ta sync` pulls upstream changes through the configured VCS adapter:

```bash
ta sync
```

For Git, this runs `git fetch` followed by merge, rebase, or fast-forward depending on your configuration. If conflicts are detected, `ta sync` reports them without aborting — you resolve conflicts manually.

Configure sync behavior in `.ta/workflow.toml`:

```toml
[source.sync]
auto_sync = false    # auto-sync after ta draft apply (default: false)
strategy = "merge"   # "merge" (default), "rebase", or "ff-only"
remote = "origin"    # remote to sync from (default: "origin")
branch = "main"      # branch to sync from (default: "main")
```

**Auto-sync after apply**: Set `auto_sync = true` to automatically sync upstream after `ta draft apply` completes the submit workflow. If conflicts are found during auto-sync, a warning is printed and you can run `ta sync` manually to resolve.

**Shell shortcut**: In `ta shell`, type `sync` to run `ta sync` directly.

**Events**: `ta sync` emits `sync_completed` or `sync_conflict` events, which flow through channels and event routing like all other TA events.

### Building and Testing (`ta build`)

Run your project's build and test suite through TA's build adapter system:

```bash
# Build the project
ta build

# Build and run tests
ta build --test
```

TA auto-detects the build system by looking for `Cargo.toml` (Rust/Cargo), `package.json` (Node.js/npm), or `Makefile`. You can also configure a specific adapter or custom commands in `.ta/workflow.toml`:

```toml
[build]
adapter = "cargo"                      # "cargo", "npm", "script", "webhook", "auto" (default), "none"
command = "cargo build --release"      # override the default build command
test_command = "cargo test --release"  # override the default test command
on_fail = "notify"                     # "notify" (default), "block_release", "block_next_phase", "agent"
timeout_secs = 600                     # per-command timeout (default: 600s)
```

For arbitrary build systems, use the `script` adapter with custom commands:

```toml
[build]
adapter = "script"
command = "make all"
test_command = "make test"
```

**Events**: `ta build` emits `build_completed` or `build_failed` events, which flow through channels and event routing like all other TA events. Failed builds include the exit code and stderr output.

**Shell shortcuts**: In `ta shell`, type `build` or `test` to run `ta build` / `ta build --test` directly.

**Release integration**: The release pipeline scaffold (from v0.10.6) runs `ta build` as a pre-release step when available. If the build fails, the release is blocked.

### Agent Configuration

TA searches for agent configs in priority order:
1. `.ta/agents/<agent>.yaml` -- project-specific
2. `~/.config/ta/agents/<agent>.yaml` -- user-wide
3. Built-in defaults (shipped with the binary)
4. Hard-coded fallback

Create a custom agent config:

```yaml
# .ta/agents/my-agent.yaml
name: my-agent
description: "My custom coding agent"
command: my-agent-cli
args_template:
  - "--mode"
  - "autonomous"
  - "{prompt}"
injects_context_file: false
injects_settings: false
env:
  MY_AGENT_LOG_LEVEL: "info"
interactive:
  enabled: true
  output_capture: pty
  allow_human_input: true
  auto_exit_on: "idle_timeout: 300s"
  resume_cmd: "my-agent-cli --resume {session_id}"
```

Config fields:

| Field | Type | Description |
|-------|------|-------------|
| `command` | string | Command to execute (must be on PATH) |
| `args_template` | string[] | Arguments; `{prompt}` replaced with goal text |
| `injects_context_file` | bool | Inject goal context into CLAUDE.md |
| `context_file` | string | Path for non-Claude agents to receive memory context (e.g., `.ta/agent_context.md`) |
| `injects_settings` | bool | Inject `.claude/settings.local.json` with permissions |
| `pre_launch` | object | Command to run before agent launch |
| `env` | map | Environment variables for the agent process |
| `headless_args` | string[] | Extra args appended in headless (daemon-spawned) mode |
| `non_interactive_env` | map | Env vars set ONLY in headless mode to suppress interactive prompts |
| `auto_answers` | list | Regex→response mappings for auto-answering known prompts |
| `interactive` | object | Interactive session config (PTY capture, resume) |
| `alignment` | object | Alignment profile (see below) |

#### Handling Agent Stdin Prompts

> **Planned for v0.10.18.5** — not yet implemented. See [PLAN.md](../PLAN.md) for status.

When the daemon spawns an agent as a background process, stdin is normally unavailable. TA provides three layers to handle agents that require interactive input:

**Layer 1: Non-interactive env vars** — Suppress prompts entirely by setting environment variables in headless mode:

```yaml
# .ta/agents/claude-flow.yaml
non_interactive_env:
  CLAUDE_FLOW_NON_INTERACTIVE: "true"
  CLAUDE_FLOW_TOPOLOGY: "mesh"
```

These are only set for daemon-spawned (headless) runs, not for direct CLI usage where the user has a terminal.

**Layer 2: Auto-answer map** — Pre-configure responses to known prompts using regex patterns:

```yaml
auto_answers:
  - prompt: "Select.*topology.*\\[1\\]"
    response: "1"
  - prompt: "Continue\\?.*\\[y/N\\]"
    response: "y"
  - prompt: "Enter.*name:"
    response: "{goal_title}"
    fallback: true    # use as default for unmatched prompts at timeout
```

Template variables: `{goal_title}`, `{goal_id}`, `{project_name}`.

**Layer 3: Live stdin relay** — Unmatched prompts are forwarded to `ta shell` as interactive questions. The prompt appears in the output pane, the input area switches to response mode, and your typed response is sent to the agent's stdin via `POST /api/goals/:id/input`.

Auto-answered prompts appear as dimmed lines: `[auto] Select topology: → 1 (mesh)`.

#### Prompt Detection Hardening

The shell uses heuristics to detect when an agent is waiting for stdin input. Three layers prevent false positives from locking the shell into `stdin>` mode:

**Layer 1 — Heuristic rejection**: Lines containing markdown bold (`**word**`), backtick-quoted code, file paths (`.rs`, `.ts`, `/src/`), or bracket-prefixed output (`[agent]`, `[info]`) are never classified as prompts. Strong positive signals like `[y/N]`, `[Y/n]`, and numbered choices `[1] [2]` always match.

**Layer 2 — Continuation cancellation**: If a prompt is detected but the agent keeps producing output, the prompt is automatically dismissed. A real prompt means the agent has stopped. The dismiss window is configurable:

```toml
# .ta/daemon.toml
[operations]
prompt_dismiss_after_output_secs = 5   # default: 5 seconds
```

When the agent output stream ends (goal completes), any pending prompt is also cleared.

**Layer 3 — Q&A agent verification**: When a prompt is detected, the shell also dispatches the suspected line to the Q&A agent (`/api/agent/ask`) for a second opinion. If the agent responds "not a prompt" before the user types anything, the prompt is auto-dismissed. The prompt shows `(verifying...)` while the check is in flight:

```toml
# .ta/daemon.toml
[operations]
prompt_verify_timeout_secs = 10   # default: 10 seconds (fail-open on timeout)
```

You can always dismiss a false-positive prompt manually with Ctrl-C.

### Alignment Profiles

Alignment profiles declare what an agent can do, must escalate, and must never touch. TA compiles these into enforceable capability grants -- the agent cannot exceed them.

```yaml
# .ta/agents/claude-code.yaml
alignment:
  principal: "project-owner"
  autonomy_envelope:
    bounded_actions:
      - "fs_read"
      - "fs_write_patch"
      - "fs_apply"
      - "exec: cargo test"
      - "exec: cargo build"
    escalation_triggers:
      - "new_dependency"
      - "security_sensitive"
      - "breaking_change"
    forbidden_actions:
      - "network_external"
      - "credential_access"
  constitution: "default-v1"
  coordination:
    allowed_collaborators: ["codex", "claude-flow"]
    shared_resources: ["src/**", "tests/**"]
```

Common profiles:

| Profile | bounded_actions | forbidden_actions |
|---------|----------------|-------------------|
| Read-only auditor | `fs_read` | `fs_write_patch`, `fs_apply`, `network_external`, `credential_access` |
| Full developer (default) | `fs_read`, `fs_write_patch`, `fs_apply`, `exec: cargo test`, `exec: cargo build` | `network_external`, `credential_access` |

### Access Constitutions

Per-goal declarations of what URIs the agent should need. Deviations trigger warnings:

```bash
# Set a constitution for a goal
ta goal constitution set <goal-id> \
  --access "src/commands/draft.rs:Add constitution enforcement" \
  --access "crates/ta-policy/src/**:Constitution data model" \
  --enforcement warning

# Propose one based on historical patterns
ta goal constitution propose <goal-id>

# View or list
ta goal constitution view <goal-id>
ta goal constitution list
```

Constitution files live at `.ta/constitutions/goal-<id>.yaml`.

### Configurable Summary Exemption

`ta draft build` checks that every changed file has a summary. Some files (lockfiles, config manifests) do not need hand-written summaries. Customize with `.ta/summary-exempt`:

```
# .ta/summary-exempt (.gitignore-style patterns)
Cargo.lock
package-lock.json
Cargo.toml
package.json
**/*.generated.*
```

Without this file, TA uses built-in defaults. See `examples/summary-exempt`.

### Plan Schema (`.ta/plan-schema.yaml`)

Customize how TA parses your plan document:

```yaml
source: PLAN.md
phase_patterns:
  - regex: "^##+ (?:v?[\\d.]+[a-z]? -- |Phase \\d+ -- )(.+)"
    id_capture: "version_or_phase_number"
status_marker: "<!-- status: (\\w+) -->"
statuses: [done, in_progress, pending]
```

Generate automatically with `ta plan init`.

### Channel Setup

Channels control how TA communicates with you during review. When an agent finishes work and builds a draft, TA sends a review request through the configured channel and waits for your decision.

Configure channels in `.ta/config.yaml`:

```yaml
channels:
  review:
    type: terminal        # How you review drafts (approve/reject)
  session:
    type: terminal        # How interactive sessions stream output
```

Without this file, TA defaults to `terminal` for everything — review prompts appear directly in your terminal.

#### Available channel types

| Channel | Description | When to use |
|---------|-------------|-------------|
| `terminal` | Interactive terminal prompts (default) | Local development |
| `auto-approve` | Approves everything automatically | CI pipelines, batch jobs, testing |
| `webhook` | File-based exchange with external systems | Slack bots, custom review UIs |
| `discord` | External plugin — Discord embeds with buttons | Team review via Discord server |

#### Choosing a review channel

For **local development**, the default `terminal` channel works out of the box — you'll see review prompts inline and can approve, reject, or discuss.

For **CI/headless** environments, use `auto-approve`:

```yaml
channels:
  review:
    type: auto-approve
```

For **team review via Discord**, install the Discord channel plugin and configure the daemon to deliver questions to Discord. See [Discord Channel Plugin](#discord-channel-plugin) for setup instructions.

For **external review** (Slack bot, custom dashboard), use `webhook`:

```yaml
channels:
  review:
    type: webhook
    endpoint: /tmp/ta-reviews   # Directory for file-based exchange
```

See [Webhook Review Channel](#webhook-review-channel) for the full exchange protocol.

#### How approval and rejection work

When a draft is ready for review, TA sends an `InteractionRequest` to the configured review channel. The channel presents the request and collects a decision:

- **approve** — accept the draft; TA transitions it to `Approved` and it can be applied
- **reject** / **deny** — reject the draft; TA records the reasoning and transitions to `Denied`
- **discuss** — request more information; TA keeps the draft in review

For terminal channels, you type your decision interactively. For webhook channels, you write a JSON response file. For auto-approve, every request is automatically approved.

You can also add **policy-driven auto-approval** rules in `.ta/policy.yaml` so small, safe changes skip the review prompt entirely. See [Auto-Approval Policy](#auto-approval-policy).

#### Notifications

Notifications are fire-and-forget status updates (no response needed). Configure multiple notification targets:

```yaml
channels:
  notify:
    - type: terminal
    - type: webhook
      endpoint: /tmp/ta-notifications
      level: warning    # Only deliver warnings and errors
```

Level filter values: `debug`, `info` (default), `warning`, `error`.

#### Inspecting your setup

```bash
ta config channels         # Show what's configured
ta config channels --check # Verify channels build correctly
```

For multi-channel routing (sending reviews to multiple channels simultaneously), see [Multi-Channel Routing](#multi-channel-routing).

---

## Workflow Templates

Workflow templates let you define reusable, parameterized multi-stage workflows. Instead of creating a new YAML file for every variation, a template declares typed parameters with defaults. You pass parameter values at invocation time with `--param`.

### Authoring a Template

Create a YAML file in `.ta/workflow-templates/` (committed with your project). The `params:` section declares each parameter:

```yaml
# description: Iterate pending PLAN.md phases through the governed build workflow.

name: plan-build-phases

params:
  phase_filter:
    type: string
    description: "Phase ID prefix to process (e.g., v0.15). Empty = all pending."
    default: "{{plan.current_version_prefix}}"
    required: false
  max_phases:
    type: integer
    description: "Maximum number of phases to process in one run."
    default: "5"
    required: false

stages:
  - name: build
    roles: [implementor]
    await_human: never
  - name: review
    depends_on: [build]
    roles: [reviewer]
    await_human: on_fail

roles:
  implementor:
    agent: claude-code
    prompt: |
      Implement phase {{params.phase_filter}}.
      Start with: {{plan.next_pending_phase}} — {{plan.next_pending_title}}.
      There are {{plan.pending_count}} phases remaining.
  reviewer:
    agent: claude-code
    prompt: Review the implementation of {{params.phase_filter}} phases.

verdict:
  pass_threshold: 0.7
```

### Parameter Types

| Type      | Description                        |
|-----------|------------------------------------|
| `string`  | Any text value (default)           |
| `integer` | Numeric value                      |
| `boolean` | `true` or `false`                  |

A parameter marked `required: true` with no `default` must be supplied with `--param` at invocation time — the workflow refuses to start without it.

### Built-in Plan Variables

Templates can reference live PLAN.md state as default values or directly in prompt text:

| Variable                          | Resolves to                                              |
|-----------------------------------|----------------------------------------------------------|
| `{{plan.current_version_prefix}}` | Current major.minor version prefix, e.g. `v0.15`        |
| `{{plan.next_pending_phase}}`     | Phase ID of the next `pending` phase, e.g. `v0.15.24`   |
| `{{plan.next_pending_title}}`     | Title of the next pending phase                          |
| `{{plan.pending_count}}`          | Number of remaining pending phases                       |

These are resolved from `PLAN.md` at invocation time.

### Invoking a Template with `--param`

```bash
# Use defaults (plan vars filled in automatically)
ta workflow run plan-build-phases

# Override specific params
ta workflow run plan-build-phases --param phase_filter=v0.15 --param max_phases=3

# Required params must be supplied
ta workflow run governed-goal --param goal_title="Fix the auth bug"

# Dry-run to see what would execute without running anything
ta workflow run plan-build-phases --param phase_filter=v0.15 --dry-run
```

### Template Library Paths

TA searches for templates in this order (highest priority first):

1. `.ta/workflow-templates/` — project templates, committed to the repo
2. `~/.config/ta/workflow-templates/` — user-global templates
3. Built-in templates shipped with the `ta` binary

Project templates override user-global templates, which override built-ins.

### Listing and Inspecting Templates

```bash
# List all parameterized templates with their params
ta workflow list --param-templates

# Show the full YAML for a specific template
ta workflow show plan-build-phases
ta workflow show governed-goal
```

`ta workflow list --param-templates` output example:

```
Parameterized workflow templates:

  governed-goal        [built-in]   Safe autonomous coding loop: run_goal → review → human_gate → apply → pr_sync
    --param goal_title             string [required] — Goal title to implement through the governed workflow.
    --param phase                  string (default: {{plan.next_pending_phase}}) — PLAN.md phase ID to link to.

  plan-build-phases    [built-in]   Iterate pending PLAN.md phases through the governed build workflow.
    --param phase_filter           string (default: {{plan.current_version_prefix}}) — Phase ID prefix to process.
    --param max_phases             integer (default: 5) — Maximum number of phases to process in one run.
```

### Built-in Templates

Two parameterized templates ship with `ta`:

| Name                  | Description                                                          |
|-----------------------|----------------------------------------------------------------------|
| `plan-build-phases`   | Iterate pending PLAN.md phases; uses `phase_filter` and `max_phases` |
| `governed-goal`       | Full governed coding loop (run → review → gate → apply → PR)         |

### Natural Language Intent Resolution

When you pass free-form text instead of a template name, `ta workflow run` attempts to resolve a matching template automatically. No LLM is required — the resolver uses keyword matching and plan context.

```bash
# Both of these resolve to plan-build-phases with phase_filter=v0.15
ta workflow run "implement remaining v0.15"
ta workflow run "run next phase"
```

**How it works:**

1. TA extracts three signals from your input:
   - **version_ref** — a version string like `v0.15` or `v0.15.24`
   - **intent_verb** — an action word: `implement`, `build`, `run`, `complete`, `execute`
   - **scope_modifier** — a scope word: `remaining`, `all`, `next`, `pending`
2. Each template is scored against these signals (0.0–1.0).
3. If the top score ≥ 0.80, TA shows a confirmation card:

   ```
   Resolved workflow for: "implement remaining v0.15"
     Template:    plan-build-phases (100% confidence)
     Description: Iterate pending PLAN.md phases through the governed build workflow.
     Params:      phase_filter=v0.15

   1. Run    2. Adjust params    3. Different workflow    4. Cancel
   ```

4. If the score is below the threshold, TA asks a clarifying question and exits.

**Explicit template names always take precedence** — if the name you supply matches a known template exactly, intent resolution is skipped.

---

## Workflow Library

The Workflow Library lets you discover, install, publish, and share workflow templates across projects and with the community. Templates are stored in three tiers:

| Tier         | Location                                | Who controls it         |
|--------------|-----------------------------------------|-------------------------|
| Built-in     | Embedded in the `ta` binary             | TA team (read-only)     |
| User         | `~/.config/ta/workflow-templates/`      | You (global)            |
| Project      | `.ta/workflow-templates/` in your repo  | Your team (per-project) |

Project templates override user templates, which override built-ins.

### Searching Templates

Search the registry by keyword or tag:

```bash
# List all templates in the registry
ta workflow search

# Search by keyword (matches name, description, or tags)
ta workflow search "code review"
ta workflow search governance

# Filter by exact tag
ta workflow search --tag security
ta workflow search --tag plan
```

Example output:

```
Workflow templates (2):

  governed-goal                v0.15.27  [governance, safe, coding]
    Safe autonomous coding loop: run_goal → review → human_gate → apply → pr_sync.

  plan-build-phases            v0.15.27  [plan, phases, automation]
    Iterate pending PLAN.md phases through the governed build workflow.
```

### Installing Templates

Install a template from a URL or local file into your user library:

```bash
# Install from a URL
ta workflow install my-template --from https://example.com/template.yaml

# Install from a local file (using file:// URL)
ta workflow install my-template --from file:///path/to/template.yaml

# Install from a bare file path
ta workflow install my-template --from /path/to/template.yaml
```

The template is validated before saving — malformed YAML or missing required workflow fields are rejected.

Once installed, the template is available everywhere:

```bash
ta workflow run my-template --goal "..."
ta workflow new my-wf --from my-template
ta workflow show my-template
```

### Removing User Templates

Remove a user-installed template (user library only):

```bash
ta workflow uninstall my-template
```

- **Built-in templates** cannot be removed (they are embedded in the binary).
- **Project templates** cannot be removed via CLI — delete the file from `.ta/workflow-templates/` directly.

### Publishing Templates

Package a template for sharing. The JSON bundle is printed to stdout for piping to gist, curl, or a registry endpoint:

```bash
# Package and print to stdout
ta workflow publish my-workflow

# Pipe to a file
ta workflow publish my-workflow > my-workflow-package.json

# Upload to a registry (example)
ta workflow publish my-workflow | curl -X POST https://registry.example.com/templates -d @-

# Bump version before publishing
ta workflow publish my-workflow --bump minor
```

The package includes: name, description, tags, version, template YAML content, and a timestamp.

A `.package.yaml` manifest is created alongside your template on first publish.

### Registry Index

The registry index is a JSON file listing available templates. TA ships a built-in index (no network call); external registries can be added via `update-index`:

```bash
# Refresh from a remote registry URL
ta workflow update-index --url https://registry.example.com/index.json

# Show current built-in index (no network)
ta workflow update-index
```

The cached index is stored at `~/.config/ta/workflow-registry-index.json`. The index format:

```json
[
  {
    "name": "code-review",
    "description": "Multi-stage code review workflow",
    "version": "0.1.0",
    "tags": ["review", "code-quality"],
    "url": "https://example.com/templates/code-review.yaml",
    "min_ta_version": "0.15.0"
  }
]
```

### Adding Tags to Your Templates

Add a `# tags:` comment to make your templates discoverable:

```yaml
# description: Multi-stage security audit with OWASP review.
# tags: security, audit, owasp

name: security-audit
params:
  ...
```

Tags appear in `ta workflow search` and `ta workflow list --param-templates` output.

---

## Advanced Features

### Runtime Adapter

By default, TA launches agents as bare OS child processes. The **runtime adapter** system lets you select an alternative execution environment per agent — for example, an OCI container or VM.

#### Selecting a runtime in agent config

Add a `runtime` block to your agent YAML file. `name` selects the runtime; it defaults to `process`:

```yaml
# agents/claude.yaml
command: claude
args: ["--output-format", "stream-json"]

# Use the default bare-process runtime (no extra config needed)
runtime:
  name: process

# Or specify a container runtime (requires a ta-runtime-oci plugin on your $PATH)
runtime:
  name: oci
```

The block also accepts `options` (reserved: TA does not pass it to a plugin yet) and `plugin_timeouts` (see "Plugin timeouts" below).

#### Built-in runtimes

| Name | Description |
|------|-------------|
| `process` | Bare OS child process (default). No isolation. |

#### Installing runtime plugins

External runtimes are provided as plugin binaries named `ta-runtime-<name>`. TA finds them in the directories on your `$PATH`. It does not look inside the project (such as `.ta/plugins/`) for an executable to launch, so a cloned repository cannot supply a runtime; install the binary yourself, for example into `~/.local/bin`.

The plugin binary speaks a JSON-over-stdio protocol. See [PLUGIN-AUTHORING.md](PLUGIN-AUTHORING.md), "Runtime Plugins", for the protocol, the optional `heartbeat` notification, and a worked example.

TA removes `LD_PRELOAD`, `LD_LIBRARY_PATH`, `LD_AUDIT` and every `DYLD_*` variable from the plugin's environment and from the environment it passes on for the agent.

#### Plugin timeouts

Calls to a runtime plugin are bounded by silence, not by wall-clock time, so a slow image pull is not cut off while the plugin is still working. A response, a `heartbeat` notification or any output on the plugin's stderr counts as progress and restarts the idle timer. A call fails only when the plugin has been silent for the method's idle limit, or has been running for the absolute limit. TA then kills the plugin and everything it started and reports which limit fired.

Set the limits in the agent's `runtime:` block. Every key is optional and is a whole number of seconds (at least 1):

```yaml
runtime:
  name: oci
  plugin_timeouts:
    handshake_idle_secs: 30     # silence allowed while the plugin starts (default 30)
    spawn_idle_secs: 600        # silence allowed while it starts the agent (default 600)
    call_idle_secs: 60          # silence allowed for status, stop and other calls (default 60)
    shutdown_grace_secs: 10     # silence allowed at shutdown, then time to exit (default 10)
    max_call_secs: 3600         # absolute limit for any one call (default 3600)
```

A timeout error names the plugin, the method, the idle time and the key to change, for example:

```
runtime plugin 'oci' made no progress on 'spawn' for 600s (the idle limit: no response, heartbeat or stderr output). TA killed the plugin and everything it started. If this step is legitimately quiet, raise `runtime.plugin_timeouts.spawn_idle_secs` (now 600s) in the agent's `runtime:` block, or have the plugin send heartbeat notifications while it works.
```

Plugins that never send a heartbeat keep working under the defaults.

#### Runtime lifecycle events

When an agent is launched, TA emits structured events that appear in `ta events`:

```
agent_spawned   goal started, runtime=process pid=12345
agent_exited    goal finished exit_code=0 duration_secs=42
runtime_error   spawn failed: command not found
```

These events are also surfaced in the shell TUI and dashboard.

### External Action Governance

When an agent needs to perform an action with real-world side effects — sending an email, posting to social media, calling an external API, or running a database query — TA intercepts the request, applies your policy, and captures a full audit log regardless of outcome.

TA provides the governance layer (policy, approval, capture, rate limiting). The actual implementations live in your connectors and plugins.

#### Built-in action types

| Action type | Description |
|-------------|-------------|
| `email` | Send an email message (requires `to`, `subject`) |
| `social_post` | Post to a social media platform (requires `platform`, `content`) |
| `api_call` | Make an HTTP API request (requires `url`, `method`) |
| `db_query` | Execute a database query (requires `query`) |

#### Configuring action policies

Add an `[actions]` section to `.ta/workflow.toml`:

```toml
[actions.email]
policy = "review"        # auto | review | block (default: review)
rate_limit = 10          # max per goal (omit for unlimited)
allowed_domains = ["@mycompany.com"]

[actions.social_post]
policy = "block"         # never allow

[actions.api_call]
policy = "auto"          # execute immediately without review
rate_limit = 50

[actions.db_query]
policy = "review"
rate_limit = 100
```

**Policy values:**
- `auto` — execute immediately (stub returns result; real connector needed)
- `review` — capture for human review; surfaces in `ta draft view` alongside file changes
- `block` — always reject; agent receives a clear refusal

Unknown action types default to `review`.

#### How agents use it

Agents call the `ta_external_action` MCP tool:

```json
{
  "action_type": "email",
  "payload": {
    "to": "alice@example.com",
    "subject": "Weekly report",
    "body": "..."
  },
  "dry_run": false
}
```

TA applies policy, logs the attempt, and returns a structured response the agent can act on.

#### Dry-run mode

Pass `"dry_run": true` to preview what would happen without any side effects. The action is logged with outcome `dry_run` and the agent receives a description of what would have been sent.

#### Rate limiting

Rate limits are per-goal, per-action-type and reset when the daemon restarts. Once the limit is reached, the agent receives a `rate_limited` response with the current count and configured limit.

#### Action capture log

Every action attempt — regardless of outcome — is appended to `.ta/action-log.jsonl`. Each entry includes:

- `capture_id` — unique identifier
- `action_type` — e.g. `email`
- `payload` — the full request payload
- `goal_run_id` — which goal triggered it
- `timestamp` — ISO 8601
- `policy` — the policy that was applied
- `outcome` — `executed`, `captured_for_review`, `blocked`, `dry_run`, or `rate_limited`

#### Reviewing captured actions

Actions with `policy = "review"` appear in `ta draft view` alongside file changes. Approve or deny them as part of the normal draft review flow.

### Applying a Draft Safely: Atomic Apply and the Action Queue

A draft does two kinds of work. Copying files into your project can be undone. Sending an email cannot. TA is explicit about the difference.

| Class | Meaning | Example |
|-------|---------|---------|
| Reversible | Can be undone completely | Writing project files, the local commit |
| Compensable | Can be countered, but it still happened | Posting to Slack, then deleting the post |
| Irrecoverable | Cannot be undone | Sending an email, publishing a package |

A connector declares its own class in its `plugin.toml`. A connector that declares nothing is treated as irrecoverable.

```toml
reversibility = "compensable"   # reversible | compensable | irrecoverable
undo          = "slack.delete"  # the verb that counters the action (required for compensable)
idempotency   = "key"           # key | natural | none
```

`ta draft view` shows the class of every outside action before you approve.

#### What `ta draft apply` guarantees

- **Local changes are all or nothing.** The file changes, the local commit and the Applied status land together. Before touching any file, TA saves its prior contents in a journal in your per-user TA state directory (see `ta show state`), outside the project. If TA, your machine or the terminal dies partway, the next `ta draft apply` or daemon start finishes or undoes the apply for you. The draft's Applied status is the deciding point: if it was set, recovery finishes queueing the actions; if not, recovery restores every file.
- **Outside actions are queued, not sent inline.** They are written to a durable queue in the same step as the Applied status, then sent by the daemon. They survive restarts and never run twice.
- **Irrecoverable actions run last**, and only after every other action of the same draft has succeeded.

```bash
ta draft apply <id>
# [apply] Queued 2 outside action(s). Track them with `ta show actions`.
# [apply]   1 cannot be undone once sent (irrecoverable). They run last, only after the other actions succeed.
```

If an apply was interrupted you will see a line starting `[recover]` the next time you apply, or in the daemon log. It says whether the apply was finished or rolled back and what to do next. Nothing needs to be done by hand unless the message says recovery could not finish.

#### Recovering after an interrupted apply

An apply that is killed part-way can leave a version bump in your working tree. The next `ta draft apply` handles it:

- It lists the dirty files once, grouped as version files, plan files and other files, and says which it will include in the commit and which it leaves alone.
- Every version file that differs from `HEAD` (`Cargo.toml`, `Cargo.lock`, `CLAUDE.md`, `.release.toml`) is staged, including ones a previous run already changed.
- Before committing, it checks that every crate manifest agrees with the workspace version. If not, apply stops and lists the crates, for example `crates/ta-data-spec/Cargo.toml: requires ta-changeset ^0.17.12-alpha.5`.

If apply refuses, run `./scripts/bump-version.sh <workspace version>` to align the manifests, then apply again. The same check runs in CI as `./scripts/check-version-consistency.sh`, so you can run it locally at any time.

#### Watching and managing outside actions

```bash
ta show actions                 # everything in the queue
ta show actions <draft-id>      # one draft
ta show actions --json          # machine-readable
```

Each action is in one of five states: `queued`, `sending`, `done`, `retrying`, or `needs attention`. Failed sends are retried with growing delays (30 seconds, 1 minute, 2 minutes, up to one hour, six attempts). Before every attempt TA re-reads your policy and constitution. A policy that now blocks the action, or a policy file TA cannot read, stops the send and puts the action in `needs attention`.

An action needs attention when the outcome is unknown (TA stopped mid-send, or the connector gave no clear answer), when policy now blocks it, when the destination rejected it, or when retries ran out. TA never resends an unknown outcome on its own, because it might send a second email. Check the destination, then tell TA what happened:

```bash
ta show actions --resolve <draft-id>:<action-id> --sent     # it went out; never send it again
ta show actions --resolve <draft-id>:<action-id> --resend   # it did not go out; queue it again
ta show actions --resolve <draft-id>:<action-id> --drop     # do not send it
```

Resolving and undoing need a human credential (see "Human Credential"), so an agent cannot do either.

For compensable actions that are done, `ta show actions` prints the recorded undo. Running it queues the counter-action as a new, logged entry; it is checked against policy and sent like any other action. History is not rewritten.

```bash
ta show actions --undo <draft-id>:<action-id>
```

Connector authors: to let TA retry a failed send safely, start the error message with `retryable:` when you know nothing was sent, or `rejected:` when the destination refused it. Any other failure is treated as an unknown outcome. When a connector declares `idempotency = "key"`, TA passes `idempotency_key` (the draft id and action id) in the payload.

#### What is and is not covered

- Task proposals (`ta_propose_task_*`) are not in this queue. They are replayed against Wayfinder after apply, with their own ledger.
- Only `ta_external_action:<verb>` actions are queued. Actions the reviewer rejected or marked for discussion are skipped.
- A commit that was pushed is a remote effect. Recovery undoes an unpushed local commit but never rewrites pushed history.
- The queue and the apply journal live in the per-user state directory. A process running in a goal's staging workspace cannot reach them.

### Rules: What Agents May Do Without You

One signed rules file decides what can happen when nobody is watching. Every
path that can cause an effect asks the same table: `ta draft apply` (for each
changed file and each outside action), the queue worker before every send, and
an agent's own `ta_external_action` call. Nothing keeps a rule of its own.

The table answers `allow`, `ask` or `deny` for an action, the target's
environment (`production`, `staging`, `dev`, `test`) and whether a person is
present (`attended` or `unattended`). The rules that always hold:

- Unattended is denied unless a rule allows it. An `ask` with nobody present is a deny.
- `deny` beats `allow`. A bad or unsigned file fails closed: nothing runs unattended.
- A target that is not declared is `production`.
- "Attended" is proven by the human credential, never by an environment variable or a goal's origin tag.

#### Choose a posture

Three postures ship as data. A project with no rules file runs on `strict`.

| Posture | What it does |
| --- | --- |
| `strict` | Nothing runs without a person. Production and staging are never touched. A draft's outside actions run one at a time, in the order the draft declares. |
| `balanced` | Dev and test databases run unattended. Email, posting and production need a person. |
| `open` | For sandboxes and demos. Dev and test databases are open; email, posting and production-like databases ask a person. |

```bash
ta rules init --posture balanced   # creates your owner key, writes .ta/rules.toml, signs it
ta rules show                      # the table, with the rule behind every cell
```

#### The rules file

`.ta/rules.toml` is yours. It is signed with a key held outside the project
(the keychain, or an owner-only file in the TA state directory), and the
signature is checked every time the rules are used. An agent cannot edit,
sign or replace the file or the key, and a change that arrives in a draft is
never applied without a person (`.ta/` is never an apply target).

```toml
version = 1
posture = "balanced"

[targets.scratch]                  # bind a name to a real connection
type = "database"
environment = "dev"
connection = "postgres://dev.example.com/scratch"

[[allow]]                          # let unattended runs update research notes
action = "apply"
when = "unattended"
paths = ["docs/research"]          # literal folder prefixes, no wildcards needed

[[deny]]
action = "social_post"
reason = "Posting always needs a person."
```

After editing, run `ta rules sign`. It validates the file, signs it and prints
every cell that became looser. `ta rules status` says whether the rules are in
effect and what is wrong if not. A misspelled field is an error, not a silent
widening.

File rules (`action = "apply"`) can never reach `.ta`, `.git`, `.claude`,
`.mcp.json`, `.github` or hook folders, files that agent prompts are built
from (such as `CLAUDE.md`), or paths with `..`, drive prefixes, non-ASCII
characters or alternate-stream syntax. Case and `\` versus `/` do not matter.
An unattended apply refuses symbolic and hard links. Files applied without a
person are recorded as untrusted in the TA state directory (outside the
project) so tools that build agent prompts can treat them as data.

Optional, for teams: an organization floor (`floor.toml` signed with the
organization's key, in the directory named by `TA_ORG_RULES_DIR`) can only
tighten. Nothing in the project, a posture or a role preset can loosen it.

#### Role presets

A role preset at `.ta/rules-presets/<role>.toml` uses the same format and can
only tighten: its `deny` and `ask` rules apply on top of yours. An `allow` that
your own rules do not already grant is an error that names the line, and the
table for that role is not built (nothing runs unattended for it). To adopt a
preset's allow, add it to your own file and run `ta rules sign`.

#### See what is in effect

```bash
ta rules show                          # the table, source of every cell
ta rules show --role research          # as seen by a role
ta rules diff                          # what changed since you last signed
ta rules diff --posture strict         # how your rules differ from a posture
ta rules effective --role research --json   # stable JSON for installers and the VT UI
```

A refusal names the rule and the fix:

```text
Blocked: unattended email is not allowed by your rules (posture strict [[deny]] #1). Email always needs a person.
To allow it, add [[allow]] action = "email" when = "unattended" to .ta/rules.toml, then run `ta rules sign`.
```

#### Moving from the older files

`.ta/constitution.toml` block rules and `[actions.<verb>] policy = "block"` or
`"auto"` in `workflow.toml` keep working: blocks still deny. To fold them into
one file:

```bash
ta rules migrate           # prints the plan and the file it would write
ta rules migrate --write   # writes .ta/rules.toml (never overwrites)
ta rules sign
```

The old files are left alone. An `auto` policy becomes an unattended `allow`
for every environment: narrow it with `environment = ["dev", "test"]`. Email
never ran unattended and still does not. Warn rules, database row-count and
schema checks, and rate limits stay where they are.

#### Ordered actions (strict)

Under `strict`, a draft's outside actions run one at a time in declared order.
If a step fails, the rest do not run. `ta show actions` marks them
`STOPPED` and offers the recorded undo for the steps that completed. Put an
irrecoverable action (an email, say) last in the draft, because in ordered
mode it runs at its declared position instead of last.

#### Keys

```bash
ta rules trust <public-key>      # trust the owner key made on another machine
ta rules rotate-key --yes        # remove the owner key; run `ta rules init` again
```

`init`, `sign`, `trust`, `rotate-key` and `migrate --write` need the human
credential; the read-only commands do not.

### Selective Approval

Approve, reject, or discuss individual files using glob patterns:

```bash
ta draft apply <draft-id> \
  --approve "src/**" \
  --reject "config.toml" \
  --discuss "README.md"

# Special values
ta draft apply <draft-id> --approve "all"
ta draft apply <draft-id> --approve "src/**" --reject "rest"
```

TA validates dependencies: if you approve file A that depends on rejected file B, you get a warning.

### Behavioral Drift Detection

Monitor agents for behavior that diverges from their historical patterns:

```bash
# Compute and store a baseline
ta audit baseline <agent-id>

# Check for drift
ta audit drift <agent-id>

# Drift summary across all agents
ta audit drift --all
```

Five drift signals are tracked:
- Resource scope drift (accessing unusual URIs)
- Escalation frequency change
- Rejection rate drift
- Change volume anomaly
- Dependency pattern shift

Baselines are stored in `.ta/baselines/<agent-id>.json`.

### Goal Audit Ledger

Every terminal outcome of a goal run — applied, denied, cancelled, abandoned, timed out, or GC'd — is recorded in `.ta/goal-audit.jsonl`. Entries are hash-chained for tamper detection.

#### Inspecting the ledger

```bash
# Export all entries as JSONL (default)
ta audit ledger export

# Export as CSV for spreadsheet analysis
ta audit ledger export --format csv

# Filter by disposition
ta audit ledger export --disposition applied
ta audit ledger export --disposition denied

# Filter by plan phase or agent
ta audit ledger export --phase v0.14.6
ta audit ledger export --agent claude-opus-4-5

# Filter by date range (RFC 3339 or ISO 8601)
ta audit ledger export --since 2025-01-01T00:00:00Z
ta audit ledger export --until 2025-06-30T23:59:59Z

# Export to a file
ta audit ledger export --format csv > goal-history.csv

# Point at a specific ledger file
ta audit ledger export --ledger /path/to/goal-audit.jsonl
```

#### Verifying integrity

```bash
# Verify the hash chain (detects tampering or truncation)
ta audit ledger verify

# Verify a specific ledger file
ta audit ledger verify --ledger /path/to/goal-audit.jsonl
```

A broken chain prints the first entry where the hash link fails and exits non-zero.

#### Audit files and git commits

`.ta/goal-audit.jsonl` and `.ta/plan_history.jsonl` are included in the same commit as the code changes they describe — not as separate standalone commits on `main`. When `ta draft apply` runs with `--submit`, these files are staged via `auto_stage_critical_files` and bundled into the feature-branch commit. This means they appear in the PR alongside the code, preserving context and preventing rebase conflicts caused by orphan audit commits.

If these files are dirty when `ta draft apply` runs on a protected branch, they carry over to the feature branch automatically when git checks out the new branch — no pre-commit to main is made.

**Timestamp ordering**: Before committing, `ta draft apply` validates that all entries in `goal-audit.jsonl` have monotonically non-decreasing `recorded_at` timestamps. An out-of-order ledger aborts the apply with an actionable error. This guards against concurrent write races or manual tampering.

#### Retention / GC

```bash
# Remove entries older than 1 year (dry run first)
ta audit ledger gc --older-than 1y --dry-run
ta audit ledger gc --older-than 1y

# Other retention windows
ta audit ledger gc --older-than 6m   # 6 months
ta audit ledger gc --older-than 90d  # 90 days
```

GC rewrites the ledger atomically (temp file + rename) and re-anchors the hash chain so `verify` still passes after pruning.

#### Migrating from goal-history.jsonl

If you have an existing `.ta/goal-history.jsonl` from an older version, import it:

```bash
ta audit ledger migrate
# → reads .ta/goal-history.jsonl, appends to .ta/goal-audit.jsonl

# Custom paths
ta audit ledger migrate --history .ta/goal-history.jsonl --ledger .ta/goal-audit.jsonl
```

#### Deleting a goal with a reason

When you delete a goal manually, you can record why:

```bash
ta goal delete <goal-id> --reason "duplicate of goal-abc"
```

The reason is stored in the audit ledger entry as `cancel_reason`.

### Conflict Detection

If source files change while a goal is running:

```bash
ta draft apply <draft-id>
# WARNING: 3 conflict(s) detected

# Resolution strategies:
ta draft apply <draft-id> --conflict-resolution abort           # Default
ta draft apply <draft-id> --conflict-resolution force-overwrite # Dangerous
ta draft apply <draft-id> --conflict-resolution merge           # Git adapter
```

### Parallel Work and Shared Files

Some files are commonly edited both by a goal's staging copy *and* directly on
the project — by a human, the Advisor dashboard, or a different goal — while
the first goal is still running: `PLAN.md`, `CLAUDE.md`, `Cargo.toml`,
`docs/USAGE.md`, and any `memory/*.md` file. These are treated as **shared
files**.

Previously, `ta draft apply` diffed staging against the project state
captured when the goal *started*. If a shared file was also changed directly
on the project in the meantime, the direct edit was silently lost when the
draft applied — a real incident: `memory/work_queue.md` was deleted this way
because it was created on the project after a goal's staging snapshot was
taken.

**Automatic merge.** `ta goal start` now snapshots the real content of every
shared file that exists at goal-start time (stored in the staging directory).
At apply time, if a shared file changed on **both** sides, `ta draft apply`
always attempts a 3-way merge using that snapshot as the base — regardless of
the `--conflict-resolution` flag. Non-overlapping edits (different lines/
sections) merge automatically and apply without any extra steps:

```bash
ta draft apply <draft-id>
# ℹ️  auto-merged shared file: PLAN.md (2 hunk(s), 0 conflicts)
```

**Real conflicts.** If both sides changed the *same* part of a shared file,
the merge can't resolve automatically. The apply stops for that file only,
conflict-marked content (`<<<<<<<`/`=======`/`>>>>>>>`) is written to
`.ta/goals/<goal-id>/conflicts/`, and the goal moves to a `conflict_resolution`
state:

```bash
ta draft apply <draft-id>
# ⚠️  1 shared file(s) have unresolved merge conflicts: PLAN.md
#     Conflict markers written to .ta/goals/<goal-id>/conflicts/
#     Resolve manually, then re-run `ta draft apply <id>` (or resolve via Studio).
```

Resolve the conflict markers in the project file directly, then re-run
`ta draft apply <draft-id>`. Studio's draft review panel also shows a
read-only "Merge Conflicts" section with the conflict-marked content for any
draft in this state — resolving still happens in the project files; Studio
does not yet have an interactive diff editor for this (planned for v0.18).

**Advisor patch queue.** When the Advisor dashboard makes a direct edit to a
shared file (e.g. adding a plan phase) while any goal is in flight, the edit
is queued to `.ta/advisor-patches/` instead of being written immediately —
this avoids the same race in the other direction. Queued patches are
replayed automatically the next time `ta draft apply` runs: if nothing else
touched the file in the meantime, the patch fast-forwards; otherwise it goes
through the same 3-way merge as above. An unresolved patch conflict leaves
the patch queued for the next apply (or manual resolution) and does not fail
the apply that triggered the replay. Studio's draft review panel lists any
patches still queued under "Queued Advisor Changes."

### Pre-Apply Safety Checks

Before copying files, `ta draft apply` runs safety checks to catch suspicious artifacts:

- Any file shrinking by more than **80%** is flagged as a probable unintended truncation.
- Critical workspace files (`Cargo.toml`, `.gitignore`, `flake.nix`, `CLAUDE.md`, `Cargo.lock`) use a tighter **50%** threshold.
- Binary files are skipped (size changes are expected).


If a check fires, the apply is blocked with a specific message:

```
safety check failed: src/lib.rs would shrink by 93% (2 400 → 160 bytes).
This looks like an accidental truncation. Review the diff with:
  ta draft view <id>
Then re-run apply or use --force-apply to bypass this check.
```

To bypass the check (e.g., you intentionally deleted most of a file):

```bash
ta draft apply <draft-id> --force-apply
```

#### Interrupted applies and stale bases

- **A branch behind `origin`.** Before anything is written, the apply compares the checked-out branch with the local `origin/main` (or `origin/master`, or whatever `origin/HEAD` names). If the branch lacks commits that are on it, the apply stops with the commit it expected and the fix: `git fetch origin && git merge --ff-only origin/main` (on a feature branch, `git rebase origin/main`), then re-run `ta draft apply <id>`. Without that, the pull request would show everyone else's newer work as deletions. The check reads local refs only; it never fetches. For a stacked branch whose pull request targets another branch, pass `--allow-stale-base`. Without a git repository, an `origin` remote or an `origin/main` ref, the check is skipped.
- **A dead apply.** If an earlier `ta draft apply` was killed (for example by a caller timeout), the next apply first rolls back or finishes anything it journaled, then reports the stale `.ta/apply.lock`: the draft it belonged to, the dead PID, when it started, what recovery did, and any uncommitted paths it could not account for (inspect with `git status`). **Re-running `ta draft apply <id>` is the resume.** To drop the draft instead, run `ta draft close <id>`. `ta draft apply --status` shows the same commands for a stale lock.
- **Long verification.** The pre-submit verification prints how long its last run took. A caller with a shorter timeout kills it; run the apply detached instead: `ta draft apply <id> --detach`. It starts the apply as a background process in its own session, prints the run id, PID and log path, and returns at once; the apply keeps running if the terminal or caller ends. `ta draft apply --status` then shows the phase (`verifying (pre-submit checks)`, `committing`, `pushing the branch`, ...) with how long it has been in it and how long the apply has run, and after it ends, whether it succeeded or failed, in which phase and why, plus the next command to run. Follow the output with `tail -f .ta/apply-runs/<run>.log`. Only one apply runs at a time: `--detach` refuses to start while another is in progress. `--detach` cannot be combined with `--dry-run`. The last 10 run records are kept in `.ta/apply-runs/` (git-ignored).

### External Diff Handlers

Configure how non-text files are reviewed. Create `.ta/diff-handlers.toml`:

```toml
[[handler]]
pattern = "*.png"
command = "open"
args = ["-a", "Preview", "{file}"]
description = "PNG image"

[[handler]]
pattern = "Content/**/*.uasset"
command = "UnrealEditor"
args = ["{file}"]
description = "Unreal asset"

[[handler]]
pattern = "models/**/*.blend"
command = "blender"
args = ["--background", "{file}", "--python", "scripts/preview.py"]
description = "Blender scene"
```

When you run `ta draft view <id> --file image.png`, it opens in the configured handler. Use `--no-open-external` to force inline display.

### VCS Integration

`ta draft apply` automatically runs the full submit workflow when a VCS adapter is detected or configured. No flags needed in the common case.

```bash
# Default: auto-detects VCS, commits, pushes, opens PR
ta draft apply <draft-id>

# Preview what would happen without executing
ta draft apply <draft-id> --dry-run

# Copy files only, skip all VCS operations
ta draft apply <draft-id> --no-submit

# Submit but skip review (PR) creation
ta draft apply <draft-id> --no-review
```

Configure in `.ta/workflow.toml`:

```toml
[submit]
adapter = "git"          # auto-detected if not set
auto_submit = true       # default: true when adapter != "none"
auto_review = true       # default: true when adapter != "none"

[submit.git]
branch_prefix = "ta/"
target_branch = "main"
```

The deprecated `--git-commit` and `--git-push` flags still work as aliases for `--submit`.

#### Gitignored Artifact Handling

When `ta draft apply --submit` runs `git add`, it first filters artifact paths through `git check-ignore`. Gitignored paths are handled gracefully instead of aborting the commit:

- **Known-safe paths** (`.mcp.json`, `*.local.toml`, `.ta/daemon.toml`, `.ta/*.pid`, `.ta/*.lock`) are silently dropped — these are TA infrastructure files that should never reach a commit.
- **Unexpected-ignored paths** (source files accidentally gitignored) emit a warning and appear in `ta draft view` under an "Ignored Artifacts" section:

```
IGNORED ARTIFACTS (1):
============================================================
WARNING: The following files are gitignored and were NOT committed.
Check whether the .gitignore entry is intentional.
  [!] src/config.rs — gitignored, dropped from commit
```

- If **all artifacts are gitignored**, `ta draft apply` completes with a warning rather than failing: `"All artifacts were gitignored — nothing was committed."`

TA also excludes `.mcp.json` and `settings.local.json` from overlay diffs entirely (they are injected/restored by TA infrastructure and are never agent work product).

### Automatic Version Bumping

When a goal is started with `ta run --phase <id>`, `ta draft apply` automatically bumps the workspace version to match the completed phase:

- `Cargo.toml` — first `version = "..."` line (workspace package version)
- `CLAUDE.md` — `**Current version**: \`...\`` line
- `.release.toml` — `prerelease = true`

**Requirement:** the `--phase` flag (or `ta run --phase`) must be used. Without it, the version is not auto-bumped and a hint is printed:

```
[version] hint: goal has no phase linked — version not auto-bumped.
Re-run with `ta run --phase <id>` or bump manually with
`./scripts/bump-version.sh <version>`
```

#### Post-apply version validation

After apply, TA reads `Cargo.toml` and compares the actual version against the expected semver for the phase. On mismatch, a loud actionable warning is printed:

```
╔══════════════════════════════════════════════════════════════╗
║  VERSION MISMATCH — post-apply validation failed             ║
╠══════════════════════════════════════════════════════════════╣
║  Expected: 0.15.13-alpha.6                                   ║
║  Actual:   0.15.13-alpha.5                                   ║
╠══════════════════════════════════════════════════════════════╣
║  Fix: ./scripts/bump-version.sh 0.15.13-alpha.6              ║
╚══════════════════════════════════════════════════════════════╝
```

#### `--validate-version` (CI enforcement)

Use `--validate-version` to make version mismatches fail fast with a non-zero exit code — useful in CI pipelines:

```bash
ta draft apply <draft-id> --validate-version
```

**Workspace-only Cargo projects are exempt.** A root `Cargo.toml` that is a pure `[workspace]` manifest with no `[package]` section (every member crate versions itself independently), or one using `[package] version.workspace = true`, has no single top-level `version = "..."` line for TA to read or patch. Apply treats this the same as a project with no `Cargo.toml` at all: nothing to validate, nothing blocks.

This exits non-zero if `Cargo.toml` doesn't match the phase semver after apply. Combine with `--phase` when the goal was not started with a linked phase:

```bash
ta draft apply <draft-id> --phase v0.15.13.6 --validate-version
```

### Release Sets (one release branch, one PR)

A goal does not get its own pull request. A project has at most one open **release**: every goal commits onto `release/<name>`, and the release is cut with ONE PR to `main`. (`ta release` is the separate publish pipeline below: version, tag, notes. `ta release-set` is the branch workflow.)

```bash
# Open the release (human only; clean tree required; creates release/0.18 from main)
ta release-set start 0.18 --goal "Ship the billing export" --wayfinder-goal wf-123 --phase v0.18.1

ta run "Add invoice export" --phase v0.18.1     # commits onto release/0.18; no PR
ta draft apply <id> --git-commit                # local commit on the release branch; push deferred

ta release-set status          # branch, goal, landed goals, off-track goals, ahead/behind main
ta release-set status --json   # same, for Wayfinder (schema below)

ta release-set cut             # merge main in, verify gate, push once, ONE PR to main
```

`cut` merges the latest `main` into the release branch (a conflict is aborted and reported), runs the gate, pushes the branch once, and opens one PR to `main` titled from the release goal with the gate evidence line in the body. If the gate fails, `cut` refuses before pushing and names each failing command. The gate is `[release_set] gate_commands` in `.ta/workflow.toml`, falling back to `[verify] commands`; with neither, `cut` warns and says so in the evidence line. If `gh` fails after the push, re-run `cut` (the push is then a no-op).

**Hotfix exception.** `ta run "Fix checkout crash" --hotfix --hotfix-reason "prod is down"` and `ta draft apply <id> --hotfix --hotfix-reason "prod is down"` target `main` with their own PR, as before, and are recorded as hotfixes. Both flags are required together. Apply a hotfix from `main`: from the release branch it is refused (its branch would carry the release). `ta run --hotfix` covers single-goal launches, not `--phases` or `--sub-goals`.

**Routing precedence:** `--hotfix`, then the open release branch, then `[submit.git] target_branch`.

**Drift advice.** When a goal starts, TA compares its title, objective and plan phase with the release goal (plan-phase membership plus keyword overlap; no model call). A goal that does not look related prints a warning, is recorded on the goal, shown in `ta draft view` and `ta release-set status`, and appears in the chief-of-staff context (which also names the release goal and branch). It is advice; nothing is blocked. Hotfix goals are never flagged.

**The release goal** is an umbrella (macro) goal in `ta goal list`; goals started under the release attach to it as sub-goals. It completes at `cut`.

**State** lives in `.ta/release-set.json` (machine-local, git-ignored; lock in `.ta/release-set.lock`).

`ta release-set status --json` schema (stable):

```json
{
  "release": {
    "id": "...", "name": "0.18", "branch": "release/0.18",
    "status": "open",                       // "open" | "cut"
    "base_branch": "main", "base_commit": "<sha>",
    "created_at": "<rfc3339>", "cut_at": null, "pr_url": null,
    "goal": { "title": "...", "objective": "...", "wayfinder_goal_id": null,
              "plan_phases": [], "goal_run_id": "<uuid>" },
    "goals_landed": [ { "goal_id": "<uuid>", "title": "...", "plan_phase": null,
                        "draft_id": null, "commit": "<sha>", "landed_at": "<rfc3339>" } ],
    "hotfixes":     [ { "goal_id": "<uuid>", "title": "...", "reason": "...",
                        "commit": "<sha>|null", "recorded_at": "<rfc3339>" } ],
    "off_track":    [ { "goal_id": "<uuid>", "title": "...", "reasons": ["..."],
                        "flagged_at": "<rfc3339>" } ],
    "ahead": 2, "behind": 0,                // null when git cannot say
    "merges_to_main": 1
  }
}
```

### Release Pipeline

TA includes a YAML-driven release pipeline:

```bash
# Run the built-in release pipeline
ta release run 0.4.0-alpha

# Use plan phase IDs -- auto-converted to semver
ta release run v0.4.1.2           # becomes 0.4.1-alpha.2
ta release run 0.4                # becomes 0.4.0-alpha

# Preview without executing
ta release run 0.4.0-alpha --dry-run

# Validate prerequisites without running anything
ta release validate 0.4.0-alpha

# Interactive release with human-in-the-loop review checkpoints
ta release run 0.4.0-alpha --interactive

# Skip approval gates (CI mode)
ta release run 0.4.0-alpha --yes
ta release run 0.4.0-alpha --auto-approve  # Explicit auto-approve for CI

# Show pipeline steps (with base tag and commit count)
ta release show

# Show which base tag will be used for release notes
ta release show --from-tag v0.12.7-alpha

# Create a customizable .ta/release.yaml
ta release init
```

#### Dispatching a release with a custom tag label

The standard `ta release run` pipeline creates a `v<semver>` git tag and pushes it, which triggers the `push: tags: v*` CI path. For public alpha labels that don't follow the `v*` pattern (e.g. `public-alpha-v0.13.1.1`), use `ta release dispatch` to trigger the release workflow via `workflow_dispatch` instead:

```bash
# Trigger a release with a human-readable public label
ta release dispatch public-alpha-v0.13.1.1

# Mark as pre-release on GitHub
ta release dispatch public-alpha-v0.13.1.1 --prerelease

# Explicit repo (defaults to git remote auto-detection)
ta release dispatch public-alpha-v0.13.1.1 --repo Trusted-Autonomy/TrustedAutonomy

# Different workflow file
ta release dispatch public-alpha-v0.13.1.1 --workflow release.yml
```

`ta release dispatch` requires the [GitHub CLI (`gh`)](https://cli.github.com) to be installed and authenticated (`gh auth login`). The release workflow creates the tag automatically — no local `git tag` needed. Monitor the run with:

```bash
gh run list --repo Trusted-Autonomy/TrustedAutonomy --workflow release.yml
```

> **Deprecated**: `ta release dispatch` prints a deprecation warning pointing at `ta release run <version> --channel <channel>` — the `ReleaseAdapter`-based publish path described below. `dispatch` is kept as-is (not removed, no removal date yet) since it's still the only path for non-`v*` tag labels until `--label` grows adapter support; see `docs/release-design.md` §7 for the full migration mapping.

#### Release Adapters — Channels, Promote, Status, and Publish Targets

Publishing is pluggable via the `ReleaseAdapter` trait (`crates/ta-release`): built-in `github`, `remote-file` (`s3://`, `sftp://`, `file://`), and `youtube` (`youtube://channel/<id>`) adapters, plus third-party plugin adapters (Steam, App Store, or anything else) discovered from `.ta/plugins/release/`. Design reference: `docs/release-design.md`.

**Channel model** — one of `draft`, `rc`, `stable`, `lts`, or an adapter-specific custom name (e.g. `nightly` for GitHub):

```bash
# Move an already-published release to a different channel — no rebuild, no re-tag.
ta release promote v0.14.16-rc.1 --to stable

# Show current publish state for a version (channels, asset checksums, publish time).
ta release status v0.14.16-rc.1

# List recent releases across channels (local history + live adapter status where available).
ta release list --channel stable --limit 10

# List built-in adapters and the publish_url schemes they claim.
ta release adapters
```

**Configuring a non-GitHub publish target** — add a `[release]` table to `.release.toml`:

```toml
# .release.toml
[release]
publish_url = "s3://my-bucket/releases"   # or "sftp://host/path", "file:///local/dir"
default_channel = "stable"                # used by `ta release run` when --channel is omitted
version_files = ["Cargo.toml"]            # empty/omitted for non-semver (content) adapters
```

With no `[release]` section at all, `ta release run`/`promote`/`status` resolve to `GitHubReleaseAdapter` as long as a git remote is configured — the zero-config path behaves exactly as before. `RemoteFileReleaseAdapter` doesn't require a semver version — content pipelines can pass an arbitrary label (e.g. `ta release run episode-3 --channel draft`) instead of a version number.

**Publishing a video to YouTube** — content pipelines set `publish_url` to `youtube://channel/<channel-id>` and pass a project-internal label instead of a semver version. Visibility is derived from the channel: `draft` → private, `rc`/`nightly` → unlisted, `stable`/`lts` → public. Title comes from `version_or_label`, description from the release notes/commit log. Set `YOUTUBE_OAUTH_TOKEN` (an OAuth 2.0 access token with the `youtube.upload` scope) in the environment before running:

```toml
# .release.toml
[release]
publish_url = "youtube://channel/UCxxxxxxxxxxxxxxxxxxxxxx"
default_channel = "draft"
```

```bash
YOUTUBE_OAUTH_TOKEN=ya29.xxxx ta release run episode-3 --channel stable
```

**Homebrew tap auto-update** — when `[release.homebrew]` is configured, a `github` adapter publish to the `stable` channel automatically opens a PR in the tap repo bumping the formula's `version` and `sha256` (computed from the first published asset). This replaces the old manual Homebrew Tap step and needs no local clone — every step goes through `gh api`. A tap-update failure is non-fatal and prints an actionable warning; the GitHub release itself has already succeeded by that point.

```toml
# .release.toml
[release.homebrew]
tap_repo = "trustedautonomy/homebrew-tap"
formula_path = "Formula/ta.rb"
# base_branch = "main"   # optional, defaults to "main"
```

**Third-party publish targets via plugins** — an unrecognized `publish_url` scheme (or `--adapter <name>`) is looked up as a plugin name in `.ta/plugins/release/<name>/` (project-local) or `~/.config/ta/plugins/release/<name>/` (user-global), the same JSON-over-stdio pattern VCS/messaging/social/db plugins use. Steam and App Store publishing ship this way rather than as built-in Rust adapters — both require a proprietary, licensed SDK TA's own binary can't vendor. See `docs/community-release-plugin.md` for the full wire protocol and a worked example authoring a `steam://` adapter.

```toml
# .release.toml — resolves to a plugin named "steam" in .ta/plugins/release/steam/
[release]
publish_url = "steam://app/12345"
default_channel = "beta"
```

**Opting a pipeline into adapter-based publish** — add a `publish:` step as the pipeline's last step in `.ta/release.yaml` (this replaces the implicit tag-push-GitHub-Actions ending with an explicit `ReleaseAdapter::publish()` call; nothing existing is removed, this is additive):

```yaml
steps:
  # ... existing version bump / build / notes / commit-and-tag steps ...
  - name: Publish
    publish:
      adapter: remote-file       # optional — defaults to resolving from .release.toml / git remote
      assets:
        - dist/ta-linux-x86_64.tar.gz
        - dist/ta-macos-arm64.tar.gz
```

`ta release run <version> --channel <channel> --adapter <name>` passes the channel/adapter through to the pipeline's `publish:` step (both flags are optional overrides on top of `.release.toml`'s `default_channel`/`publish_url`).

From `ta shell`, the `release` shortcut launches the pipeline as a long-running command:

```
ta shell> release v0.10.6
```

The `--interactive` flag uses the `releaser` agent with `ta_ask_human` for review checkpoints. The human stays in `ta shell` throughout — the agent asks for release notes approval and publish confirmation interactively.

**Approval gate TTY policy**: `ta release run` enforces a strict TTY policy at every approval gate:

| Context | Flag | Behavior |
|---|---|---|
| TTY (terminal) | none | Direct `[y/N]` prompt on stdin |
| Any context | `--auto-approve` / `--yes` | Skip all gates (CI mode) |
| non-TTY | `--interactive` | Agent uses `ta_ask_human`; Studio/`ta shell` surfaces questions |
| non-TTY | none | **Fails immediately** with actionable error before any steps execute |

When running from a daemon, Studio, or any non-TTY context **without** `--interactive` or `--auto-approve`, the command will exit with:
```
approval gate requires human input but stdin is not a TTY.
Run with --interactive (routes approvals via ta_ask_human for daemon/Studio use)
or --auto-approve to skip all gates.
```
This prevents the pipeline from hanging indefinitely on a stdin read that can never be answered.

**Approval gate behavior**: Most approval gates default to `[y/N]` (must type `y` to proceed). The "Review release notes" gate defaults to `[Y/n]` — pressing Enter proceeds, `n` aborts. This reduces friction for the common case where the notes look correct.

**`--yes` / `--auto-approve`**: Both flags skip all approval gates and the constitution compliance check entirely. Use in CI pipelines or scripted releases.

**Constitution compliance check**: The default pipeline includes a programmatic constitution check step that runs `scan_for_violations()` (static rule scan) and the supervisor agent against the release diff. The verdict is displayed:
- `[PASS]` or `[WARN]`: gate defaults Y (Enter proceeds)
- `[BLOCK]`: gate defaults N (must type Y to override)

When no constitution is configured (no `.ta/constitution.toml`), the check prints "No constitution configured — skipping check." and continues.

The `ta release validate` command checks prerequisites before running: version format, git cleanliness, tag availability, pipeline configuration, and toolchain presence. Use it in CI to gate releases.

Pipeline steps can be shell commands or agent goals with optional approval gates:

```yaml
# .ta/release.yaml
steps:
  - name: Build & test
    run: |
      ./dev cargo build --workspace
      ./dev cargo test --workspace

  - name: Generate release notes
    agent:
      id: releaser
      phase: "v0.4.0"
    objective: "Synthesize release notes for ${TAG}."
    output: .release-draft.md

  - name: Push to remote
    requires_approval: true
    run: git push origin main && git push origin ${TAG}
```

Variables available: `${VERSION}`, `${TAG}`, `${COMMITS}`, `${LAST_TAG}`.

The `version_policy` section controls how plan phase IDs are converted to semver. Templates use `{0}`..`{3}` for numeric segments and `{pre}` for the prerelease suffix:

```yaml
# .ta/release.yaml (customize version normalization)
version_policy:
  prerelease_suffix: "alpha"          # default suffix for bare versions
  two_segment: "{0}.{1}.0-{pre}"     # 0.4 -> 0.4.0-alpha
  three_segment: "{0}.{1}.{2}-{pre}" # 0.4.1 -> 0.4.1-alpha
  four_segment: "{0}.{1}.{2}-{pre}.{3}"  # 0.4.1.2 -> 0.4.1-alpha.2
```

Examples for other projects:
- **No prerelease**: set `three_segment: "{0}.{1}.{2}"` and `prerelease_suffix: ""`
- **Beta channel**: set `prerelease_suffix: "beta"`
- **RC numbering**: set `four_segment: "{0}.{1}.{2}-rc.{3}"`

#### Configuring version bumps

The built-in "Version bump" step has three tiers of behavior, from least to most configuration:

**Tier 1 — no config (default)**: The step auto-detects `./scripts/bump-version.sh`. If present, it calls it with `${VERSION}` and `--last-tag ${LAST_TAG}`. If absent, it runs a `sed` pass over `Cargo.toml`, `crates/*/Cargo.toml`, and `apps/*/Cargo.toml`.

**Tier 2 — `./scripts/bump-version.sh` present**: If your project has this script, it is called automatically. No additional config needed.

**Tier 3 — `version_bump_command` (fully custom)**: Set a top-level field in `.ta/release.yaml` to replace the built-in heuristic entirely. After the command runs, TA auto-stages all files it modified. Any project — npm, Python, Go, Rust — can wire in its own bump tool:

```yaml
# .ta/release.yaml
version_bump_command: "./scripts/bump-version.sh {version} --last-tag {last_tag}"
steps:
  - name: Version bump
    run: echo "replaced by version_bump_command"
  # ... other steps ...
```

Placeholders:
- `{version}` — the target semver string (e.g., `0.15.30-alpha.5`)
- `{last_tag}` — the previous git tag (empty string if none)

Both `{version}` / `{last_tag}` and `${VERSION}` / `${LAST_TAG}` shell-style forms are accepted.

Examples for other ecosystems:

```yaml
# npm
version_bump_command: "npm version {version} --no-git-tag-version"

# Python / bump2version
version_bump_command: "bump2version --new-version {version} patch"

# Go / custom script
version_bump_command: "./scripts/set-version.sh {version}"
```

`ta release run` is fully self-contained once `version_bump_command` is set — no manual pre-steps needed.

#### Pre-Release Checklist

Before publishing a public release, run the full verification suite including integration and E2E tests:

```bash
# Standard verification (required)
./dev cargo build --workspace
./dev cargo test --workspace
./dev cargo clippy --workspace --all-targets -- -D warnings
./dev cargo fmt --all -- --check

# Integration and E2E tests (recommended before public releases)
./dev cargo test -- --ignored --test-threads=1
```

The `--ignored` flag runs tests marked `#[ignore]` — these include E2E tests that require a live daemon and integration tests with real external tools. Run them with `--test-threads=1` to avoid port conflicts between daemon instances.

**E2E test descriptions** (in `crates/ta-changeset/tests/validation_log.rs`):

| Test | What it exercises |
|------|------------------|
| `test_draft_validation_log_e2e` | Starts a live `ta-daemon`, writes a workflow with `required_checks = ["echo validation-ok"]`, verifies the daemon socket is reachable and the workflow TOML parses correctly. Full `validation_log` assertion requires an MCP client session. |
| `test_dependency_graph_e2e` | Starts a live daemon, writes a two-step workflow with `depends_on = ["step-1"]`, validates structure: two steps, correct dependency reference. Full ordering assertion requires an MCP client session. |
| `test_ollama_agent_mock_e2e` | Starts a live daemon, validates a canned Ollama API response fixture (model, done fields). Full test with mock HTTP server on `localhost:11434` requires additional setup. |

To run a single E2E test:

```bash
./dev cargo test -p ta-changeset test_dependency_graph_e2e -- --ignored
```

### Publishing to crates.io

`cargo install ta-cli` works once all workspace crates are published to crates.io.
Crates are published in dependency order by `scripts/publish-crates.sh`.

#### CARGO_REGISTRY_TOKEN setup

1. Generate a crates.io API token at <https://crates.io/settings/tokens>
   - Scope: **Publish new crates** + **Publish updates** for the `ta-*` namespace
2. Add the token as a GitHub repo secret:
   - Repository → **Settings → Secrets and variables → Actions → New repository secret**
   - Name: `CARGO_REGISTRY_TOKEN`
   - Value: the token from step 1
3. The `publish-crate` CI job in `release.yml` runs automatically after each GitHub release
   and uses this secret. It skips gracefully if the secret is not set.

#### Manual publish (first-time or recovery)

```bash
# Dry-run — check all crates pass publishability before committing to real publish
CARGO_REGISTRY_TOKEN=<token> ./scripts/publish-crates.sh --dry-run

# Full publish — publishes all crates in dependency order, skips already-published versions
CARGO_REGISTRY_TOKEN=<token> ./scripts/publish-crates.sh
```

The script computes the order itself from `cargo metadata` (a crate is published only after
every workspace crate it depends on; ties break by name), so adding a crate needs no edit.
It publishes all 50 workspace crates with a 20-second delay between each to allow crates.io
index propagation. Total publish time is roughly 20 to 30 minutes.
`./scripts/publish-crates.sh --list-order` prints the order (no token, no network), and
`./scripts/test-publish-order.sh` checks that every crate is listed once, after its
dependencies, and that internal dependencies carry a version.

**Before the first publish: four git dependencies must be on crates.io.** crates.io cannot
resolve a git source, so these standalone crates (all `Trusted-Autonomy/<name>`, Apache-2.0,
tag `v0.1.0`) have to be published first, in this order: `decision-gate`, `typed-ask`,
`task-graph`, then `consensus-panel` (which itself needs `version = "0.1.0"` added to its own
`decision-gate` git dependency). The workspace already carries `version = "0.1.0"` next to each
`git = ...` (cargo uses the git source for local builds and the version when packaging).
The script checks this before publishing anything and stops with the crate names if one is
missing from crates.io.

#### Verifying cargo install works

After all crates are published, verify in a clean environment:

```bash
# In a container or fresh environment with no local workspace
cargo install ta-cli
ta --version
```

#### Troubleshooting

- **"crate version already exists"**: The version is already published — this is harmless,
  the script skips already-published versions automatically.
- **"is a git dependency and is not on crates.io"**: publish that crate first (see above),
  then re-run. Nothing was published by the failed run.
- **"no matching package named ta-foo found in registry"**: a workspace dependency was not
  published yet. Re-run; the script skips versions that are already published.
- **"CARGO_REGISTRY_TOKEN not set"**: Set the env var or add the GitHub secret.
- **"insufficient permissions"**: The token does not have publish rights. Regenerate it
  with the correct scopes at <https://crates.io/settings/tokens>.

### Versioning and Release Lifecycle

TA uses [semver](https://semver.org/): `MAJOR.MINOR.PATCH-prerelease`.

| Tag | Meaning |
|-----|---------|
| **alpha** | Active development. APIs may change. Not for production. |
| **beta** | Feature-complete for the cycle. APIs stabilizing. |
| **rc.N** | Release candidate. Bug fixes only. |
| *(none)* | Stable release. Semver guarantees apply. |

Plan phases map to release versions:

| Plan Phase | Release Version |
|------------|----------------|
| v0.4 | `0.4.0-alpha` |
| v0.4.1 | `0.4.1-alpha` |
| v0.4.1.2 | `0.4.1-alpha.2` |

All current releases are `alpha`. Beta begins at v0.8 (Event System). Stable `1.0.0` requires all v0.x features hardened, public API frozen, and security audit complete.

### Decision Observability

Every decision in the TA pipeline is observable:

```bash
# Decision trail for a goal
ta audit show <goal-id>

# Structured export for compliance reporting
ta audit export <goal-id> --format json

# Verify audit log integrity (hash chain)
ta audit verify

# Verify cryptographic attestation signatures on all events
ta audit verify-attestation

# Verify a specific event by UUID prefix
ta audit verify-attestation <event-id-prefix>

# Recent events
ta audit tail -n 20
```

Policy decisions capture which grants were checked and why. Agent decisions can include alternatives considered. Review decisions support structured reasoning with rationale.

### Audit Trail

TA maintains an append-only, SHA-256 hash-chained audit log of every action:
- Goal creation, state transitions
- Draft builds, approvals, rejections, amendments
- Policy evaluations with grant-level detail
- Human review decisions with reasoning
- Conflict detection and resolution
- Per-tool-call MCP audit entries (tool name, caller mode, target URI, goal run ID)
- Auto-approval decisions with condition evaluation details

Every MCP tool invocation (`ta_fs_write`, `ta_goal_start`, `ta_pr_build`, etc.) is individually logged to the audit trail with the agent identity, caller mode (`Normal`, `Orchestrator`, or `Unrestricted`), and the tool name. Agent identity is resolved from `TA_AGENT_ID` (set by orchestrators), falling back to the dev session ID, then `"unknown"`. This gives full traceability of which agent called which tool, when, and in what security context.

#### Cryptographic Attestation

Audit events can be cryptographically signed with an Ed25519 key so that retroactive forgery is detectable — even without a hardware TPM.

Enable attestation in `.ta/workflow.toml`:

```toml
[audit]
attestation = true
# keys_dir defaults to .ta/keys/
```

When TA starts with attestation enabled and no key exists yet, it generates a keypair:
- `.ta/keys/attestation.pkcs8` — PKCS8 DER private key (keep private)
- `.ta/keys/attestation.pub` — hex-encoded public key (safe to share)

`ta audit verify-attestation` only reads an existing key. It never creates one; if no key is found it stops with the path it looked in and tells you to enable `[audit] attestation = true` (or point `--keys` at the right directory).

Verify signatures:

```sh
# Verify all signed events
ta audit verify-attestation

# Verify a specific event
ta audit verify-attestation <event-id-prefix>

# Use a custom keys directory
ta audit verify-attestation --keys /path/to/keys
```

Output shows `OK`, `INVALID SIGNATURE`, or `unsigned` for each event. Any `INVALID SIGNATURE` exits with code 1 — wiring this into CI catches tampering automatically.

Hardware backends (TPM 2.0, Apple Secure Enclave) are community-contributed plugins that implement the `AttestationBackend` trait.

### Multi-Party Approval

By default, a single `ta draft approve` is enough to move a draft to `Approved`. For high-stakes projects you can require N distinct approvals before a draft can be applied.

Configure in `.ta/workflow.toml`:

```toml
[governance]
require_approvals = 2
approvers = ["alice", "bob", "carol"]   # empty = any reviewer accepted

# Optional: identity that may bypass quorum in emergencies (logged prominently)
override_identity = "emergency-admin"
```

Each team member approves independently:

```bash
# Alice approves
ta draft approve <id> --as alice
# → Recorded approval from 'alice' (1/2 approvals — 1 more needed)

# Bob approves — quorum reached
ta draft approve <id> --as bob
# → Approved draft package <id> (2/2 approvals — quorum reached)

# Now the draft can be applied
ta draft apply <id>
```

Rules:
- Approvals accumulate on the draft. The same reviewer cannot approve twice.
- If `approvers` is non-empty, only listed identities are accepted.
- If `require_approvals = 1` (default), the old `--reviewer` flag continues to work.
- Legacy `ta draft approve <id>` (no `--as`) uses `--reviewer human-reviewer` and counts as one approval.

#### Emergency Override

A designated `override_identity` can bypass the quorum requirement. The override is written to the audit log and printed with a `⚠` warning:

```bash
ta draft approve <id> --as emergency-admin --override
# ⚠  Override by 'emergency-admin': quorum requirement bypassed (audit trail updated).
# Approved draft package <id> by emergency-admin
```

### Machine-Readable Install Facts (for installers and scripts)

Scripts ask `ta` what it can do instead of parsing `--help` or human text. Each command below prints exactly one JSON document on stdout; progress, warnings and the deprecation notice go to stderr. Every document carries `schema_version`, and its JSON Schema is generated from the Rust type into `schema/` (`capabilities`, `daemon_probe`, `terms_status`, `daemon_report`, `init_report`, `vcs_setup_report`).

**What can this `ta` safely do?**

```bash
ta capabilities           # human summary: yes/NO per capability, with evidence
ta capabilities --json    # versioned document
```

Fields: `capabilities_schema`, `ta_version`, `platform` (`os`, `arch`), `daemon_passes_restricted_flags`, `supports_chat_mode`, `supports_origin`, `rules_engine`, `outcome_roles`, `nats_credentials`, `terms_status`, `atomic_apply`, `sandbox_providers` (name and what each enforces), `daemon_probe` and an `evidence` line per capability.

A capability is `true` only when the code path ran and worked: the probe parses `ta run --chat-mode` / `--origin`, compiles a strict rules posture and checks it denies, journals and rolls back a file change, and so on. A flag appearing in `ta run --help` proves nothing. The daemon-side capabilities (`daemon_passes_restricted_flags`, `outcome_roles`, `nats_credentials`) come from the sibling `ta-daemon` binary itself (`ta-daemon --print-capabilities`), which builds a real chief-of-staff launch and checks it carries `--chat-mode --origin cos`. They are `false` whenever the daemon cannot vouch: `daemon_probe.state` is `binary_not_found`, `probe_unsupported` (a daemon older than the probe) or `probe_failed`, and `daemon_probe.detail` says what to do (usually reinstall `ta` and `ta-daemon` together). `daemon_passes_restricted_flags` additionally requires this `ta` to support chat mode and origin.

**Terms of use.**

```bash
ta terms-status --json
```

`status` is `current`, `stale`, `not_accepted` or `unavailable`. `document_version` and `document_sha256` identify the exact terms text this build shows (`ta view-terms` prints that text plus one extra trailing newline). Acceptance records both; when the text changes, the stored hash no longer matches and the status is `stale`, so the next `accept-terms` re-prompts. A record written before hashes were stored stays `current` while its short hash matches and is flagged `legacy_record`. The plain `ta terms-status` text (`Status: current`, `Version:` lines) is unchanged.

**Daemon, init and VCS setup.**

```bash
ta daemon status --json                 # state, pid, port, url, pid_file, log_file, reasons
ta daemon start --json                  # same document after the start
ta daemon restart --json                # also previous_pid
ta init --json
ta setup vcs --dry-run --json
```

`state` for the daemon commands is `running`, `starting`, `degraded`, `unresponsive`, `stale_pid`, `not_running`, `other_project` or `external`; `starting` and `degraded` list `reasons` with a `next_step`. `ta daemon start --foreground --json` is refused (a foreground daemon never returns). When `ta init --json` or another JSON command is the first to need the terms, the terms notice is written to stderr so stdout stays one document. Secrets never pass through these documents; supply them with `ta credentials add --secret-stdin` (see Credential Management).

### Credential Management

TA manages credentials so agents never hold raw secrets. Agents request access; TA provides scoped, time-limited session tokens. This is the foundation for all external service integrations (MCP servers that need auth, API keys, OAuth tokens).

```bash
# Add a credential (secret is stored with 0600 file permissions). Give the
# secret on standard input or from an environment variable so it never
# appears in `ps` or your shell history:
printf %s "$GITHUB_TOKEN" | ta credentials add --name "GitHub Token" --service github --secret-stdin
ta credentials add --name "GitHub Token" --service github --secret-env GITHUB_TOKEN

# Add with scopes
printf %s "$GMAIL_TOKEN" | ta credentials add --name "Gmail Read" --service gmail \
  --secret-stdin --scope "read" --scope "labels"

# List credentials (secrets are never shown -- only name, service, scopes)
ta credentials list

# Rotate a credential's secret in place (e.g. a rotated model-provider API
# key) -- keeps its id, name, service, and scopes unchanged, so anything
# already referring to it by id (an issued grant, a role binding in
# .ta/team.toml) keeps working and just resolves to the new secret on the
# next agent launch. Prefer this over revoke + add for rotation.
printf %s "$NEW_KEY" | ta credentials update <credential-id> --secret-stdin

# Revoke a credential
ta credentials revoke <credential-id>

# Issue a scoped, time-limited session token for a specific agent
ta credentials grant <credential-id> --agent <goal-id> --scope "read" --ttl 3600
```

**Headless/scripted use**: the vault's encryption key is protected by the OS keychain
by default, which can require an interactive GUI permission prompt the first time a
project's vault is created. On a machine with nobody present to answer that prompt
(CI, an installer script, an SSH session), this **hangs indefinitely** rather than
failing -- set the `TA_NO_KEYCHAIN` environment variable (to any value) before running
`ta credentials add`/`update`/`revoke`/`grant` to force file-based key custody
(an owner-only file in the per-user state directory, not in the project) instead and skip the keychain entirely.
To make that choice permanent for your user, run `ta credentials custody file`.

**Where the secret comes from.** `add` and `update` need exactly one of:

| Flag | Source |
|---|---|
| `--secret-stdin` | Standard input, read to the end. One trailing newline is dropped; nothing else is trimmed. |
| `--secret-env NAME` | The environment variable `NAME` (give the variable's name, not the secret). |
| `--secret VALUE` | The command line. Still works, but TA warns on stderr: the value is visible in `ps` and your shell history. |

An empty secret is refused, and an unset `--secret-env` variable is an error that names the variable. The secret is never printed: not in the confirmation, the `--secret` warning, or any error text (an `--secret-env` argument that is not an `UPPER_CASE` name is not echoed either, in case it was the secret).

`<credential-id>` accepts a full UUID or any unambiguous prefix, for `update`, `revoke`, and `grant` alike.

Credentials are stored, **encrypted at rest**, in `.ta/credentials.json`. Session
grants are minted by `ta-credential-broker` as signed
[biscuit](https://www.biscuitsec.org/) tokens (v0.17.6.4) with configurable
TTL:

```
Agent requests: "I need gmail read access for goal abc123"
TA issues:      a biscuit grant: { credential, agent: "claude-code", scopes: ["read"], ttl: 3600s }
Agent uses:     the grant (never the raw credential)
TA proxies:     grant → real credential on each API call
```

Unlike the plain reference ids TA used before v0.17.6.4, a grant is
self-contained and cryptographically signed: any process holding the
broker's public key (stored alongside `credentials.json` in `.ta/`) can
verify one offline -- no round trip to whichever process minted it. This is
what lets `ta credentials grant` (a CLI process) mint a grant that the MCP
gateway (a different process) can independently verify for broker-mediated
connectors, below. A holder can also *attenuate* a grant it already has --
narrow its scopes and shorten its TTL by appending a block, without needing
the broker's signing key at all -- which is how swarm sub-goal fan-out
narrows credentials hop-by-hop (see "Swarm fan-out narrowing is
cryptographic" below).

`ta credentials grant` mints a grant directly for inspection or manual use;
`ta run --credential-scopes` (below) does the same thing internally for
every credential it hands to an agent process -- each one is only injected
after its own grant has been minted and verified, so a credential that
fails either step (for example, an already-expired TTL) is withheld rather
than handed over.

#### Encryption at Rest

`.ta/credentials.json` is encrypted with [age](https://age-encryption.org)
(X25519). The encryption key is held in the OS-native keychain when one is
available -- macOS Keychain, Windows Credential Manager, or a Secret Service
daemon on Linux -- so the raw key never touches disk. When no keychain
backend is reachable (common on headless Linux hosts with no Secret Service
daemon running), TA falls back to an owner-only key file in the per-user
state directory (`secrets/vault-key`, see "The credential vault key" under
"Where TA Keeps Its Secrets") and logs a warning. It is never placed next to the
vault, because an agent that can read the project could then decrypt it. `ta doctor`
reports which mode is active:

```
[ok]   Credential vault     encrypted at rest; key held in the OS keychain
```

or, in fallback mode:

```
[warn] Credential vault     encrypted at rest, but the encryption key is a fallback
       file at ~/Library/Application Support/TrustedAutonomy/projects/p_.../secrets/vault-key
       (the OS keychain was unavailable when the vault was created)
       Fix: Back up this file separately from the vault (losing it makes
       existing credentials unrecoverable) ...
```

On macOS, `ta doctor` also reports the custody mode against the binary's signing:

```
[warn] Key custody          custody is `keychain` but /Users/you/.local/bin/ta has no Team ID.
       macOS then identifies it by its cdhash, which changes on every rebuild ...
       Fix: Run: ta credentials custody file   (copies this project's keychain secrets ...
```

If the key is lost or corrupted, TA refuses to silently drop your
credentials -- opening the vault fails with an actionable error instead of
returning an empty vault or overwriting the encrypted file.

TA only opens a vault that is age ciphertext. A file at `.ta/credentials.json`
that is not -- a plaintext JSON vault from before encryption at rest existed,
a file someone dropped into the project, or any other bytes -- is refused with
`the credential vault at <path> is not age-encrypted (...)`. TA never loads,
converts or overwrites it, and does not create a key for it, so a file planted
in a project cannot inject credentials. If the file is your own vault, restore
the encrypted original from backup. Otherwise move it aside
(`mv .ta/credentials.json .ta/credentials.json.rejected`) and re-add your
credentials with `ta credentials add`. There is no conversion command. A
missing or zero-byte vault file is simply a new, empty vault.

#### Enforcing Declared Credential Scopes

`ta run` accepts `--credential-scopes` (comma-separated) to declare which
scopes the launched agent is allowed to use:

```bash
ta run "Sync gmail labels" --credential-scopes "read,labels"
```

When set, the agent process no longer inherits your shell's full
environment. It receives an explicit, narrow environment instead: a small
non-secret baseline (`PATH`, `HOME`, and similar), plus only the credentials
registered via `ta credentials add` whose declared `--scope` overlaps the
list you passed. A credential registered with no scopes at all (`ta
credentials add` without `--scope`) is treated as unrestricted and is always
included. Everything else -- including credentials whose scope doesn't
overlap, and any other environment variable your shell happened to have set
-- is simply absent, not present with an empty value. Pass
`--credential-scopes ""` for "no scopes at all" (baseline + unrestricted
credentials only) -- the flag requires a value token, even an empty one.
Omitting `--credential-scopes` entirely keeps the previous behavior of full
environment inheritance, so existing scripts are unaffected.

**Swarm sub-goals are always scope-narrowed.** `--workflow swarm` sub-goals
never receive a full clone of the parent's environment, whether or not
`--credential-scopes` was passed to the parent run -- omitting it narrows
sub-goals down to just the baseline and unrestricted credentials. If your
swarm sub-goals need a specific credential (e.g. a `GITHUB_TOKEN` for `gh pr
create`), register it in the vault with a matching scope and pass
`--credential-scopes` on the parent `ta run --workflow swarm ...` command:

```bash
printf %s "$GITHUB_TOKEN" | ta credentials add --name GITHUB_TOKEN --service github --secret-stdin --scope "ci.push"
ta run "Ship the release" --workflow swarm --sub-goals "Build" "Test" \
  --credential-scopes "ci.push"
```

This is a real fix at both ends of the fan-out, not just an outer wrapper:
the nested `ta run` process each sub-goal spawns receives the same
`--credential-scopes` value explicitly and applies the identical scope
filter to its own eventual agent spawn -- clearing the environment there too
-- rather than relying solely on what the parent process happened to strip.

**Swarm fan-out narrowing is cryptographic, not just conventional
(v0.17.6.5).** For a broker-mediated connector, a sub-goal that already holds
a biscuit grant for a credential (because its own parent spawn handed it one)
doesn't get a brand-new, independently-minted grant when it fans out to its
own sub-sub-goals -- it *attenuates* the token it's already holding, in
process, via `biscuit.append()`. No network round trip, and no root signing
key is needed to attenuate; that's the whole point of a biscuit. The
practical difference from a fresh mint: the resulting child token carries a
`check` clause that the broker's authorizer enforces on every use, so a
scope dropped at *any* hop in the chain is provably gone for every
descendant, not just absent from a list a well-behaved caller happens to
consult. A two-level-deep swarm (a sub-goal that itself runs `--workflow
swarm`) narrows the same way at both hops -- the grandchild's token can be
cryptographically proven to reject a scope its grandparent held but its
parent never passed down, even if that parent's own bookkeeping were
compromised.

This is transparent -- no new flags -- and falls back to today's
independent-mint-from-the-vault behavior whenever there's no held token to
attenuate: the top-level swarm launch (nothing to inherit from yet) and any
credential that isn't broker-mediated for this connector (its scope handoff
still goes through the `--credential-scopes` narrowing above, pending
per-tool credential shims in a later phase). Each attenuation also narrows
the token's TTL to whichever is shorter: the caller's requested TTL, or the
parent token's own remaining validity -- so a sub-goal can never end up
holding a longer-lived grant than the process that spawned it.

#### Broker-Mediated Connectors

Even with `--credential-scopes` narrowing which credentials an agent
process's environment can see, every credential that *is* injected still
lands there as a **raw secret value** -- the agent, and the LLM driving it,
can read it directly and can embed it verbatim in any MCP tool call, where
it's visible again in the staged JSON a human later reviews. Broker
mediation (v0.17.6.3) closes that specific leak for connectors used through
`ta_external_action`: the agent never holds the real secret at all, only a
symbolic connector id and an opaque session token.

Declare a connector in `.ta/connectors.toml`:

```toml
[connectors.github]
credential_name = "GITHUB_TOKEN"   # matches the `--name` used in `ta credentials add`
broker_mediated = true
required_scope = "repo.write"      # checked against the session token's allowed_scopes

[connectors.slack-ops]
credential_name = "SLACK_BOT_TOKEN"
# broker_mediated omitted -> defaults to false: the reduced-security
# fallback below, unchanged from pre-v0.17.6.3 behavior.
```

`broker_mediated` defaults to `false` -- adding a `[connectors.*]` entry at
all does not change a credential's delivery path by itself. Migration is
connector-by-connector: only credentials backing a connector explicitly
marked `broker_mediated = true` are withheld from the agent's environment.

**How the two paths differ:**

| | `broker_mediated = false` (default) | `broker_mediated = true` |
|---|---|---|
| What the agent's env contains | `GITHUB_TOKEN=ghp_...` (the raw secret) | `TA_SESSION_TOKEN_GITHUB_TOKEN=<biscuit grant>` (opaque) |
| What `ta_external_action` needs | Nothing connector-specific | `connector: "github"`, `session_token: "<biscuit grant>"` |
| Where the real secret is attached | Wherever the agent's own process/plugin script chooses to use the env var | Only to the gateway's own outbound call to the connector's plugin, as `TA_CONNECTOR_SECRET` on that one subprocess invocation |
| Does the secret ever appear in the agent-visible request or response? | Potentially -- nothing stops the agent from echoing it | Never |

The `broker_mediated = false` path is the same env-injection behavior TA
has always had -- kept as an explicitly-flagged reduced-security fallback
(logged at `debug`). For the dominant `git push`/`gh pr create` shell-command
case that never touches `ta_external_action` at all, see [Shell/CLI
Credential Isolation](#shellcli-credential-isolation) below; `npm`/`docker`/
raw `curl` remain on this fallback.

**End-to-end flow for a broker-mediated connector:**

1. `ta run` mints a session grant for the credential as usual (see above),
   but because `.ta/connectors.toml` marks it `broker_mediated`, the agent's
   environment receives `TA_SESSION_TOKEN_GITHUB_TOKEN=<biscuit grant>`
   instead of the raw `GITHUB_TOKEN` value.
2. The agent calls `ta_external_action` with `connector: "github"` and
   `session_token: "<biscuit grant>"` (read from its own environment)
   alongside the normal `action_type`/`payload`.
3. The gateway independently verifies the grant -- entirely offline, no
   vault round trip needed for the cryptographic check itself (expiry and
   revocation are enforced by `ta-credential-broker::CredentialBroker`
   directly), and that it was issued to this same agent -- then confirms it
   backs the `github` connector's declared credential and checks
   `required_scope` against the grant's `allowed_scopes`.
4. On success, the gateway resolves the real secret and attaches it only to
   its own call into the connector's adapter plugin (as `TA_CONNECTOR_SECRET`
   on that one subprocess invocation) -- never into the request payload, and
   never back into the response relayed to the agent.
5. If the requested scope exceeds what the token allows, the request is
   escalated through `ta_human_verify`'s confidence-gated pipeline
   (v0.17.6.6, see [Human Escalation for Credential Scope
   Elevation](#human-escalation-for-credential-scope-elevation) below)
   instead of being hard-denied. A high-confidence, low-risk elevation that
   stays within the credential's own declared scopes can auto-confirm and
   the action proceeds immediately; anything else falls through to the same
   `ta draft view` pending-actions surface other auto-policy actions use, and
   a reviewer can re-grant a wider-scoped token via `ta credentials grant`
   to unblock it manually.
6. Calling `ta_external_action` with an undeclared `connector`, or a
   `broker_mediated` connector missing/lacking a valid `session_token`,
   returns a clear, actionable error rather than silently falling back to
   the raw-secret path.

Adapter plugins (v0.17.5.3, `.ta/plugins/adapter/<name>/plugin.toml`) read
the broker-resolved secret from their own subprocess environment as
`TA_CONNECTOR_SECRET` -- it is never part of the JSON payload/result
exchanged with TA, so it cannot end up logged to `.ta/action-log.jsonl` or
echoed into a plugin's own response by accident (a well-behaved plugin
should not echo it either way).

#### Shell/CLI Credential Isolation

Broker mediation above closes the leak path for connectors used through
`ta_external_action` -- but a Bash-driven coding agent's *majority*
credentialed actions never touch an MCP tool call at all: `git push`,
`gh pr create`, `npm publish`, `docker login`, a raw `curl` with a bearer
header all read a raw secret straight out of the agent's own shell
environment. Two concrete shims close this for the tools that support it;
everything else stays on the reduced-security env-injection fallback below,
same as before this section existed.

Declare which hostnames a broker-mediated connector's credential shims
should match by adding a `hosts` list to its `.ta/connectors.toml` entry:

```toml
[connectors.github]
credential_name = "GITHUB_TOKEN"
broker_mediated = true
required_scope = "repo.write"
hosts = ["github.com"]   # enables the git-credential-helper and gh shims below
```

A connector with no `hosts` entry is invisible to both shims -- only the
`ta_external_action` broker path (above) applies to it, unchanged.

**Covered today:**

| Tool | Mechanism |
|---|---|
| `git` (`git push`, `git pull`, `git clone` over HTTPS) | `ta run` writes a repo-local `credential.helper = "!<ta binary> credential-helper"` into `.git/config` whenever a broker-mediated connector declares a matching `hosts` entry. git already supports pluggable credential helpers (`gitcredentials(7)`) -- no change to git's own behavior. On each auth request, `ta credential-helper get` reads git's `host=`/`protocol=` request from stdin, resolves the real secret via the broker/vault (the same lookup the `ta_external_action` path uses), and prints `username=`/`password=` back to git. The raw secret exists only in this short-lived helper process and in git's own pipe to it -- never in the agent's persistent shell environment or the LLM's context. A host no broker-mediated connector declares produces no output and no error, so git falls through to its own prompt/other configured helpers exactly as if this helper were never installed. |
| `gh` (GitHub CLI) | The GitHub CLI has no external-auth-token-resolution hook the way git does, so this is a different mechanism: `ta run` stages a small `gh`-named wrapper binary at `<project root>/.ta/bin/gh` and prepends that directory onto the agent's `PATH`, so a bare `gh ...` invocation resolves to the wrapper before the real CLI. Each invocation resolves the real secret the same way the git helper does, finds the real `gh` binary by searching `PATH` with the wrapper's own directory excluded, and execs it with `GH_TOKEN` set only on that one child process -- never on the wrapper's own environment, and never on the agent's own long-lived shell environment. No matching connector, no session token, or no real `gh` found on `PATH` all fail open: the wrapper runs the real `gh` unmodified wherever it can still be found, the same behavior as if the shim had never been installed. |

**Not covered yet** (stays on the `broker_mediated = false` reduced-security
env-injection fallback, `bare_process.rs`, logged at `debug`): `npm`,
`docker`, and any raw `curl`/HTTP client usage. Closing the general case
would need a local loopback forward proxy that injects the `Authorization`
header for allow-listed hosts server-side -- which requires the agent's
process to trust a local CA for TLS interception on those hosts, a real,
separate trust decision. That trust boundary is deliberately not bundled
into the git/gh shims above; it's tracked as a future phase requiring its
own explicit sign-off rather than an implicit rider on this one.

#### Human Escalation for Credential Scope Elevation

When a broker-mediated `ta_external_action` call hits a scope deficit (step
5 above), TA wires it straight into the existing `ta_human_verify` two-stage
confidence-gated pipeline (v0.17.6.6) instead of a bespoke approval path or
an indefinite hard denial:

1. **Trigger** -- a deterministic, mechanical comparison at the gateway's
   live interception point: `requested_scope ⊄ token.allowed_scopes`. Never
   an LLM judgment call.
2. **Structured escalation** -- `ta_human_verify` runs with a structured
   question carrying `requested_scope`, `current_caveats` (the scopes
   already on the deficient token), `target_uri`, `goal_id`, and
   `parent_goal_scope` (the full scope set declared on the underlying vault
   credential) as context, under a dedicated `credential_scope_elevation`
   workload type -- the same opinion/validator/gate pipeline used elsewhere,
   unchanged.
3. **Non-bypassable containment check** -- before the validator's LLM
   critique ever runs, a computational pre-check asserts `requested_scope ⊆
   parent_goal_scope`. A violation forces `verdict: Block` (which always
   rejects) regardless of what the opinion/validator pipeline would
   otherwise conclude -- an elevation can never exceed what the credential
   itself was ever allowed to grant, no matter how confident the model is.
4. **Stricter default gate** -- `credential_scope_elevation` gets its own
   built-in threshold baseline (`min_confidence = 0.9`, `max_risk_score =
   15`, `escalate_risk_score = 30`), stricter than the generic defaults used
   by code-edit-shaped workloads, since a wrong auto-confirm here mints a
   real, usable credential grant rather than just approving a text answer.
   It intentionally does not inherit `[human_verify.default]` -- a
   project's house-style default tuned for code review shouldn't silently
   loosen the one gate that hands out live secrets. Override it explicitly
   if needed:

   ```toml
   [human_verify.credential_scope_elevation]
   escalate_risk_score = 20   # even stricter than the built-in default of 30
   ```

5. **On `Commit`** -- the broker mints a fresh session token scoped to
   *only* the requested scope (never the credential's full parent scope),
   with a 15-minute TTL (shorter than the 1-hour baseline goal-run grant,
   since this is a narrow, ad hoc widening for one action rather than a
   whole session's credential set). `.ta/human-verify-audit.jsonl` gets two
   additive fields on that entry, `granted_scope` and `ttl` -- no new audit
   store. The `ta_external_action` call then proceeds immediately using the
   newly authorized secret.
6. **On anything else** -- falls through to the existing blocking
   `ta_ask_human` UI unchanged, and the action is captured for review
   exactly as an unresolved scope deficit always was.

### Context Memory

Persistent, framework-agnostic memory that survives across sessions and works with any agent. When you switch from Claude Code to Codex mid-project, or run multiple agents in parallel, context doesn't get lost. TA owns the memory -- agents consume it.

#### Why this matters

Each agent framework has its own memory: Claude Code has CLAUDE.md and project memory, Codex has session state, Cursor has codebase indices. None of it transfers. TA's context memory is the *shared layer* that all agents read from and write to.

#### Basic operations

```bash
# Store a convention your team follows
ta context store "test-fixtures" \
  --value '{"rule": "Always use tempfile::tempdir() for filesystem tests"}' \
  --tag "convention" --tag "testing"

# Store structured project knowledge
ta context store "auth-architecture" \
  --value '{"approach": "JWT with RS256", "module": "src/auth/", "decided": "2026-01"}'

# Recall by exact key
ta context recall "test-fixtures"

# Semantic search (requires --features ruvector)
ta context recall "how do we handle authentication" --semantic
ta context recall "testing conventions" --semantic --limit 3

# List all entries
ta context list

# List with limit
ta context list --limit 10

# Remove an entry
ta context forget "auth-architecture"
```

#### New commands

```bash
# Semantic search (dedicated command)
ta context search "how to handle errors in this project"
ta context search "testing conventions" --limit 3

# Find entries similar to an existing entry (by UUID)
ta context similar a1b2c3d4-...

# Show full provenance for an entry (by key or UUID)
ta context explain "test-fixtures"

# Memory store statistics
ta context stats

# Store with TTL, confidence, and category
ta context store "temp-note" --value "remember this for 30 days" \
  --expires-in 30d --confidence 0.9 --category convention

# Filter list by category
ta context list --category architecture
```

#### Memory dashboard

When running `ta serve`, the web UI at `http://127.0.0.1:<port>` now includes a **Memory** tab alongside Drafts. The memory dashboard lets you:

- Browse all memory entries with category badges and confidence bars
- Search entries by key prefix
- Create new entries directly from the UI
- Delete entries
- View aggregate statistics (total entries, by category, by source, average confidence)

#### Semantic search with ruvector (optional)

Since v0.6.3, the ruvector backend is **enabled by default**, providing semantic search out of the box. `ta context search` and `ta context similar` find relevant entries by meaning rather than exact key match. Existing filesystem entries are auto-migrated on first use. The ruvector backend stores entries in `.ta/memory.rvf` using HNSW indexing for sub-millisecond recall.

To use the filesystem-only backend instead, set `backend = "fs"` in `.ta/memory.toml`.

#### How agents use memory

During macro goal sessions, agents access memory through the `ta_context` MCP tool:

```
Agent calls: ta_context { action: "recall", key: "test-fixtures" }
TA returns:  { "rule": "Always use tempfile::tempdir() for filesystem tests" }
```

This works identically for Claude Code, Codex, or any agent connected via MCP. The agent doesn't need to know which framework stored the entry.

The `ta_context` MCP tool also supports `source` and `category` parameters (v0.5.6):

```
Agent calls: ta_context {
  action: "store",
  key: "test-fixtures",
  value: {"rule": "Use tempfile::tempdir()"},
  tags: ["convention", "testing"],
  source: "claude-code",
  category: "convention"
}
```

And additional actions (v0.5.6+):

```
# Semantic search (requires ruvector backend)
Agent calls: ta_context { action: "search", query: "testing conventions", limit: 5 }

# Memory statistics (v0.5.7)
Agent calls: ta_context { action: "stats" }

# Find similar entries by ID (v0.5.7, requires ruvector)
Agent calls: ta_context { action: "similar", key: "entry-uuid-here", limit: 5 }
```

#### Automatic State Capture

TA can automatically capture knowledge from lifecycle events so agents don't repeat mistakes and new agents start with context from previous sessions:

```toml
# .ta/workflow.toml
[memory.auto_capture]
on_goal_complete = true        # Store "what worked" from approved drafts
on_draft_reject = true         # Store rejection reasons to prevent repeated mistakes
on_human_guidance = true       # Store human feedback as persistent knowledge
on_repeated_correction = true  # Auto-promote patterns corrected 3+ times
correction_threshold = 3       # How many repeats before auto-promotion
max_context_entries = 10       # Max entries injected into agent context
```

All settings default to `true` (enabled). Create `.ta/workflow.toml` to customize.

**What gets captured automatically:**

| Event | What's stored | Category |
|-------|--------------|----------|
| Goal completes | Title, changed files, change summary, module map | history, architecture |
| Draft rejected | What was attempted, rejection reason | negative_path |
| Human guidance | The guidance text and tags | preference |
| Repeated correction | Promoted to persistent preference | preference |

#### Context Injection on Launch

When `ta run` launches an agent, it queries the memory store and injects relevant entries into a "Prior Context" section in CLAUDE.md. This means every agent starts with knowledge from all previous sessions, regardless of which framework produced it.

**Phase-aware injection (v0.6.3)**: When a goal is linked to a plan phase (`--phase v0.6.3`), only entries matching that phase or global entries (no phase) are injected. Entries are grouped by category with priority ordering: Architecture > Negative Paths > Conventions > State > History.

**Semantic ranking**: With the ruvector backend (now default), injection uses semantic similarity to rank entries by relevance to the goal title.

#### Memory relevance tuning (agent manifests)

When using a context-mode agent (e.g., `ta-agent-ollama`), you can tune which memory entries are injected by adding a `[memory]` section to the agent's TOML manifest:

```toml
# ~/.config/ta/agents/qwen-coder.toml
name    = "qwen-coder"
command = "ta-agent-ollama"
args    = ["--model", "qwen2.5-coder:7b"]
context_inject = "env"

[memory]
inject      = "context"     # context | mcp | env | none
write_back  = "exit-file"   # exit-file | mcp | none
max_entries = 10            # max entries to inject (default: unlimited)
recency_days = 30           # ignore entries older than N days (default: no limit)
tags        = ["architecture", "conventions"]  # inject only entries with these tags
```

All three filters are applied together. If `tags` is empty, all categories are considered. Entries are sorted by category priority (Architecture first) before truncation to `max_entries`.

#### Project-Aware Key Schema

Memory keys use `{domain}:{topic}` format with domains auto-detected from your project type:

| Project Type | Detected By | Module Map Key | Type System Key |
|---|---|---|---|
| Rust workspace | `Cargo.toml` with `[workspace]` | `arch:crate-map` | `arch:trait:*` |
| TypeScript | `package.json` + `tsconfig.json` | `arch:package-map` | `arch:interface:*` |
| Python | `pyproject.toml` | `arch:module-map` | `arch:protocol:*` |
| Go | `go.mod` | `arch:package-map` | `arch:interface:*` |
| Generic | fallback | `arch:component-map` | `arch:type:*` |

Inspect your project's key schema:

```bash
ta context schema
```

Override auto-detection via `.ta/memory.toml`:

```toml
[project]
type = "rust-workspace"

[key_domains]
module_map = "crate-map"
type_system = "trait"

backend = "ruvector"   # default; or "fs" for filesystem-only
```

#### Negative Paths

When a draft is rejected, TA stores it as a **negative path** entry (`negative_path` category) with a `neg:{phase}:{slug}` key. Future agents see these during context injection and avoid repeating the same mistakes.

#### What gets stored

| Category | Example | How it's captured |
|----------|---------|-------------------|
| **Conventions** | "Use 4-space indent", "Run clippy before commit" | Human guidance, repeated corrections, auto-capture |
| **Architecture** | "Auth is JWT-based, module at src/auth/" | Goal completion auto-capture (v0.6.3: module extraction), agent via MCP |
| **Negative Paths** | "Tried Redis caching, rejected -- too complex for MVP" | Draft rejection auto-capture (v0.6.3) |
| **State** | "Plan progress snapshot", "dependency graph" | Agent stores via MCP (v0.6.3) |
| **History** | "Goal completed: fixed auth bug" | Goal completion auto-capture |
| **Preferences** | "Human prefers small focused PRs" | Repeated correction auto-promotion |
| **Relationships** | "config.toml depends on src/config.rs" | Agent stores via MCP |
| **Plan phases** | "v0.12.5 Semantic Memory completed" | Auto-captured when `ta draft apply` marks phase done |
| **Constitution rules** | "Never commit directly to main" | Indexed from `.ta/constitution.md` on every goal start |

#### Inspecting the memory backend

```bash
# Show which backend is active, entry count, and storage size
ta memory backend

# List entries (optionally filtered by category)
ta memory list
ta memory list --category convention
ta memory list --limit 5
```

#### Memory backend plugins

TA supports external memory backend plugins — standalone binaries that implement a JSON-over-stdio protocol. This lets you connect any storage system (Supermemory, Redis, Notion, Postgres, …) without modifying TA.

**Configuring a plugin backend** (`.ta/memory.toml`):

```toml
backend = "plugin"
plugin  = "supermemory"   # looks for ta-memory-supermemory in plugin dirs and $PATH
```

**Plugin discovery** (searched in order):

```
.ta/plugins/memory/<name>/memory.toml    (project-local)
~/.config/ta/plugins/memory/<name>/      (user-global)
ta-memory-<name> on $PATH                (bare binary, no manifest required)
```

**List and health-check discovered plugins:**

```bash
# List all discovered plugins with their capabilities and source location
ta memory plugin

# Probe each plugin (sends a stats request and shows the response)
ta memory plugin --probe
```

**Migrate local entries to a new backend:**

```bash
# Preview what would be pushed
ta memory sync --dry-run

# Push all .ta/memory/ entries to the configured backend
ta memory sync
```

**Supermemory quick-start:**

1. Install the plugin binary:
   ```bash
   cargo install --path plugins/ta-memory-supermemory
   ```
2. Set your API key:
   ```bash
   export SUPERMEMORY_API_KEY=your_key_here
   ```
3. Configure TA to use it:
   ```toml
   # .ta/memory.toml
   backend = "plugin"
   plugin  = "supermemory"
   ```
4. Verify the plugin is found:
   ```bash
   ta memory plugin --probe
   ```

**Writing a custom memory plugin:**

A plugin is any executable that reads JSON requests from stdin and writes JSON responses to stdout (one per line). The minimal protocol:

```bash
#!/bin/bash
# Example: minimal echo plugin
while IFS= read -r line; do
  op=$(echo "$line" | jq -r '.op')
  case "$op" in
    handshake) echo '{"ok":true,"plugin_name":"my-plugin","plugin_version":"0.1.0","protocol_version":1,"capabilities":[]}' ;;
    store)     echo '{"ok":true}' ;;
    recall)    echo '{"ok":true}' ;;
    lookup)    echo '{"ok":true,"entries":[]}' ;;
    forget)    echo '{"ok":true,"deleted":false}' ;;
    stats)     echo '{"ok":true,"stats":{"total_entries":0,"avg_confidence":0.0,"backends":["custom"]}}' ;;
    *)         echo '{"ok":false,"error":"unknown op"}' ;;
  esac
done
```

Place the plugin manifest at `.ta/plugins/memory/<name>/memory.toml`:

```toml
name        = "my-plugin"
version     = "0.1.0"
command     = "/path/to/my-plugin-binary"
capabilities = []
description = "My custom memory backend"
timeout_secs = 30
```

The full operation schema:

| Op | Request fields | Response fields |
|---|---|---|
| `handshake` | `ta_version` | `plugin_name`, `plugin_version`, `protocol_version`, `capabilities` |
| `store` | `key`, `value`, `tags`, `source`, `goal_id`, `category`, `expires_at`, `confidence`, `phase_id` | `ok` |
| `recall` | `key` | `ok`, `entry` |
| `lookup` | `prefix`, `tags`, `category`, `limit`, `phase_id` | `ok`, `entries` |
| `forget` | `key` | `ok`, `deleted` |
| `semantic_search` | `query`, `embedding`, `k` | `ok`, `entries` |
| `stats` | _(none)_ | `ok`, `stats` |

Example output of `ta memory backend`:

```
Memory Backend
  Active backend:  ruvector
  RuVector store:  .ta/memory.rvf (42 entries, 1.2 MiB)
  FsMemory store:  .ta/memory (3 legacy entries)

  Note: 3 legacy entries found. They will be auto-migrated
        the next time RuVectorStore is opened (at goal start).
```

#### Constitution indexing

Place a `.ta/constitution.md` file with your project's behavioral rules. TA indexes every bullet-point rule into memory as a `constitution:{section}:{slug}` entry (category: Convention, confidence 1.0) on every goal start. These rules are injected into agent context alongside history and architectural entries.

Example constitution file:

```markdown
## Core Invariants

- **Never commit directly to main**: All changes must go through a PR.
- Always run the full test suite before committing.

## Development Standards

- Use `tempfile::tempdir()` for all test fixtures that need filesystem access.
```

The indexing is idempotent — re-indexing the same rules overwrites without duplication.

#### Storage details

Entries are JSON files in `.ta/memory/`, one per key. The filesystem backend is the zero-dependency default. For semantic search, enable the ruvector backend (v0.5.5+).

#### Configuration

```toml
# .ta/workflow.toml
[memory]
backend = "filesystem"    # "filesystem" (default) or "ruvector" (v0.5.5+)
```

#### Analysis and learning goals

Some goals don't change any source files — they read the codebase and store findings to memory. Examples: "Audit all authentication paths and record what you find", "Learn the project conventions and store them for future agents", "Inspect the CI configuration and document its structure."

Without special handling, these goals produce an empty overlay diff and `ta draft build` would error with "No changes detected." That's wrong: the agent's findings *are* the deliverable.

**How it works:** When `ta draft build` detects an empty diff, it checks whether the agent wrote any memory entries during this run (by querying the memory store for entries whose `goal_id` matches). If entries exist, a *memory-only draft* is created automatically — a reviewable artifact showing every entry the agent stored.

```
$ ta run "Audit auth paths and store findings" --phase analysis
  ... agent runs, stores 4 memory entries, makes no file changes ...

$ ta draft build --latest
No file changes detected. Found 4 memory entry/entries written by this goal —
building memory-only draft.
draft package built: abc123ef-01 (memory-only)
  Goal:    Audit auth paths and store findings (abc123ef-...)
  Memory:  4 entry/entries stored (no file changes)

Review with:  ta draft view abc123ef-01
Approve with: ta draft approve abc123ef-01
  (Deny removes the memory entries: ta draft deny abc123ef-01 "reason")
```

**Reviewing a memory-only draft:** `ta draft view` shows each memory entry under a `[memory]` header — key, scope, category, and value — so you can verify the agent found what you expected.

**Approve vs deny:**
- **Approve**: entries remain in the memory store (they were written during the run — approve is a no-op on storage).
- **Deny**: entries are removed from the store, as if the agent's findings were rejected.

**Scope guard:** this behavior only fires when the overlay diff is truly empty *and* memory entries exist for the goal. Normal goals that write source files are unaffected — memory entries written alongside file changes are not captured as a separate artifact.

### Event System

TA publishes structured lifecycle events that external tools and scripts can consume.

#### Streaming events

```bash
# Stream all events as NDJSON (one JSON object per line)
ta events listen

# Filter by event type
ta events listen --filter draft_approved --filter goal_completed

# Filter by goal
ta events listen --goal <goal-id>

# Limit results
ta events listen --limit 50
```

Events are persisted to `.ta/events/<YYYY-MM-DD>.jsonl` files, rotated daily. Both CLI commands (`ta run`, `ta draft build`) and MCP tool handlers emit events to the same store, so orchestrator agents see a unified event stream regardless of how goals were created.

#### Event types

Events cover the full TA lifecycle: `goal_started`, `goal_completed`, `goal_failed`, `draft_built`, `draft_submitted`, `draft_approved`, `draft_denied`, `draft_applied`, `session_paused`, `session_resumed`, `session_aborted`, `plan_phase_completed`, `review_requested`, `policy_violation`, `memory_stored`, `workflow_started`, `stage_started`, `stage_completed`, `workflow_routed`, `workflow_completed`, `workflow_failed`, `workflow_awaiting_human`.

#### Event hooks

Configure shell commands or webhooks to run when specific events occur:

```toml
# .ta/hooks.toml
[[hooks]]
event = "draft_approved"
command = "notify-send 'Draft approved!'"

[[hooks]]
event = "policy_violation"
webhook = "https://hooks.slack.com/services/..."
```

Hook commands receive the event JSON via the `TA_EVENT_JSON` environment variable and the event type via `TA_EVENT_TYPE`.

```bash
# View configured hooks
ta events hooks
```

#### Pruning old events

Over time, daily event log files accumulate. Prune old files to reclaim disk space:

```bash
# Remove event files older than 30 days (default)
ta events prune

# Custom retention window
ta events prune --older-than-days 7

# Preview what would be removed without deleting
ta events prune --dry-run
```

Pruning removes entire daily `.jsonl` files whose date falls before the cutoff. It does not modify recent files.

#### Event routing

Event routing lets any TA event trigger an intelligent response — launch an agent to fix a build failure, start a workflow on draft denial, or escalate persistent errors to a human. Configure routing in `.ta/event-routing.yaml`:

```yaml
# .ta/event-routing.yaml
defaults:
  max_attempts: 3
  escalate_after: 2
  default_strategy: notify

responders:
  - event: goal_failed
    strategy: agent
    agent: claude-code
    prompt: |
      A goal failed. Review the error and suggest a fix or retry.
    require_approval: true
    escalate_after: 2
    max_attempts: 3

  - event: policy_violation
    strategy: block

  - event: draft_denied
    strategy: notify
    channels: [shell, slack]

  - event: memory_stored
    strategy: ignore
```

**Strategies:**

| Strategy | Behavior |
|----------|----------|
| `notify` | Deliver event to configured channels (default) |
| `block` | Halt the pipeline, require human intervention |
| `agent` | Launch a governed agent goal with event context |
| `workflow` | Start a named workflow with event data as input |
| `ignore` | Suppress the event entirely |

**Manage routing from the CLI:**

```bash
# List all configured responders
ta events routing list

# Dry-run: see what would happen for an event type
ta events routing test goal_failed

# Quick override a strategy
ta events routing set goal_failed agent
```

**Filters** narrow when a responder fires:

```yaml
- event: goal_started
  strategy: block
  filter:
    phase: "v0.9.*"        # only for v0.9.x phases
    agent_id: codex         # only for this agent
```

**Guardrails** prevent runaway automation:
- `max_attempts` stops agent retries after N failures (overrides to `notify`)
- `escalate_after` flags decisions for human attention after N attempts
- `policy_violation` events cannot be routed to `ignore`
- Agent-routed events produce governed goals with full staging and draft review

A default config ships at `templates/event-routing.yaml`. Copy it to `.ta/event-routing.yaml` to customize.

#### MCP event queries

MCP-connected agents (orchestrators, macro goal agents) can query events programmatically via the `ta_event_subscribe` tool:

```json
// Query events since a cursor timestamp
{ "action": "query", "since": "2026-03-05T10:00:00Z", "event_types": ["goal_failed", "draft_approved"] }

// Watch for new events (pass the cursor from the previous response)
{ "action": "watch", "since": "2026-03-05T10:05:23.456Z", "goal_id": "<goal-id>" }

// Get the most recent events
{ "action": "latest", "limit": 10 }
```

The response includes a `cursor` timestamp — pass it back as `since` on the next call to get only newer events. This enables efficient polling without re-reading old events.

#### Event subscriptions

Subscriptions are persistent, named bindings between an event filter and an action. Unlike event routing (which is a static YAML file applying to the whole project), subscriptions are created dynamically via the CLI and survive daemon restarts. Each subscription tracks a **cursor** — the timestamp of the last event it processed — so it picks up exactly where it left off after a restart.

**Create a subscription:**

```bash
# Log every event (default action)
ta events subscriptions add --name watch-all --action log

# Trigger a workflow when a goal fails
ta events subscriptions add \
  --name fix-on-failure \
  --type goal_failed \
  --action workflow:ci-fix

# Notify Slack and email when a draft is approved
ta events subscriptions add \
  --name draft-approved-notify \
  --type draft_approved \
  --action notify:slack,email \
  --description "Ping team when draft is approved"

# Post to a webhook for any event in plan phase v0.15.19.1
ta events subscriptions add \
  --name phase-webhook \
  --phase v0.15.19.1 \
  --action webhook:https://hooks.example.com/ta-events

# Combine type and phase filters (AND logic)
ta events subscriptions add \
  --name watch-phase-failures \
  --type goal_failed \
  --phase v0.15.20 \
  --action notify:slack
```

**Manage subscriptions:**

```bash
# List all subscriptions (shows name, enabled, action, cursor)
ta events subscriptions list

# Remove by name or UUID
ta events subscriptions remove fix-on-failure
ta events subscriptions remove a1b2c3d4

# Disable without removing (skipped during dispatch)
ta events subscriptions enable watch-all --disable

# Re-enable
ta events subscriptions enable watch-all
```

**Replay missed events:**

After a daemon restart, subscriptions resume automatically from their cursor. You can also trigger replay manually:

```bash
# Show what would be dispatched (no cursor update)
ta events subscriptions replay fix-on-failure --dry-run

# Advance cursor to latest matching event
ta events subscriptions replay fix-on-failure
```

**Action formats:**

| Format | Description |
|--------|-------------|
| `log` | Write a log entry to `.ta/subscription-dispatch.log` |
| `workflow:<name>` | Start the named workflow with the event as context |
| `notify:<channels>` | Deliver to comma-separated channel names (e.g. `slack,email`) |
| `webhook:<url>` | POST the event envelope as JSON to the URL |

**Filter composition:**

When both `--type` and `--phase` are specified, both must match (AND logic). Multiple `--type` flags combine as OR (any of the listed types).

**Subscription vs. routing comparison:**

| | Event routing | Subscriptions |
|--|---|---|
| Config location | `.ta/event-routing.yaml` | `.ta/subscriptions.json` |
| Creation | Edit YAML file | `ta events subscriptions add` |
| Restart resume | Stateless (fires on each match) | Cursor-based (no replay gaps) |
| Named | No | Yes — removable by name |
| Dynamic | No | Yes — enabled/disabled live |

#### JSON output

Key CLI commands support `--json` for programmatic consumption:

```bash
ta draft list --json
ta draft view <id> --json
ta goal status <id> --json
ta plan status --json
```

### Approval Tokens

For CI pipelines, chatbots, or other automated workflows, create tokens that authorize draft approval without interactive confirmation:

```bash
# Create a token (default: 24h expiry, draft:approve scope)
ta token create --scope draft:approve --expires 24h

# Use the token for non-interactive approval
ta draft approve <draft-id> --token <token-value>

# List all tokens
ta token list

# Clean up expired tokens
ta token cleanup
```

### Solution Knowledge Base

TA can extract reusable problem/solution pairs from memory into a curated `solutions.toml` file that ships with your project.

#### Exporting solutions

```bash
# Export NegativePath and Convention entries to .ta/solutions/solutions.toml
ta context export

# Skip interactive confirmation
ta context export --non-interactive

# Custom output path
ta context export --output path/to/solutions.toml
```

Each solution entry contains a problem description, solution, context (language/framework), and tags. Project-specific paths and UUIDs are stripped automatically.

#### Importing solutions

```bash
# Import from a local file
ta context import path/to/other/solutions.toml
```

Duplicate entries (matching by problem text) are automatically skipped.

#### Injection at runtime

When `ta run` launches an agent, solution entries matching the project type are included in the CLAUDE.md context injection under a "Known Solutions" section. Agents benefit from past solutions without rediscovering them.

### VS Code Extension

Install the **Trusted Autonomy** extension from the VS Code Marketplace to start goals, review diffs, and approve or deny changes without leaving VS Code.

#### Installation

Search for **Trusted Autonomy** in the VS Code Extensions panel, or install via the Command Palette:

```
ext install trusted-autonomy.ta
```

The extension connects to the TA daemon at `http://127.0.0.1:7700` by default. Start the daemon first:

```bash
ta start  # or: ta daemon start
```

#### Features

**TA Goals panel** — The sidebar shows all active goals with their current state (running, pr_ready, applied, failed). Icons update in real-time as goals progress.

**TA Drafts panel** — Pending drafts appear here as soon as the agent finishes. Click the inline buttons to approve, deny, or view the diff.

**Native diff viewer** — Click **View Diff** on any draft to open the changed files in VS Code's built-in diff editor. The left side shows the original; the right side shows the agent's proposed change.

**Desktop notifications** — VS Code shows a notification when a draft is ready to review, so you can stay focused on other work while the agent runs.

**Command Palette** — All commands are available via `Ctrl+Shift+P` / `Cmd+Shift+P`:

| Command | Description |
|---|---|
| `TA: Start New Goal` | Prompt for a goal description and launch the agent |
| `TA: List Drafts` | Refresh the TA Drafts panel |
| `TA: Approve Draft` | Approve the selected draft (applies changes) |
| `TA: Deny Draft` | Deny the selected draft with a reason |
| `TA: View Diff` | Open changed files in the native diff editor |
| `TA: Open Shell` | Open the TA web shell in your browser |

#### Configuration

Open **Settings → Trusted Autonomy** or add these to your VS Code `settings.json`:

```json
{
  "ta.daemonUrl": "http://127.0.0.1:7700",
  "ta.apiToken": "",
  "ta.pollIntervalSeconds": 10
}
```

Set `ta.apiToken` if your daemon has bearer token authentication enabled.

#### Get Started walkthrough

The extension includes an onboarding walkthrough. Open it via:
```
Help → Get Started → Get Started with Trusted Autonomy
```

#### Publishing

The extension is built and published by the `.github/workflows/vscode-extension.yml` CI workflow. Push a tag `vscode-v<version>` (e.g., `vscode-v0.16.0`) to trigger a Marketplace publish. Requires the `VSCE_PAT` secret configured in the repository.

---

### JetBrains Plugin (PyCharm, WebStorm, IntelliJ IDEA)

Install the **Trusted Autonomy** plugin from JetBrains Marketplace to start goals, review diffs, and approve or deny changes without leaving your JetBrains IDE.

#### Installation

Search for **Trusted Autonomy** in **Settings → Plugins → Marketplace**, or install from disk:

1. Download the plugin ZIP from [GitHub Releases](https://github.com/trustedautonomy/ta/releases)
2. Go to **Settings → Plugins → ⚙ → Install Plugin from Disk**
3. Select the downloaded ZIP

The plugin works in PyCharm, WebStorm, and IntelliJ IDEA 2024.1 and later.

#### Setup

Start the TA daemon in your project directory before using the plugin:

```bash
ta start  # or: ta daemon start
```

The plugin connects to `http://127.0.0.1:7700` by default (configurable in Settings).

#### Features

**Goals panel** — The **Trusted Autonomy** tool window (right sidebar) shows a **Goals** tab with all active agents and their current state (running, pr_ready, applied, failed).

**Drafts panel** — The **Drafts** tab shows pending drafts. Select a draft and click **Approve** or **Deny** to act on it.

**Status bar** — The bottom status bar shows daemon health and active goal count:
- `TA: 2 running` — goals in progress
- `TA: ready` — daemon connected, no active goals
- `TA: offline` — daemon not running

**IDE notifications** — Balloon notifications appear when a draft is ready to review or a goal fails.

**Tools menu** — All actions are available under **Tools → Trusted Autonomy**:

| Action | Description |
|---|---|
| Start New Goal... | Describe a goal and launch the agent |
| Approve Draft... | Pick and approve a pending draft |
| Deny Draft... | Pick and deny a draft with a reason |
| Open TA Shell | Open the web shell in your browser |

#### Configuration

Go to **Settings → Trusted Autonomy** to configure:

| Setting | Default | Description |
|---|---|---|
| Daemon URL | `http://127.0.0.1:7700` | TA daemon address |
| API Token | *(empty)* | Bearer token if your daemon has auth enabled |
| Poll Interval | `15` | Seconds between Goals/Drafts panel refreshes |

#### Publishing

The plugin is built and published by `.github/workflows/jetbrains-plugin.yml`. Push a tag `jetbrains-v<version>` (e.g., `jetbrains-v0.16.1`) to trigger signing and Marketplace upload. Requires the `JETBRAINS_MARKETPLACE_TOKEN`, `JETBRAINS_CERTIFICATE_CHAIN`, `JETBRAINS_PRIVATE_KEY`, and `JETBRAINS_PRIVATE_KEY_PASSWORD` secrets.

#### Community IDE integrations

Want to integrate TA with Zed, Emacs, Helix, Eclipse, or another editor? See [`docs/community-ide-plugin.md`](community-ide-plugin.md) for the full REST API reference, SSE event stream documentation, and a working TypeScript example you can adapt to any IDE.

---

### Web Review UI

Review drafts from a browser instead of the terminal. Useful for non-CLI users, team reviews, or when you want a visual overview.

```bash
# Start the daemon
ta daemon start

# Open the dashboard
open http://localhost:7700/ui
```

The dashboard has four tabs:

- **Dashboard** — Active work, ready-to-review drafts, and agent questions at a glance
- **Start a Goal** — Form to start a new goal with title, description, and template selection
- **Review Drafts** — Browse all drafts, see changed files, approve or deny with one click
- **Agent Questions** — Answer pending questions from agents without leaving the browser

When the daemon starts, it logs the web UI URL:

```
Daemon API listening on http://127.0.0.1:7700
Web UI available at http://127.0.0.1:7700/ui
```

To disable the web UI:

```toml
# .ta/daemon.toml
[server]
web_ui = false
```

#### Applying a draft from the browser

Clicking **Apply** on a draft in the **Review Drafts** tab kicks off `ta draft apply --git-commit` as a background job and returns immediately — it does not block the page. The button's status text polls progress every 2 seconds and updates in place:

- While running: `Applying draft… (Ns)`
- On success: `Applied successfully — commit: <sha>`, then the draft list refreshes
- On failure: `Apply failed.` with a **View Log** button that opens the full apply output (stdout + stderr) in a modal

Every apply attempt writes its full output to `.ta/logs/apply-<draft-short-id>-<timestamp>.log` regardless of outcome, so you can always inspect a past run even after the browser tab is closed. Logs older than 30 days are pruned automatically on daemon startup.

### Daemon Lifecycle Management

The `ta daemon` subcommand provides first-class control over the TA daemon process. You can start, stop, restart, inspect, and tail logs without needing wrapper scripts or the `ta-daemon` binary directly.

#### Starting the daemon

```bash
# Start in the background (default)
ta daemon start

# Start on a custom port
ta daemon start --port 9900

# Start in the foreground (for debugging or containers)
ta daemon start --foreground
```

The daemon writes its PID to `.ta/daemon.pid` and logs to `.ta/daemon.log`. On success, the command prints the PID, port, and log path.

**Ports, in one rule:** `--port N` sets the daemon API port and overrides `[server] port` in `.ta/daemon.toml`. The web dashboard is served by that same listener at `/ui`, so one daemon uses one port. The only way to get a second listener is the legacy `ta-daemon --web-port M` flag, and the daemon refuses to start, with an error naming both settings, if M equals the API port.

`.ta/daemon.pid` records the port the daemon actually bound (lines `pid=`, `bind=host:port`, `port=`, `log=`). The CLI and the agent whiteboard tools read it to find this project's daemon. If the file exists but has no usable port, or `.ta/daemon.toml` is unreadable, the whiteboard tools refuse to guess a port (the default could belong to a different project's daemon) and tell you to run `ta daemon restart`. Before sending a session token they also ask the daemon which project it serves and refuse if it is not this one.

#### Finding a project's daemon: `.ta/daemon.json`

Once the daemon has bound its port it writes `<project>/.ta/daemon.json`. This is the one place a project's daemon address is recorded; the CLI, the MCP tools, TA Studio and any script or poller should read it and never assume a port.

```json
{
  "schema": 1,
  "host": "127.0.0.1",
  "port": 7712,
  "bind": "127.0.0.1:7712",
  "pid": 41873,
  "project_id": "p_0123456789abcdef0123456789abcdef",
  "project_root": "/Users/me/work/acme",
  "started_at": "2026-10-23T09:14:02Z"
}
```

`host` is what to connect to (a wildcard bind such as `0.0.0.0` is recorded as `127.0.0.1`); `bind` is what the daemon bound. Ignore fields you do not know. The file is written atomically with owner-only permissions and removed on a clean shutdown.

**Resolution order** (first match wins): `--port` / `--url` on the command, a live `.ta/daemon.json`, `.ta/daemon.pid`, `[server]` in `.ta/daemon.toml`, then the project's derived port. `.ta/daemon.pid` is still written, so older plugins keep working.

**A crash leaves the file behind, so do not trust it blindly.** A reader must treat the record as stale, and ignore it, when any of these holds:

- the file is not valid JSON (cut short by a crash);
- `pid` is not a running process (the daemon exited or was killed);
- `project_root` is not the project directory you found the file in (the tree was copied), or `project_id` differs from `.ta/project-id`.

`ta daemon start` and `ta daemon stop` remove a stale record and print why. A record that is live is never removed except by its own daemon. Starting a second daemon for a project whose record is live is refused, naming the pid and URL.

**Verify before you send a credential.** Anything in `.ta/` is writable by an agent running in the project, so a poller or script that sends a token should connect only to a loopback host and check that the daemon that answers is the project it meant to reach, using the identity every response carries.

#### Which hosts the whiteboard tools send a token to

The agent whiteboard tools send a session token to the project's daemon, and the daemon's address comes from files under the project's `.ta/` that anything running in the project can write. So the tools decide where a token may go before they send anything:

- **Loopback is always allowed**: `127.0.0.0/8`, `::1`, and a name that resolves only to loopback addresses (such as `localhost`).
- **Anything else is refused**: a public or LAN address, `0.0.0.0`, and a name that resolves to any non-loopback address (every address is checked, so `127.0.0.1.evil.example` is refused). The tool call fails with the host, the file it came from, and how to opt in. Nothing is sent, not even the identity request.
- **The connection goes to the addresses that were checked.** A name is resolved once, and the client connects to exactly those addresses. It does not follow redirects and does not use an HTTP proxy.

To use a shared daemon that is not on this machine, list its exact `host:port` in your own per-user file, one entry per line (`#` starts a comment, IPv6 in brackets):

```bash
mkdir -p ~/.config/ta/human
echo 'daemon.example.net:7700' >> ~/.config/ta/human/whiteboard-remote-hosts
```

The file lives in the per-user TA state directory (`$TA_USER_STATE_DIR`, default `~/.config/ta/human`), never in a project. A project cannot turn this on: a `whiteboard-remote-hosts` file or a key in `.ta/daemon.toml` or `.ta/daemon.json` has no effect, and a per-user directory that points inside the project is ignored. There is deliberately no environment variable, because a project's MCP configuration can set the environment of the tool process. A host is matched exactly (name and port); a wildcard address is never accepted, even if listed. The connection is plain HTTP, so list a host only on a network you trust.

#### Which project answered: identity on every response and event

Every daemon response names its project, so a client never has to assume that the daemon it reached is the one it meant:

- **Headers, on every response** (JSON, HTML, event streams, errors): `X-TA-Project-Id` (for example `p_0123456789abcdef0123456789abcdef`, from `.ta/project-id`) and `X-TA-Project-Root` (the canonical absolute path, percent-encoded; decode it with any URL decoder).
- **Body:** JSON object responses also gain `project_id` and `project_root`. A field the endpoint already returns is left as it is, nothing is removed or renamed, and clients that ignore unknown fields are unaffected. `project_id` is `null` only when the project has no `.ta/project-id` yet. Arrays and non-JSON bodies carry the headers only.
- **Events:** every event envelope, in `.ta/events/` and on `GET /api/events`, has `project_id` and `project_root`. Events written before the fields existed are filled in when they are read.

What an unauthenticated caller sees: `/health`, `/metrics`, `/health/signals` and the webhook endpoints answer with `project_id` only. `/health` already reports `project_root` in its body, as before. A request the daemon refuses (401/403) carries no identity. Everything else carries both fields.

Check it from a shell:

```bash
PORT=$(jq -r .port .ta/daemon.json)
curl -si "http://127.0.0.1:$PORT/api/status" | grep -i '^x-ta-project'
```

#### Starting the daemon unattended

On macOS the daemon keeps its capability-token root key, its audit-log signing key and the credential vault key in the Keychain. The first time a newly installed or rebuilt `ta-daemon` reads each of those, macOS shows a dialog that needs a person's click. The daemon asks for them all at startup, so the dialog appears when you start it, not in the middle of the first piece of real work.

**Approve it once.** Run `ta daemon start` (or `restart`) where you can see the screen. When the dialog appears, choose **Always Allow**. macOS remembers the choice for the signed `ta-daemon`, so later starts are silent. Installing with `./install_local.sh` signs the binary so the choice survives rebuilds.

While the dialog is open the daemon is already listening and tells you what it is waiting for:

```
$ ta daemon start
Daemon started.
  ...
  Health: starting (listening on http://127.0.0.1:7733)
    - keychain: waiting for keychain approval for audit-log signing key (12s of 60s)
      Next step: Click Always Allow in the macOS Keychain dialog (it may be behind other windows)...
  Check progress with: ta daemon status
```

The daemon log has the matching line (`waiting for keychain approval for ... click Always Allow in the macOS dialog; timeout 60s`) and a second line when startup resumes.

**If nobody clicks.** The wait is limited to one dialog at a time, 60 seconds by default:

```toml
# .ta/daemon.toml
[daemon]
keychain_approval_timeout_secs = 60   # 0 means the default
```

The environment variable `TA_KEYCHAIN_TIMEOUT_SECS` (whole seconds) overrides the file for one process. The same limit applies to every keychain call TA makes, not only the daemon's reads at start: `ta` commands that read, write or delete a keychain item (the credential vault key, the capability-token and audit keys, the `ta login` credential) give up after it as well. A command that gives up does not hang; it exits with an error like this one:

```
the OS keychain did not answer within 60s while reading keychain item trusted-autonomy-vault/credential-vault-age-identity (credential vault encryption key). It is most likely showing an approval dialog nobody can click ... Fix: approve the dialog at the machine's console (choose Always Allow) and run the command again; or stop using the keychain with `ta credentials custody file` (or set TA_NO_KEYCHAIN=1), so nothing prompts. To change how long TA waits, set [daemon] keychain_approval_timeout_secs in .ta/daemon.toml or the TA_KEYCHAIN_TIMEOUT_SECS environment variable (now 60s, default 60s)
```

Once one call has timed out, the other keychain calls in that process fail at once with the same advice, so a command that needs several keys waits once, not once per key. The dialog that is still open keeps waiting; approving it later is harmless.

When the wait runs out at daemon start:

- **Default posture:** the daemon starts *degraded*. It serves requests, but anything that needs the missing key (capability tokens, audit signing, the credential vault) refuses with an error that names the key and says to approve the dialog and run `ta daemon restart`. If you click Always Allow later, the daemon notices, loads the key and goes back to `ok` without a restart.
- **Strict posture** (`TA_POSTURE=strict`, or the word `strict` in the `posture` file in the state directory): the daemon refuses to start and exits with the reason. Start it again where someone can approve the dialog.

To skip the Keychain entirely (a headless machine, a CI box, or a macOS dev build whose binary has no Team ID), set `TA_NO_KEYCHAIN=1` for one process or run `ta credentials custody file` once for your user; keys are then kept in owner-only files in the per-user state directory (`ta show state`). See "Choosing where secrets are kept".

After startup the daemon never reads the Keychain while handling a request. Secrets come from memory loaded at start, so a locked or revoked Keychain cannot freeze the daemon. A secret that was not loaded at start fails with an error telling you to run `ta daemon restart`. If the Keychain holds a key but cannot be read, TA will not create a replacement key over it.

**Reading the status.** `GET /health` and `GET /api/status` (and `ta daemon status`, `ta doctor`) report one of three states, with the existing fields unchanged:

| `status` | Meaning |
|---|---|
| `ok` | Startup finished and nothing is wrong. |
| `starting` | Still loading keychain items. The process is alive; most routes answer `503` with `Retry-After` until it finishes. |
| `degraded` | Running, but a part is unavailable. |

`reasons` lists why, each with a `component` (`keychain` or `whiteboard`), a `reason` and a `next_step`. `ta daemon start`, `status` and `restart` print them. `/api/status` also has a `whiteboard` object (`state` is `disabled`, `connecting`, `connected` or `disconnected`, with the server, attempt and last error). `ta doctor` shows the same reasons as a warning.

**NATS that is not up yet.** When the whiteboard uses NATS and the server is down at start, or goes away later, the daemon keeps retrying instead of giving up. The wait starts at 1 second and doubles after each failure, with random jitter, up to a cap of 60 seconds, so a dead server is tried about once a minute and never hammered. Every attempt is logged with the server, the attempt number and the next delay, and `/health` shows `degraded` with "whiteboard disconnected" until it reconnects. No restart is needed. Tune it in `.ta/workflow.toml`:

```toml
[whiteboard]
connect_retry_initial_secs = 1   # first wait; doubles each failure (0 means 1)
connect_retry_max_secs = 60      # longest wait between attempts (the cap)
```

#### Stopping the daemon

```bash
ta daemon stop
```

Sends a graceful shutdown request via `POST /api/shutdown`, waits up to 5 seconds for the process to exit, and cleans up the PID file. If the HTTP endpoint is unreachable, falls back to sending SIGTERM by PID.

#### Restarting the daemon

```bash
# Graceful restart — waits for active goals and agent sessions to finish first
ta daemon restart

# Restart on a different port
ta daemon restart --port 8800

# Force restart — SIGKILL the daemon immediately without waiting for drain
ta daemon restart --force
```

By default, `ta daemon restart` performs a **graceful drain** before restarting:

1. Checks the daemon's `/api/drain/status` endpoint every 2 seconds.
2. Prints progress (`draining — N goals, M sessions active`) while work is in flight.
3. Restarts once `status == "clean"` (no running goals, wake-on-demand launches or draft apply), or immediately if the daemon stops responding.

Use `--force` only when the daemon is unresponsive or you need to restart urgently — it bypasses the drain and sends SIGKILL. Active goal runs will be interrupted.

#### Checking status

```bash
ta daemon status
```

Shows whether the daemon is running, its PID, port, version, project root, uptime, active goal runs (with title, state, and running duration), active agent sessions, and pending draft count. If the daemon is not running, it suggests `ta daemon start`.

#### Tailing logs

```bash
# Show the last 50 lines (default)
ta daemon log

# Show the last 200 lines
ta daemon log 200

# Follow in real time (like tail -f)
ta daemon log --follow
```

#### Auto-start

Commands that need the daemon (`ta shell`, `ta run`, `ta dev`) automatically start it if it's not running. You don't need to run `ta daemon start` manually in normal workflows — it's there for explicit lifecycle control, debugging, and headless/server deployments.

#### Updating a running daemon after you install a newer build

`ta daemon check-build` tells you whether the running daemon is on the installed build, and what to do if not:

```bash
ta daemon check-build             # report only
ta daemon check-build --restart   # also restart a stale daemon (drain-aware, same as `ta daemon restart`)
./install_local.sh --restart-daemon   # install, then do the same check and restart
```

For a stale daemon it prints either `daemon is still <old>; run `ta daemon restart` (macOS may prompt for Keychain access once)` or, when `auto_update = "when_idle"`, that it will restart on its own when idle within the update-check interval. `install_local.sh` runs the report after every install, so you always see the exact next command. It never restarts the daemon unless you pass `--restart-daemon`.

When you install a newer `ta-daemon` (for example with `./install_local.sh`), the running daemon keeps the old build until it restarts. Every 5 minutes it compares its own build hash with `ta-daemon --version` from the installed copy next to it, and what happens next is controlled by one setting in `.ta/daemon.toml`:

```toml
[daemon]
auto_update = "ask"                # "when_idle" | "ask" | "never"
update_check_interval_secs = 300   # how often to check (default 300)
```

| Value | What the daemon does |
|-------|----------------------|
| `"ask"` (default) | Never restarts by itself. It reports the pending update in `ta status`, `ta daemon status` and the status API, and logs it. You apply it with `ta daemon restart` or by answering yes at the `ta shell` / `ta dev` "Restart daemon with the new version? [Y/n]" prompt. The daemon never waits for an answer. |
| `"when_idle"` | Restarts onto the new build as soon as nothing is running: no running goals, no recently used agent sessions, no in-flight wake-on-demand launches, no draft apply in progress (`.ta/apply.lock`). It never interrupts a running goal. |
| `"never"` | No self-check. The CLI prompt still works when you use `ta shell` or `ta dev`. |

Why `"ask"` is the default: a restart drops connected MCP clients and shell sessions and can re-trigger macOS Keychain prompts, so a daemon that restarts itself should be something you turn on deliberately. `"ask"` keeps the behaviour you already have and still tells you when an update is waiting. Switch to `"when_idle"` on machines where you rebuild often and want no manual restart.

While a newer build is installed but work is running, `ta status` shows, for example:

```
│  Daemon update: update pending, waiting for 2 running goals: running 0.17.11-alpha.26 (aaa1111), installed 0.17.11-alpha.27 (bbb2222). It will restart on its own as soon as the daemon is idle; nothing is interrupted. ...
```

The automatic restart is the same drain-aware `ta daemon restart` you can run by hand (never `--force`). On macOS it re-signs `ta-daemon` only with your named local identity (`TA_CODESIGN_IDENTITY`, default "Trusted Autonomy Local Dev") and the stable identifier; it never signs ad hoc and never creates a Keychain identity. If that identity is absent it leaves the binary untouched and says so in `.ta/daemon.log`.

Restart-loop guard: if the daemon is still running a different build than the installed one after a restart (or the new binary fails to start), it backs off (5 minutes, then 10) and stops after 3 attempts, logging the builds involved and what to do. Attempts are remembered in `.ta/daemon-update.json`; delete that file to re-arm, or fix the install and run `ta daemon restart`. If the new binary crashes on start, the daemon stays down until the next `ta` command that needs it starts it (or you run `ta daemon start`); check `.ta/daemon.log`.

On Windows a running executable cannot be replaced safely, so `auto_update = "when_idle"` behaves as `"ask"` there: updates are reported, and you apply them with `ta daemon restart`. The daemon logs this once at startup. `ta daemon restart --force` is unchanged on every platform.

Note: builds from a dirty working tree report `<hash>-dirty` regardless of content, so two different dirty builds of the same commit look identical and are not detected as an update.

#### Contract for supervised daemons (the VT poller)

Other long-running programs that ship with TA, such as the VT poller daemon, update themselves with the same library, `ta-lifecycle` (a small crate: std plus serde, no HTTP, no dependency on `ta-cli` or `ta-daemon`; depend on it by git revision). The contract:

1. **Compare.** On a timer, read the installed binary's identity with `read_installed_identity` (runs `<bin> --version`) and compare it to the running build with `compare_builds`. Same build: do nothing. A binary must print `<name> <semver> (<build hash>)` on `--version` so the hash can be compared; without a hash only the semver is compared.
2. **Wait for idle, using your own in-flight records.** Count the work you have started and not finished (`InflightCounter`, or any structure that can produce a `DrainSnapshot`). Never cut work short; keep working and report `update pending, waiting for N <what>`.
3. **Exit or re-exec.** When idle, exit with `EXIT_FOR_SUPERVISOR_RESTART` (75) so the supervisor (launchd, systemd, a service wrapper) starts the new binary, or call `reexec_current_exe()` on Unix. Configure the supervisor to restart on any exit.
4. **Guard against loops.** Record each attempt with `RestartGuard` before exiting and consult it before the next one. It backs off and gives up after 3 attempts for the same installed build.
5. **Respect the same setting.** Honour `auto_update = "when_idle" | "ask" | "never"` with `AutoUpdateMode`; `ask` only reports.
6. **Signing.** If you re-sign on macOS, use `ensure_stable_codesign` (named identity only, stable identifier, never ad hoc).

`run_update_check` implements steps 1, 2 and 4 in one call over an `UpdateEnv` you implement (running build, installed build, idle snapshot, clock, restart); the daemon uses exactly that. A runnable example of the contract:

```bash
cargo run -p ta-lifecycle --example poller_contract
```

and the same flow as a doc-tested snippet:

```rust
use ta_lifecycle::{compare_builds, BuildIdentity, DrainSnapshot, InflightCounter};

let running = BuildIdentity::new("2.4.0", Some("aaa1111"));
let installed = BuildIdentity::parse_version_output("ta-poller 2.4.0 (bbb2222)").unwrap();

let inflight = InflightCounter::new();
let working = inflight.begin();                       // one message in flight
assert!(compare_builds(&running, &installed).is_stale());
assert!(!DrainSnapshot::from_inflight(inflight.count()).is_idle());

drop(working);                                        // work finished
assert!(DrainSnapshot::from_inflight(inflight.count()).is_idle());
// now: std::process::exit(ta_lifecycle::EXIT_FOR_SUPERVISOR_RESTART);
```

### Daemon Watchdog & Process Liveness

The daemon includes a background watchdog that monitors goal process health. It detects zombie goals (agent process exited but goal still shows "running"), stale questions (awaiting input for too long), and reports findings via the event system.

#### How it works

The watchdog runs every 30 seconds and checks:
- **Running goals**: Verifies the agent PID is still alive. If the process has exited and enough time has passed (configurable delay to avoid false positives), the goal transitions to `failed` automatically.
- **Stale questions**: Goals in `awaiting_input` state for longer than the threshold (default: 1 hour) emit a `question.stale` event as a reminder.

When issues are found, a `health.check` event is emitted via the SSE stream. No events are emitted when everything is healthy.

#### Configuration

Add to `.ta/daemon.toml`:

```toml
[operations]
watchdog_interval_secs = 30        # check cycle (default: 30, 0 to disable)
zombie_transition_delay_secs = 60  # wait before transitioning dead process (default: 60)
stale_question_threshold_secs = 3600  # re-notify after this (default: 1h)
post_agent_grace_secs = 1800       # keep a goal whose agent exited while `ta run` is alive (default: 30m)
```

#### Goals in post-agent review

When the agent exits, the `ta run` process that launched it keeps working: it runs the verification gates, the supervisor review and the draft build. The watchdog does not fail a goal in that window. While the owning `ta run` process is alive, a goal whose agent has exited is left alone for `post_agent_grace_secs`. `ta goal inspect <id>` shows the owner and the phase:

```
Process:
  PID:    43257 (dead)
  Owner:  43101 (alive), the `ta run` that launched the agent
  Phase:  reviewing (agent has exited; `ta run` is finishing the goal)
```

If the goal is failed anyway, the failure reason says which condition applied: the agent and its `ta run` are both gone, no owner was recorded, or the owner is alive but the grace period was exceeded. In every case the reason ends with the `ta goal recover` command to run. Raise `post_agent_grace_secs` if your review or draft build legitimately takes longer than 30 minutes.

#### Goal health in CLI output

`ta goal list` includes a HEALTH column showing the agent process state:

```
TAG                    TITLE                  STATE        HEALTH     DRAFT      VCS
------------------------------------------------------------------------------------------
shell-routing-01       Shell agent routing    running      alive      —          —
fix-auth-03            Fix OAuth token        running      dead       —          —
v0.11.2.2-01           Agent output schema    applied      —          approved   merged
```

- `alive` — agent PID is running
- `dead` — agent PID has exited (watchdog will auto-transition to failed)
- `unknown` — no PID stored (legacy goal or spawn failure)
- `—` — terminal state (no active process)

#### Process health in the API

The `/api/status` endpoint includes `process_health` and `agent_pid` fields in the `active_agents` array:

```json
{
  "active_agents": [
    {
      "goal_id": "abc123...",
      "tag": "fix-auth-01",
      "state": "running",
      "process_health": "alive",
      "agent_pid": 45678
    }
  ]
}
```

### CLI Startup Profiling

If `ta` commands feel slow (especially on Windows), use `--startup-profile` to print wall-clock timing for each startup phase:

```bash
ta --startup-profile version
# [startup-profile] arg parse:          0.3ms
# [startup-profile] project root:       0.8ms  (+0.5ms)
# [startup-profile] config load:        1.2ms  (+0.4ms)
# [startup-profile] health check:       2.1ms  (+0.9ms)
# [startup-profile] command dispatch:   2.2ms  (+0.1ms)
# [startup-profile] ---
# [startup-profile] total to dispatch:  2.2ms
```

The flag is global — works with any command. Typical bottlenecks on slow systems: config file I/O, daemon socket connect, PATH scan (`which` on Windows).

### Daemon Debugging

For diagnosing issues with agent output, request routing, or subprocess lifecycle, run the daemon in the foreground with debug logging:

```bash
ta daemon stop
RUST_LOG=ta_daemon=debug ta daemon start --foreground
```

This shows detailed logs including:
- Subprocess spawn details (binary, args, working directory, PID)
- Each stderr line from the agent process
- Stdout line counts when the agent finishes
- Elapsed time and exit codes for every agent invocation
- Broadcast channel subscriber counts (helps diagnose missed output)

Log levels: `info` (default), `debug` (verbose subprocess details), `trace` (everything).

You can also target specific modules:

```bash
# Only debug agent subprocess lifecycle
RUST_LOG=ta_daemon::api::agent=debug ta daemon start --foreground

# Debug everything including HTTP routing
RUST_LOG=ta_daemon=debug,tower_http=debug ta daemon start --foreground
```

### Daemon API

The TA daemon exposes a full HTTP API that any interface (terminal, web, Discord, Slack, email) can connect to for commands, agent conversations, and event streams.

#### Configuration

The API listens on `127.0.0.1` on a per-project port in 7700 to 7799 unless you set one (see "Running Several Projects"). The examples below use 7700. Configure via `.ta/daemon.toml`:

```toml
[server]
bind = "127.0.0.1"
port = 7700
cors_origins = ["*"]
# socket_path = ".ta/daemon.sock"   # Optional Unix domain socket path

# TLS for the HTTP API (no-op stub; activated by a transport plugin):
# tls_cert_path = "certs/server.pem"
# tls_key_path = "certs/server.key"
```

#### Graceful Shutdown and PID File

The daemon handles SIGINT (Ctrl-C) and SIGTERM for graceful shutdown on Unix, and Ctrl-C on Windows. In-flight requests complete before the server stops.

A PID file is written to `.ta/daemon.pid` on startup with the process ID, port, and log path. It is automatically cleaned up on shutdown.

#### Endpoints

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/health` | Daemon liveness check (no auth required) |
| `GET` | `/metrics` | Prometheus scrape endpoint (requires metrics plugin) |
| `POST` | `/api/cmd` | Execute a `ta` CLI command |
| `GET` | `/api/status` | Project dashboard (JSON) |
| `GET` | `/api/events` | SSE event stream |
| `POST` | `/api/input` | Unified input with routing |
| `GET` | `/api/routes` | Route table (for tab completion) |
| `POST` | `/api/agent/start` | Start an agent session |
| `POST` | `/api/agent/ask` | Send a prompt to an agent |
| `GET` | `/api/agent/sessions` | List agent sessions |
| `DELETE` | `/api/agent/:id` | Stop an agent session |

Plus the existing draft and memory endpoints (`/api/drafts/*`, `/api/memory/*`) and multi-project endpoints (`/api/projects/*`, `/api/office/*` — see [Multi-Project Office](#multi-project-office)).

#### Health Check

`GET /health` returns 200 OK with a JSON body when the daemon is running. No authentication is required. Use this for load balancer checks, systemd readiness probes, and CI scripts:

```bash
curl http://127.0.0.1:7700/health
# {"status":"ok","version":"0.14.4-alpha","timestamp":"...","plugins":[]}
```

The `plugins` array lists any extension plugins currently registered (see [Daemon Extension Plugins](#daemon-extension-plugins) below).

#### Command Execution

```bash
curl -X POST http://127.0.0.1:7700/api/cmd \
  -H "Content-Type: application/json" \
  -d '{"command": "ta draft list"}'
```

Response:
```json
{"exit_code": 0, "stdout": "...", "stderr": ""}
```

Commands are validated against an allowlist in `.ta/daemon.toml`. Write commands (approve, deny, apply) require write scope.

#### Event Stream

Subscribe to real-time events via Server-Sent Events:

```bash
# Stream all events
curl -N http://127.0.0.1:7700/api/events

# Replay from a cursor
curl -N "http://127.0.0.1:7700/api/events?since=2024-01-01T00:00:00Z"

# Filter by event type
curl -N "http://127.0.0.1:7700/api/events?types=draft_built,goal_completed"
```

#### Unified Input

The `/api/input` endpoint routes text through the routing table (`.ta/shell.toml`). Input matching a route prefix runs as a command; everything else goes to the agent:

```bash
# This gets routed to /api/cmd (matches "ta " prefix)
curl -X POST http://127.0.0.1:7700/api/input \
  -H "Content-Type: application/json" \
  -d '{"text": "ta draft list"}'

# This gets routed to the agent (no prefix match)
curl -X POST http://127.0.0.1:7700/api/input \
  -H "Content-Type: application/json" \
  -d '{"text": "What should we work on next?", "session_id": "sess-abc123"}'
```

Shortcuts expand automatically: `"approve abc123"` becomes `"ta draft approve abc123"`.

#### Authentication

For remote access, enable token authentication:

```toml
# .ta/daemon.toml
[auth]
require_token = true
local_bypass = true   # 127.0.0.1 connections skip auth
```

Mint a token with `ta token create --kind daemon --scope read|write|relay --label <name>`. Tokens are stored (as digests) in `daemon-tokens.json` in the per-user state directory; `ta show state` prints the path. Pass the token via the `Authorization` header:

```bash
curl -H "Authorization: Bearer ta_..." http://your-server:7700/api/status
```

Token scopes: `read` (status, list, events), `write` (approve, deny, agent), `admin` (config, tokens).

#### Daemon Extension Plugins

TA's daemon exposes five extension points that can be replaced by external plugins. Each slot has a local default; set the plugin name or path in `daemon.toml` to activate the plugin.

```toml
[plugins]
# transport = "ta-transport-websocket"   # Custom MCP network transport
# auth = "ta-auth-oidc"                  # OIDC/SAML authentication
# workspace = "ta-workspace-s3"          # Remote staging workspace storage
# review_queue = "ta-review-jira"        # External draft review routing
# audit_storage = "ta-audit-splunk"      # SIEM / cloud audit log sink
```

| Extension point | Default | What it controls |
|---|---|---|
| `transport` | Built-in stdio/unix/tcp | Network transport for MCP connections |
| `auth` | No-op (local single-user) | HTTP API request authentication |
| `workspace` | Local `.ta/staging/` | Staging workspace storage |
| `review_queue` | Local `.ta/review_queue/` | Draft routing and multi-user review |
| `audit_storage` | Local `.ta/audit.jsonl` | Audit record persistence |

Plugin binaries are resolved in order: absolute path → `.ta/plugins/<slot>/<name>` → `~/.config/ta/plugins/<slot>/<name>` → `$PATH`. The active plugin list appears in `GET /health`.

#### Sandbox Configuration

Enable command validation for the orchestrator process:

```toml
# .ta/daemon.toml
[sandbox]
enabled = true
config_path = ".ta/sandbox.toml"   # Optional — uses built-in defaults if omitted
```

When enabled, the daemon loads the sandbox config and validates commands against the allowlist before execution. See the `ta-sandbox` crate for the sandbox configuration format.

**This is a different mechanism from [Agent Sandboxing (`[sandbox]`)](#agent-sandboxing-sandbox) above, and the two shouldn't be conflated.** The `ta-sandbox` crate enforces a command-name allowlist, a working-directory convention, and pattern-matched argument/network-target checks — application-level policy, not an OS-enforced boundary (no seccomp/Landlock/namespaces). It's what backs this orchestrator command validation and the DB proxy's connection-target checks (`NetworkPolicy::for_db_proxy`). An allowed command that itself has a plugin or config-execution surface (a linter's plugin loader, a test runner's setup hook, a build script) has no OS-level barrier stopping it from writing outside the intended directory or reaching a network target the policy meant to deny — the allowlist stops an agent from running something disallowed directly, not what an allowed "trusted" tool can be made to do internally. For genuine OS-level process isolation, use `[sandbox]` above (`sandbox-exec`/`bwrap`/AppContainer), which this command-validation layer doesn't provide and isn't a substitute for.

#### Input Routing

Customize how input is routed in `.ta/shell.toml`:

```toml
[[routes]]
prefix = "ta "
command = "ta"
strip_prefix = true

[[routes]]
prefix = "!"           # Shell escape
command = "sh"
args = ["-c"]
strip_prefix = true

[[shortcuts]]
match = "approve"
expand = "ta draft approve"
```

### Multi-Project Office

Manage multiple projects with a single daemon using `office.yaml`.

#### Office Configuration

Create an `office.yaml` at your workspace root:

```yaml
office:
  name: "My Dev Office"
  daemon:
    http_port: 3140

projects:
  inventory-service:
    path: ~/dev/inventory-service
    plan: PLAN.md
    default_branch: main
  customer-portal:
    path: ~/dev/customer-portal

channels:
  discord:
    token_env: TA_DISCORD_TOKEN
    routes:
      "#backend-reviews":
        project: inventory-service
        type: review
      "#frontend-reviews":
        project: customer-portal
        type: review
      "#office-status":
        type: notify
        projects: all
  email:
    routes:
      "backend@acme.dev":
        project: inventory-service
        type: review
```

#### Starting the Office

```bash
# Start in background
ta office start --config office.yaml

# Start in foreground (for development)
ta office start --config office.yaml --foreground

# Or pass via environment variable
TA_OFFICE_CONFIG=office.yaml ta-daemon --api
```

#### Office Commands

```bash
ta office status                    # Overview of all projects
ta office status inventory-service  # Detail for one project
ta office project list              # List managed projects
ta office project add my-proj ~/dev/my-proj  # Add at runtime
ta office project remove my-proj    # Remove at runtime
ta office reload                    # Reload config without restart
ta office stop                      # Graceful shutdown
```

#### Message Routing

In multi-project mode, messages route to projects using this precedence:

1. **Channel route** — configured in `office.yaml` (`#backend-reviews` → `inventory-service`)
2. **Thread context** — replies in a goal thread stay with the same project
3. **Explicit prefix** — `@ta inventory-service plan list`
4. **User default** — user's `default_project` setting
5. **Ambiguous** — daemon asks the user to clarify

In single-project mode (no `office.yaml`), routing always resolves to the sole project.

#### Per-Project Overrides

Each project can have a `.ta/office-override.yaml` that overrides office-level settings:

```yaml
security_level: strict
default_agent: codex
max_sessions: 5
tags:
  - backend
  - critical
```

#### API Endpoints

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/api/projects` | List all managed projects |
| `GET` | `/api/projects/:name` | Project detail |
| `POST` | `/api/projects` | Add a project at runtime |
| `DELETE` | `/api/projects/:name` | Remove a project |
| `POST` | `/api/office/reload` | Reload office config |

Existing endpoints accept an optional `?project=<name>` query parameter to scope operations to a specific project.

#### Department → workflow mapping

Map team departments to their default workflow in `office.yaml`. Goals routed to a department automatically use that workflow unless `--workflow` is explicitly passed.

```yaml
departments:
  engineering:
    default_workflow: swarm
    description: "Backend platform team"
    projects:
      - inventory-service

  marketing:
    default_workflow: serial-phases
    description: "Content and growth"

  design:
    default_workflow: single-agent
    description: "UX and visual design"
```

Supported workflow values: `single-agent` (default), `serial-phases`, `swarm`, `approval-chain`.

When a channel message or API call routes to a department and no explicit `--workflow` is given, the department's `default_workflow` is used. If the department has no `default_workflow` set, it falls back to `single-agent`.

#### Config Hot-Reload

The daemon watches `.ta/daemon.toml` and `.ta/office.yaml` for changes and reloads configuration automatically without requiring a restart. When you edit either file, the daemon detects the change and applies the new settings to subsequent requests. Active connections are unaffected.

#### Thread Context Tracking

When a goal is started from an external channel (Discord, Slack, email), TA records the channel-specific thread identifier on the goal. Subsequent messages in the same thread automatically resolve to the correct project without requiring an `@ta <project>` prefix. This works across channels — a goal started via Discord will track the Discord thread ID, while an email-initiated goal tracks the Message-ID.

Pass `thread_id` and `project_name` when starting goals via MCP to enable thread context tracking:

```json
{
  "title": "Fix auth bug",
  "objective": "...",
  "thread_id": "discord:123456789",
  "project_name": "inventory-service"
}
```

#### Goal Chaining

Goals can reference prior goals whose output feeds into their context. Pass `context_from` (a list of goal UUIDs) when starting a goal to inject summaries of those prior goals into the new goal's context:

```json
{
  "title": "Review changes from prior goal",
  "objective": "...",
  "context_from": ["abc-123", "def-456"]
}
```

The gateway will look up each referenced goal and include its title, objective, and state in the chained context summary.

### Interactive Shell

The interactive shell (`ta shell`) opens a web-based terminal UI in your browser. It connects to the TA daemon for command execution, agent Q&A, and live event streaming.

#### Prerequisites

The shell connects to a running TA daemon. `ta shell` auto-starts the daemon if needed:

```bash
ta shell                                  # Opens web shell (auto-starts daemon)
ta shell --url http://127.0.0.1:8080      # Connect to a specific daemon URL
```

Or manage the daemon explicitly:

```bash
ta daemon start                           # Start in background
ta daemon start --foreground              # Start in foreground (for debugging)
ta daemon status                          # Check if running
```

#### Web Shell (default)

`ta shell` opens a responsive web UI at `http://127.0.0.1:7700/shell`. The web shell completely separates input from output — your typing is never blocked by agent streaming.

Features:
- **Timestamps** on every output line (HH:MM:SS)
- **Pending request counter** in the status bar
- **Agent framework** shown in status bar (e.g., "claude-code")
- **Conversation chaining** — follow-up questions retain context via `--continue`
- **Multiple concurrent SSE streams** for parallel goal output
- **Ctrl+L** to clear, Up/Down for command history
- **Auto-scroll** that pauses when you scroll up and resumes when you scroll back to the bottom
- **Animated working indicator** — background commands show a live spinner (`Agent is working ⠿ (120s elapsed)`) updated on each heartbeat. Heartbeat lines are removed from the output stream so they don't flood the view.
- **No-heartbeat alert** — if no heartbeat arrives within the configured window (default 30 s), the indicator turns red: `Agent is working ⚠ (150s elapsed — no heartbeat)`. Clears automatically when the next heartbeat arrives.
- **Auto-tail on background commands** — when any command runs in the background, the shell immediately starts tailing its output. No manual `:tail` needed.
- **Process completion states** — when a background process exits, the working indicator is replaced by a terminal status: `✓ completed`, `✗ failed (exit N)`, or `⊘ canceled`.
- **Multi-agent tag prefix** — when two or more agents are streaming concurrently, each output line is prefixed with `[short-id]` so you can tell which output belongs to which goal. Single-agent sessions are untagged.
- **Auth failure prompt** — if an agent receives a 401 / invalid API key response, the shell shows `Agent auth failed — type 'r' to retry or 'a' to abort.` and the prompt changes to `auth-fail> [r]etry [a]bort:`.
- **Clean agent exit** — when an agent finishes, the heartbeat `[Agent is working]` line is replaced with `[agent exited <id>]` in gray. No lingering indicators.

#### Sending messages to running agents

While an agent is running in the background you can send it messages without switching modes:

```
# Route a message to the sole running agent
> how far along are you?

# Route to a specific agent by goal tag (first 8 chars of the goal ID)
>abc12345 please prioritise the auth module
```

The shell prompt temporarily changes to `[→abc12345] >` after a `>tag` dispatch, indicating the current routing target. Any non-`>` command clears the target.

Configure the input cursor in `.ta/daemon.toml`:

```toml
[shell.ui]
cursor_color = "#ffffff"     # CSS color for the input cursor (default: white)
cursor_style = "block"       # block | bar | underline (default: block)
no_heartbeat_alert_secs = 30 # How long before the no-heartbeat alert fires
```

#### Terminal Shell (opt-in)

The terminal TUI shell is available for users who prefer a terminal-native experience:

```bash
ta shell --tui                            # Full TUI shell
ta shell --classic                        # Line-mode REPL (implies --tui)
ta shell --attach sess-abc123             # Attach to agent session (implies --tui)
TA_SHELL_TUI=1 ta shell                   # Via environment variable
```

#### Daemon Version Guard

When `ta shell` or `ta dev` connects to the daemon, it checks whether the daemon version matches the CLI version. After an upgrade (e.g., `./install_local.sh`), the old daemon process may still be running with the previous version. The version guard detects this and auto-restarts the daemon.

To skip the version check (useful in CI or scripts):

```bash
ta --no-version-check shell
ta --no-version-check dev
```

#### QA Agent Auto-Start

The daemon automatically starts a QA agent session on boot (configurable in `.ta/daemon.toml`). This means the first question you type in the shell gets an immediate response — no cold-start delay.

The agent retains conversation context across requests. Each follow-up question builds on the previous context, so you can have a natural multi-turn conversation.

Configure in `.ta/daemon.toml`:

```toml
[shell.qa_agent]
auto_start = true          # Start agent on daemon boot (default: true)
agent = "claude-code"      # Which agent binary to use
idle_timeout_secs = 300    # Kill after N seconds idle (default: 5 min)
max_restarts = 3           # Max crash restarts before giving up
inject_memory = true       # Inject project memory context
```

Set `auto_start = false` to disable automatic agent spawning. The agent will start on the first question instead.

#### Starting the shell

```bash
# Web shell (default) — opens browser
ta shell

# Connect to a custom daemon URL
ta shell --url http://my-server:7700

# Terminal TUI shell
ta shell --tui

# Attach to an existing agent session (terminal only)
ta shell --tui --attach sess-abc123

# Classic line-mode shell (rustyline REPL)
ta shell --classic
```

The TUI shell provides a three-zone layout:

```
┌─────────────────────────────────────────────────────────┐
│  [scrolling output]                                     │
│  goal started: "Implement v0.9.8.1" (claude-code)       │
│  draft built: 15 files (abc123)                         │
│  $ ta goal list                                         │
│  ID       Title                    State    Agent       │
│  ca306e4d Implement v0.9.8.1       running  claude-code │
├─────────────────────────────────────────────────────────┤
│ ta> ta draft list                                       │
├─────────────────────────────────────────────────────────┤
│ TrustedAutonomy v0.9.8 │ 1 agent │ 0 drafts │ ◉ daemon│
└─────────────────────────────────────────────────────────┘
```

- **Output pane** (top): Command responses, SSE event notifications, and live agent output. Events are rendered in dimmed styling; agent stdout appears in white, stderr in yellow. Auto-scrolls to bottom when at the end; holds position when scrolled up. Retained as a scrollable buffer (configurable limit, default 50,000 lines, minimum 10,000). Use Shift+Up/Down for line-by-line scroll, PgUp/PgDn for 10-line jumps, Shift+Home/End or Cmd+Up/Down (macOS) to jump to top/bottom. A visual scrollbar appears in the right margin when the buffer exceeds the visible area — click or drag it to jump to a position. When you scroll back to the bottom, auto-follow resumes automatically.
- **Input area** (middle): Text input with cursor movement, command history (up/down), and tab-completion.
- **Status bar** (bottom): Project name, version, agent count, draft count, daemon connection indicator (green/red dot), scroll position ("line N of M" when scrolled up), "new output" badge with count when new content arrives while scrolled up, tailing indicator (green badge when streaming agent output), stdin prompt indicator (magenta badge when an agent is waiting for input), and workflow stage indicator.

#### Using the shell

Input is routed through the daemon's routing table. Recognized prefixes run as commands; everything else goes to the agent (if a session is attached):

```
ta> ta draft list                     # Runs: ta draft list
ta> run Fix the auth bug              # Shortcut for: ta run "Fix the auth bug"
ta> vcs status                        # Runs: git status (or configured VCS)
ta> git log --oneline -5              # Alias for vcs — runs git
ta> !ls -la                           # Shell escape: sh -c "ls -la"
ta> !echo $PWD                        # Shell escape: run any shell command
ta> approve abc123                    # Shortcut: ta draft approve abc123
ta> status                            # Shortcut: ta status
ta> What should we work on next?      # Sent to agent session
```

Built-in shell commands:

| Command | Description |
|---------|-------------|
| `help` / `?` | Show shell help, keybinding reference, and CLI command summary |
| `run <title>` | Start a new agent goal — shortcut for `ta run <title>` |
| `vcs <cmd>` | Run VCS commands (e.g., `vcs status`, `vcs log`). `git <cmd>` is an alias. |
| `!<cmd>` | Shell escape — run any shell command (e.g., `!ls -la`, `!echo $PWD`) |
| `:tail [id] [--lines N]` | Attach to goal output stream (read-only, `--lines` overrides backfill count) |
| `:attach [id]` | Bidirectional attach — stream output AND relay typed input to the agent's stdin |
| `:detach` | Exit attach mode (also exits on Ctrl-D) |
| `:follow-up [filter]` | List follow-up candidates (failed goals, denied drafts); filter by keyword |
| `:status` | Refresh the status bar |
| `/parallel [tag]` | Spawn an independent agent conversation; optional custom tag |
| `/switch <tag>` | Switch the active parallel session |
| `/close <tag>` | Close a named parallel session |
| `/sessions` | List all active parallel sessions |
| `@<tag> <prompt>` | Send a prompt directly to a named parallel session |
| `clear` / `Ctrl-L` | Clear the output pane |
| `Shift+Up` / `Shift+Down` | Scroll output 1 line |
| `PgUp` / `PgDn` | Scroll output one full page (with 4-line overlap) |
| Mouse wheel / touchpad scroll | Scroll output 3 lines per tick |
| Scrollbar click / drag | Jump to or drag the scroll position (right margin) |
| Click-drag | Select text for copy (native selection always works) |
| `Shift+Home` / `Shift+End` | Scroll to top/bottom of output |
| `Cmd+Up` / `Cmd+Down` | Scroll to top/bottom of output (macOS) |
| `Tab` | Auto-complete commands |
| `Ctrl-W` | Toggle split-pane mode (agent output on the right) |
| `Ctrl-A` / `Ctrl-E` | Jump to start/end of input |
| `Ctrl-U` / `Ctrl-K` | Clear input before/after cursor |
| `Ctrl-C` | Detach from tail or cancel pending question; exit if idle |

#### Live Agent Output

When a goal starts, the shell automatically streams the agent's stdout/stderr into the output pane. Agent output appears in real-time alongside TA events — no need to switch terminals or manually `:tail`.

- **Auto-tail**: When a goal starts (detected via SSE `goal_started` event), the shell subscribes to `GET /api/goals/:id/output` and interleaves agent output with TA events. Stdout lines appear in white, stderr in yellow.
- **Manual tail**: Use `:tail` to attach to a specific goal's output, or `:tail <id>` to target a specific goal when multiple are running. Use `--lines N` to override the backfill count.
- **Bidirectional attach**: Use `:attach [id]` to both stream output and relay your input to the agent's stdin. Useful when an agent pauses for input mid-run. The prompt changes to `[attach:<id>] >` and the status bar shows a cyan badge. Press Ctrl-D or type `:detach` to exit attach mode.
- **Draft-ready notification**: When a draft finishes building, a green notification appears: `[draft ready] "title" (display-id) — run: draft view <id>`.
- **Tailing indicator**: The status bar shows a green badge while streaming agent output.
- **Split pane**: Press `Ctrl-W` to toggle a side-by-side view with agent output in the right pane. Agent output is rendered with markdown styling — bold, inline code, headers, and fenced code blocks are syntax-highlighted.
- **Agent model**: The status bar shows the detected LLM model name (e.g., "Claude Opus 4") when streaming agent output.
- **Heartbeat coalescing**: During long-running operations, heartbeat lines (`[heartbeat] still running... Ns elapsed`) update in-place instead of flooding the output. When real output arrives, the heartbeat line is pushed down naturally.
- **Text selection**: Both mouse scroll and native text selection work simultaneously. The shell uses selective ANSI mouse escapes (`?1000h` + `?1006h`) that capture scroll wheel events without intercepting click-drag, so you can select and copy text normally while still scrolling with the trackpad/mouse wheel.

#### Goal Lifecycle Notifications

When goals complete or fail, the web shell surfaces clear inline notifications:

- **Goal completed**: Shows `[goal completed] "title" (short-id) — Xm Ys` with elapsed time, followed by a next-step prompt (`run: draft view` or `check "drafts"`).
- **Goal failed**: Shows `[goal failed] (short-id) exit N — <error>` with a suggestion to run `ta goal inspect <id>` for details.

These appear automatically in the output pane — no polling needed.

#### Agent Transparency

While the agent is working, intermediate tool-use output is surfaced as dimmed progress lines in the output pane:

- **Progress lines**: Each stderr line from the agent (file reads, searches, writes) appears in a dimmed `progress` style.
- **Thinking indicator**: A sticky banner below the input shows "Agent is working... (latest: <progress>)" while a response is pending. It updates with the most recent activity.
- **Collapse on completion**: Once the agent's answer arrives, all intermediate progress lines for that request are dimmed/collapsed so the final response is prominent.

#### Parallel Agent Sessions

The web shell supports running multiple independent agent conversations at once:

```
/parallel [tag]        # Spawn a new session; auto-assigns a name like "p1" if no tag given
/parallel research     # Spawn a session named "research"
@research <prompt>     # Send a prompt to the "research" session
/switch research       # Make "research" the active session (plain input goes there)
/sessions              # List all active parallel sessions and their status
/close research        # Close the "research" session
```

The status bar shows active parallel sessions as clickable tags. Clicking a tag switches the active session. Sessions auto-close after an idle timeout (default: 30 minutes). The maximum number of concurrent sessions defaults to 3 — both limits are configurable in `daemon.toml`:

```toml
[agent]
max_parallel_sessions = 3       # Maximum concurrent parallel sessions
parallel_idle_timeout_secs = 1800  # Auto-close idle sessions after 30 min
```

#### Draft IDs

Draft packages now have human-friendly IDs derived from the goal ID. Instead of opaque UUIDs, draft IDs look like `511e0465-01` (first 8 chars of goal ID + sequence number). Follow-up drafts increment the sequence: `511e0465-02`, `511e0465-03`.

The resolver accepts display IDs, UUID prefixes, and goal title matches interchangeably. Legacy drafts without a display_id fall back to the 8-char package ID prefix.

#### Draft Listing

```bash
ta draft list                   # Show active/pending drafts (compact view)
ta draft list --all             # Show all drafts including terminal states
ta draft list --pending         # Show only pending drafts
ta draft list --applied         # Show only applied drafts
ta draft list --goal <id>       # Filter by goal
ta draft list --limit 5         # Show last 5 results
ta draft list --json            # JSON output
```

Default ordering is newest-last (chronological). The compact default view shows only active/pending drafts.

#### Workflow interaction mode

When a workflow stage pauses for human input, the shell switches to `workflow>` prompt mode. The output pane shows the workflow prompt and available options. Normal commands still work during workflow prompts.

Tab completion is available for shortcuts and shell commands. Command history persists across sessions in `~/.ta/shell_history`.

#### Typical workflow

A common session using the shell looks like:

```
ta> status                            # Check project state
ta> plan                              # See plan phases
ta> ta run "Fix auth bug"  # Start a goal
ta> drafts                            # Check for completed drafts
ta> view abc123                       # Review a draft
ta> approve abc123                    # Approve it
ta> ta draft apply abc123             # Apply changes
```

Background events appear inline as goals complete and drafts become ready:

```
ta> status

-- Event: Draft abc123 is ready for review --

ta> view abc123
```

#### Customizing routing

Generate the default routing config:

```bash
ta shell --init
```

This creates `.ta/shell.toml` with the default route prefixes (`ta`, `git`, `!`) and shortcuts (`approve`, `deny`, `view`, etc.).

#### Adding project-specific shortcuts

Edit `.ta/shell.toml` to add shortcuts for commands you use often:

```toml
# Quick access to your test suite
[[shortcuts]]
match = "test"
expand = "!cargo test --workspace"

# Deploy shortcut
[[shortcuts]]
match = "deploy"
expand = "!./scripts/deploy.sh"

# Quick context lookup
[[shortcuts]]
match = "ctx"
expand = "ta context list"
```

#### Adding custom route prefixes

Routes map input prefixes to command executors. Add routes for tools your project uses:

```toml
# Route "npm ..." commands
[[routes]]
prefix = "npm "
command = "npm"
strip_prefix = true

# Route "make ..." commands
[[routes]]
prefix = "make "
command = "make"
strip_prefix = true

# Route "docker ..." commands
[[routes]]
prefix = "docker "
command = "docker"
strip_prefix = true
```

#### Remote shell access

To use `ta shell` from a different machine, configure authentication on the daemon:

```toml
# .ta/daemon.toml
[server]
bind = "0.0.0.0"          # Listen on all interfaces (not just localhost)
port = 7700

[auth]
require_token = true       # Require Bearer token for all requests
local_bypass = false       # No bypass, even for localhost
```

Generate a token and connect:

```bash
# On the server: create a write-scoped token
ta token create --scope write --label "remote-shell"
# Output: ta_abc123...

# On the client: connect with --url
ta shell --url http://my-server:7700
```

The shell does not currently pass tokens (remote auth requires using the daemon API directly or extending the shell config). For now, remote access is best served via the [Web Review UI](#web-review-ui) or the [Daemon API](#daemon-api) directly.

#### Daemon configuration reference

The daemon reads `.ta/daemon.toml` for server, auth, command, and agent settings:

```toml
[server]
bind = "127.0.0.1"         # Bind address
port = 7700                 # Listen port
# CORS: restrict to named origins (app://ta-studio and localhost are always allowed).
# Remove the wildcard entry from this list for production use.
cors_origins = []           # Extra origins allowed by CORS policy

[auth]
require_token = false       # Require Bearer tokens
local_bypass = true         # Skip auth for 127.0.0.1

[commands]
allowed = [                 # Command allowlist (glob patterns)
  "ta draft *",
  "ta goal *",
  "ta plan *",
  "ta status",
  "ta context *",
]
denied = [                  # Command denylist (deny takes precedence)
  "ta draft apply --force *",
]
write_commands = [           # Commands requiring write scope
  "ta draft approve *",
  "ta draft deny *",
  "ta draft apply *",
  "ta goal start *",
]
timeout_secs = 30           # Command execution timeout
max_background_tasks = 4    # Max concurrent /api/cmd background tasks (raise for DGX/high-core)

[agent]
max_sessions = 3            # Maximum concurrent agent sessions
idle_timeout_secs = 3600    # Idle session cleanup
default_agent = "claude-code"

# Binary path pinning (masquerade defence).
# Maps an agent command name to its absolute trusted path.
# Before spawning, TA resolves the command via `which` and aborts if the
# resolved path differs from the value stored here.
# Omit an entry to disable the check for that command.
[agent.trusted_binaries]
# claude = "/home/user/.nvm/versions/node/v22.0.0/bin/claude"
# codex  = "/usr/local/bin/codex"

[shell.qa_agent]
auto_start = true           # Start agent on shell launch (default: true)
agent = "claude-code"       # Which agent binary to use
idle_timeout_secs = 300     # Kill after 5min idle, restart on next question
inject_memory = true        # Inject project memory context on start
max_restarts = 3            # Max crash restarts per session
shutdown_timeout_secs = 5   # Graceful shutdown wait

[routing]
use_shell_config = true     # Load routes from .ta/shell.toml
```

#### Security hardening notes

**CORS**: The daemon allows `app://ta-studio` and `http://localhost`/`http://127.0.0.1` (any port) by default. Add entries to `[server] cors_origins` only for origins that need cross-origin access. The previous wildcard `["*"]` is no longer accepted — Studio no longer requires it.

**Shutdown protection**: `POST /api/shutdown` requires the header `X-TA-Admin-Confirm: shutdown` and is rate-limited to one call per 60 seconds. Automated scripts that call shutdown must include this header.

**Webhook authentication**: `[webhooks.github] secret` must be set to a non-empty value. The daemon rejects all incoming webhook payloads when the secret is empty, and warns on startup if webhooks are configured without a secret.

**Background task limit**: `commands.max_background_tasks` (default 4) caps the number of concurrent subprocess tasks spawned by `POST /api/cmd`. Increase to 8+ on machines with many cores (e.g. DGX Spark). The daemon returns HTTP 429 when the limit is reached.

**Binary path pinning**: Populate `[agent.trusted_binaries]` to defend against PATH-based binary masquerade attacks. When an entry is present, TA aborts with an actionable error if the resolved binary path doesn't match.

#### How it works

The shell does no business logic -- all command execution, agent management, and event streaming live in the daemon. The shell is a rendering layer that:

1. Fetches status from `GET /api/status`
2. Reads input with line editing and history
3. Sends input to `POST /api/input` (daemon routes to command or agent)
4. Listens for events on `GET /api/events` (SSE) in the background

This means `ta shell`, the web UI, Discord, and Slack all use the same daemon APIs.

### Webhook Review Channel

Route draft review interactions to external systems via a file-based webhook exchange. This enables CI bots, Slack integrations, or any external process to participate in the review workflow.

#### Setup

```toml
# .ta/workflow.toml
[review_channel]
channel_type = "webhook"

[review_channel.channel_config]
endpoint = "/tmp/ta-reviews"   # directory for file exchange
```

#### How it works

1. TA writes `request-{id}.json` to the endpoint directory with the full `InteractionRequest`
2. Your external process reads it, makes a decision, writes `response-{id}.json`
3. TA polls for the response (default: every 2s, timeout: 1 hour)

#### Response format

```json
{
  "decision": "approve",
  "reasoning": "All tests pass, no security issues found",
  "responder_id": "ci-bot-v2"
}
```

Valid `decision` values:
- `approve` / `approved` -- accept the draft
- `reject` / `rejected` / `deny` / `denied` -- reject (include `reasoning`)
- `discuss` -- request more information

#### Available channel types

| Channel | Status | Description |
|---------|--------|-------------|
| `terminal` | Default | Interactive terminal prompts |
| `auto-approve` | Available | Auto-approves everything (for CI/batch) |
| `webhook` | Available | File-based exchange for external integrations |
| `discord` | Plugin | External plugin — Discord embeds with buttons (v0.10.2.1) |
| `slack` | Plugin | External plugin — Slack Block Kit messages with buttons (v0.10.3) |
| `email` | Stub | Future: SMTP send with IMAP reply parsing |

### Discord Channel Plugin

Discord is available as an **external channel plugin** (refactored from a built-in crate in v0.10.2.1). It delivers agent questions as rich embeds with button components to a Discord channel.

#### Quick setup (recommended)

Declare the plugin in your project's `.ta/project.toml` and let TA install it automatically:

```toml
[plugins.discord]
type     = "channel"
version  = ">=0.1.0"
source   = "registry:ta-channel-discord"
env_vars = ["TA_DISCORD_TOKEN", "TA_DISCORD_CHANNEL_ID"]
```

Then:

1. **Create a Discord bot** at [discord.com/developers](https://discord.com/developers/applications):
   - New Application → Bot → copy the token
   - Under OAuth2 → URL Generator: select `bot` scope with `Send Messages` and `Embed Links` permissions
   - Invite the bot to your server using the generated URL

2. **Set environment variables**:
   ```bash
   export TA_DISCORD_TOKEN="<your-bot-token>"
   export TA_DISCORD_CHANNEL_ID="123456789012345678"
   ```

3. **Resolve and install**:
   ```bash
   ta setup resolve
   ```

   TA downloads the pre-built binary for your platform, installs it to `.ta/plugins/channels/discord/`, and confirms the required env vars are set.

4. **Configure** `.ta/daemon.toml`:
   ```toml
   [channels]
   default_channels = ["discord"]
   ```

5. **Verify**:
   ```bash
   ta config channels
   # Should show "discord" in the registered channel types list
   ```

#### Manual install (build from source)

If you prefer to build the plugin yourself:

```bash
cd plugins/ta-channel-discord
cargo build --release

mkdir -p .ta/plugins/channels/discord
cp target/release/ta-channel-discord .ta/plugins/channels/discord/
cp channel.toml .ta/plugins/channels/discord/
```

#### How it works

1. An agent calls `ta_ask_human` or needs input
2. The daemon builds a `ChannelQuestion` and dispatches to the Discord plugin
3. The plugin posts a rich embed with buttons (Yes/No, choices, or freeform prompt) to the configured Discord channel
4. A human clicks a button or replies in a thread
5. The response flows back to TA via `POST /api/interactions/{id}/respond`

#### Alternative: Inline config (no plugin install needed)

Instead of installing the plugin directory, configure Discord directly in `.ta/daemon.toml`:

```toml
[[channels.external]]
name = "discord"
command = "/path/to/ta-channel-discord"
protocol = "json-stdio"
timeout_secs = 30

[channels]
default_channels = ["discord"]
```

See [Discord Channel Guide](guides/discord-channel.md) for the full setup guide including bot permissions, access control, and troubleshooting.

#### Bidirectional mode: run TA goals from Discord

The Discord plugin supports a persistent **listen mode** that watches your channel for `/ta` slash commands and `ta ` prefixed messages, forwarding them to the daemon. Combined with GitHub's native webhook support, this enables a complete iteration cycle — run, review, apply, merge, next goal — without leaving Discord.

**One-time bot setup:**

1. In the [Discord Developer Portal](https://discord.com/developers/applications), open your TA bot application:
   - Under **Bot → Privileged Gateway Intents**, enable **Message Content Intent** (required for `ta ` prefix commands)
   - Under **OAuth2 → URL Generator**: select `bot` + `applications.commands` scopes, with permissions: `Send Messages`, `Embed Links`, `Read Message History`, `Use Slash Commands`
   - Reinvite the bot using the updated URL if you've already added it

2. Register the `/ta` slash command (run once):
   ```bash
   export TA_DISCORD_TOKEN="<your-bot-token>"
   export TA_DISCORD_APP_ID="<your-application-id>"   # from General Information tab
   ta-channel-discord --register-commands
   # Registered: /ta — "Run a Trusted Autonomy command"
   ```

3. Enable listen mode in `.ta/daemon.toml`:
   ```toml
   [channels.discord]
   listen = true   # daemon starts ta-channel-discord --listen on startup
   ```

4. Restart the daemon:
   ```bash
   pkill -f ta-daemon && ta daemon start
   ```

**Commands available from Discord:**

| Discord message | Equivalent CLI |
|---|---|
| `/ta run "Fix the auth bug"` | `ta run "Fix the auth bug"` |
| `/ta goal list` | `ta goal list` |
| `/ta goal status <tag>` | `ta goal status <tag>` |
| `/ta draft list` | `ta draft list` |
| `/ta draft approve <tag>` | `ta draft approve <tag>` |
| `/ta draft apply <tag>` | `ta draft apply <tag>` |
| `/ta draft deny <tag> "reason"` | `ta draft deny <tag> "reason"` |
| `/ta pr status` | `ta pr status` |
| `/ta status` | `ta status` |

Agent approval questions are posted as button embeds — click **Approve** or **Deny** directly in Discord without typing a command.

Rate limiting: 10 commands per 60 seconds per user (configurable in `channel.toml`). Command responses are posted as thread replies to keep the main channel clean.

**GitHub → Discord (CI and PR status):**

GitHub can push PR, push, and CI status events directly to Discord using Discord's built-in GitHub webhook format. No extra bot or app required.

1. In Discord: **Server Settings → Integrations → Webhooks → New Webhook**
   - Assign it to your TA channel
   - Copy the webhook URL

2. Append `/github` to the URL: `https://discord.com/api/webhooks/<id>/<token>/github`

3. In GitHub: **Repo → Settings → Webhooks → Add webhook**
   - Payload URL: the modified URL above
   - Content type: `application/json`
   - Events: select **Pull requests**, **Check runs**, **Pushes** (and optionally **Pull request reviews**)

You now receive GitHub PR open/merge/close, CI pass/fail, and push events in Discord alongside TA's own approval embeds.

**Complete iteration cycle from Discord:**

```
# 1. Start a goal
/ta run "Implement feature X"
  → TA responds in thread: "Goal started: implement-feature-x-01 (staging...)"
  → Agent runs, posts progress updates

# 2. Agent posts approval embed when draft is ready
  → Click [Approve] in Discord
  → Draft status: approved

# 3. Apply and push
/ta draft apply implement-feature-x-01
  → TA creates branch, commits, opens PR with auto-merge enabled
  → GitHub webhook fires: "PR #N opened"

# 4. CI runs — GitHub webhook fires: "Check passed ✓"
  → GitHub auto-merges the PR (auto_merge = true in workflow.toml)
  → GitHub webhook fires: "PR #N merged"

# 5. Start next goal
/ta run "v0.13.3"
```

#### Discord bot avatar

To set a custom icon for your TA Discord bot:

1. Open [Discord Developer Portal](https://discord.com/developers/applications) and select your TA bot application
2. Click **General Information**
3. Under **App Icon**, upload `images/Trusted Autonomy Icon Small.png` from the TA repository
4. Click **Save Changes**

The icon appears on all bot messages and in the server member list.

### Slack Channel Plugin

Slack is available as an **external channel plugin** (send-only starter). It delivers agent questions as Block Kit messages to a Slack channel. Inbound callbacks (slash commands, button clicks) are planned for a future release — reviewers respond via the TA web UI or HTTP API.

#### Quick setup (recommended)

Declare the plugin in your project's `.ta/project.toml`:

```toml
[plugins.slack]
type     = "channel"
version  = ">=0.1.0"
source   = "registry:ta-channel-slack"
env_vars = ["TA_SLACK_BOT_TOKEN", "TA_SLACK_CHANNEL_ID"]
```

Then:

1. **Create a Slack app** at [api.slack.com/apps](https://api.slack.com/apps):
   - Create New App → From scratch
   - Under **OAuth & Permissions**, add the `chat:write` bot scope
   - Install the app to your workspace and copy the **Bot User OAuth Token** (`xoxb-...`)
   - Invite the bot to your target channel: `/invite @YourBotName`

2. **Set environment variables**:
   ```bash
   export TA_SLACK_BOT_TOKEN="xoxb-<your-bot-token>"
   export TA_SLACK_CHANNEL_ID="C01ABC23DEF"
   # Optional: restrict who can respond
   export TA_SLACK_ALLOWED_USERS="U01ABC,U02DEF"
   ```

3. **Resolve and install**:
   ```bash
   ta setup resolve
   ```

   TA downloads the pre-built binary for your platform, installs it to `.ta/plugins/channels/slack/`, and confirms the required env vars are set.

#### Manual install (build from source)

```bash
# Build from source (or use ta plugin build)
ta plugin build slack

# Or manually:
cd plugins/ta-channel-slack
cargo build --release
mkdir -p .ta/plugins/channels/slack
cp target/release/ta-channel-slack .ta/plugins/channels/slack/
cp channel.toml .ta/plugins/channels/slack/
```

4. **Configure** `.ta/daemon.toml`:
   ```toml
   [channels]
   default_channels = ["slack"]
   ```

5. **Verify**:
   ```bash
   ta plugin validate
   # Should show "slack" as valid with json-stdio protocol
   ```

#### How it works

1. An agent calls `ta_ask_human` or needs input
2. The daemon builds a `ChannelQuestion` and dispatches to the Slack plugin
3. The plugin posts a Block Kit message with buttons (Approve/Deny, choices, or freeform instructions) to the configured Slack channel
4. For long context, detail is posted as a thread reply
5. A human clicks a button or replies in a thread
6. The response flows back to TA via `POST /api/interactions/{id}/respond`

#### Alternative: Inline config (no plugin install needed)

Instead of installing the plugin directory, configure Slack directly in `.ta/daemon.toml`:

```toml
[[channels.external]]
name = "slack"
command = "/path/to/ta-channel-slack"
protocol = "json-stdio"
timeout_secs = 30

[channels]
default_channels = ["slack"]
```

### Email Channel Plugin

Email is available as an **external channel plugin**. It delivers agent questions as formatted HTML+text emails via SMTP with reply-based response parsing.

#### Setup

1. **Build the plugin:**

```bash
ta plugin build email
# Or manually:
cd plugins/ta-channel-email
cargo build --release
cp target/release/ta-channel-email .ta/plugins/channels/email/
cp channel.toml .ta/plugins/channels/email/
```

2. **Set environment variables:**

```bash
export TA_EMAIL_SMTP_HOST="smtp.gmail.com"   # SMTP server
export TA_EMAIL_SMTP_PORT="587"              # SMTP port (default: 587, STARTTLS)
export TA_EMAIL_USER="agent@company.com"     # Sender email / SMTP username
export TA_EMAIL_PASSWORD="<your-app-password>"  # SMTP password or app password
export TA_EMAIL_REVIEWER="reviewer@company.com,lead@company.com"  # Comma-separated
```

Optional:
```bash
export TA_EMAIL_FROM_NAME="TA Agent"         # Display name (default: "TA Agent")
export TA_EMAIL_SUBJECT_PREFIX="[TA Review]" # Subject prefix (default: "[TA Review]")
```

3. **Configure the daemon** (`.ta/daemon.toml`):

```toml
[[channels.external]]
name = "email"
command = "ta-channel-email"
protocol = "json-stdio"
timeout_secs = 60

[channels]
default_channels = ["email"]
```

#### How it works

1. An agent calls `ta_ask_human` with a question
2. The daemon spawns `ta-channel-email`, passing the question as JSON on stdin
3. The plugin sends an HTML+text email to all reviewers via SMTP
4. Emails include the question, context, and response guidance based on question type
5. The reviewer replies to the email (APPROVE/DENY for yes/no, or freeform text)
6. The response flows back to TA via `POST /api/interactions/{id}/respond`

#### Gmail App Passwords

For Gmail, use an [App Password](https://myaccount.google.com/apppasswords) instead of your account password:
1. Enable 2-Step Verification on your Google account
2. Generate an App Password at the link above
3. Set `TA_EMAIL_PASSWORD` to the generated 16-character password

#### Reply format

The email plugin recognizes these keywords in replies (case-insensitive):
- **Approve**: `APPROVE`, `APPROVED`, `YES`, `LGTM`, `ACK`
- **Deny**: `DENY`, `DENIED`, `NO`, `REJECT`, `REJECTED`, `NACK`
- **Freeform**: Any other text (quoted text, signatures, and attribution lines are stripped)

#### Email threading

Follow-up questions on the same interaction use `In-Reply-To` and `References` headers, so email clients group them into a single thread.

### Project Status Dashboard

Get a quick overview of your project's current state:

```bash
ta status
# Project: MyProject (v0.9.6-alpha)
# Next phase: v0.9.7 — Daemon API Expansion
#
# Active agents:
#   agent-1 (agent-1) → goal abc12345 "Fix auth bug" [running 12m]
#
# Pending drafts: 2
# Active goals:   1
# Total goals:    5
```

This shows the project name, version, next pending plan phase, active agents with their goal associations, and counts of pending drafts and goals.

### Agent Tracking (MCP)

When running as an MCP server, TA tracks active agent sessions for observability. The `ta_agent_status` tool lets orchestrators query which agents are running:

```json
// List all active agents
{ "action": "list" }
// → { "agents": [...], "count": 2 }

// Check a specific agent
{ "action": "status", "agent_id": "agent-1" }
// → { "agent_id": "agent-1", "agent_type": "claude-code", "goal_run_id": "abc...", "running_secs": 720 }
```

Agent sessions emit `AgentSessionStarted` and `AgentSessionEnded` events for the event system.

#### CallerMode enforcement

When `TA_CALLER_MODE=orchestrator`, the MCP gateway restricts operations to read-only project-scoped tools. Orchestrators can read plans, list goals/drafts, query context, and start new goals — but cannot directly write files or build PRs (those require an active goal context).

### MCP Tool Call Interception

When agents call MCP tools, TA classifies each call and decides whether to pass it through immediately or capture it for human review.

#### Classification rules

| Classification | Tools | What happens |
|---------------|-------|-------------|
| **Passthrough** (read-only) | `ta_fs_read`, `ta_goal_status`, `ta_goal_list`, `ta_fs_list`, `ta_fs_diff`, `ta_pr_status` | Executes immediately, no review needed |
| **Captured** (state-changing) | `ta_fs_write`, all external/unknown tools | Added to draft as a `PendingAction` for review |

Tools with names matching read patterns (`read`, `get`, `list`, `search`, `status`, `diff`, `query`, `fetch`, `describe`) are classified as passthrough. Everything else is captured.

#### What you see in review

```bash
ta draft view <draft-id>
# ...
# Pending Actions (2):
#   1. gmail_send [state_changing] — Send email via Gmail MCP
#   2. slack_post [state_changing] — Post message to Slack channel
#
# These actions will execute when the draft is applied.
```

Pending actions appear alongside file artifacts in the draft. You can approve the file changes but reject the external actions, or vice versa.

### Claude Flow Optimization

When using Claude Flow as your agent:

```json
{
  "claudeFlow": {
    "modelPreferences": {
      "default": "claude-opus-4-6",
      "routing": "claude-haiku-4-5-20251001"
    },
    "swarm": {
      "topology": "hierarchical-mesh",
      "maxAgents": 15
    },
    "memory": {
      "backend": "hybrid",
      "enableHNSW": true
    }
  }
}
```

See `examples/claude-settings.json` for a complete optimized configuration.

### Session Lifecycle

TA sessions track the full conversation lifecycle for a goal, including review iterations. Each session records what the agent was told, what it produced, and how the human responded.

```bash
# View active sessions with state, iteration count, and elapsed time
ta session status

# Pause a running session
ta session pause <session-id>

# Resume a paused session
ta session resume <session-id>

# Abort a session
ta session abort <session-id> --reason "No longer needed"

# Close a session cleanly (auto-builds a draft if changes exist)
ta session close <session-id>

# Close without building a draft
ta session close <session-id> --no-draft

# List all sessions (including completed/aborted)
ta session list --all

# Show session details and conversation history
ta session show <session-id>
```

Use `ta session close` instead of `ta session abort` when the agent's work is worth keeping — it will automatically build a draft from any uncommitted changes in the staging workspace before marking the session as completed. This prevents losing work when PTY sessions exit abnormally (Ctrl-C, crash).

When resuming a session, TA now checks workspace health before reattaching. If the workspace is missing or the child process has died, you'll see actionable suggestions (close or abort) instead of a raw error.

Session states: `Starting` → `AgentRunning` → `DraftReady` → `WaitingForReview` → `Completed` (or `Iterating` → back to `AgentRunning` on rejection, or `Paused`/`Aborted`/`Failed`).

Sessions are stored in `.ta/sessions/<session-id>.json` and emit events (`SessionPaused`, `SessionResumed`, `SessionAborted`, `DraftBuilt`, `ReviewDecision`, `SessionIteration`) to the event stream.

### Unified Policy Config

All supervision configuration resolves to a single `PolicyDocument` loaded from `.ta/policy.yaml`.

```yaml
# .ta/policy.yaml
security_level: checkpoint   # open | checkpoint | supervised | strict

defaults:
  enforcement: warning        # warning | error | strict
  auto_approve:
    read_only: true
    internal_tools: true

schemes:
  fs:
    approval_required: [apply, delete]
  email:
    approval_required: [send]
    credential_required: true
    max_actions_per_session: 50

escalation:
  drift_threshold: 0.7
  action_count_limit: 200
  patterns:
    - new_dependency
    - security_sensitive

agents:
  claude-code:
    additional_approval_required: [network_external]
    forbidden_actions: [credential_access]

budget:
  max_tokens_per_goal: 1000000
  warn_at_percent: 80
```

**Which files are read**: only `.ta/policy.yaml`, on top of the built-in defaults (Checkpoint level, auto-approve read-only). Policy files for a single workflow, agent or goal (`.ta/workflows/<name>.yaml`, `.ta/agents/<agent>.policy.yaml`, `.ta/constitutions/goal-<id>.yaml`) are not merged into this document, so putting restrictions there does not tighten it. Per-goal scope comes from the goal's access constitution, which is enforced separately.

**Security levels**:
- **Open**: Audit-only, no approvals required
- **Checkpoint** (default): Review at draft submission
- **Supervised**: Approve each state-changing action
- **Strict**: Constitutions required for all goals

### Unified Access Control Pattern

All allow/deny lists in TA follow the same `AccessFilter` pattern:

- **Deny always takes precedence** over allow
- **Empty `allowed`** = allow all
- **Empty `denied`** = deny nothing

This pattern is used across daemon command routing, auto-approval path matching, and sandbox command policies.

```yaml
# In .ta/daemon.toml — command access control
[commands]
allowed = ["ta draft *", "ta goal *", "ta status"]
denied = ["ta draft apply --force *"]  # deny always wins

# In .ta/policy.yaml — auto-approval path rules
defaults:
  auto_approve:
    drafts:
      conditions:
        allowed_paths: ["tests/**", "docs/**"]
        blocked_paths: [".ta/**", "**/main.rs"]
```

The `AccessFilter` struct in `ta-policy` provides this as a reusable building block:

```rust
use ta_policy::AccessFilter;

let filter = AccessFilter::new(
    vec!["src/**".to_string()],     // allowed patterns
    vec!["**/secret*".to_string()], // denied patterns
);
assert!(filter.permits("src/lib.rs"));
assert!(!filter.permits("src/secret_key.rs")); // denied wins
```

Sandbox commands also support a `denied_commands` list that takes precedence over the allowlist.

### Resource Mediation

The `ResourceMediator` trait generalizes TA's staging pattern from files to any resource type. Each mediator handles a URI scheme (`fs://`, `email://`, `db://`, etc.) and provides stage → preview → apply → rollback operations.

Built-in mediators:
- **FsMediator** (`fs://`): File system staging (wraps existing staging workspace)

The `MediatorRegistry` routes actions to the correct mediator by URI scheme.

Built-in mediators:
- **ApiMediator** (`mcp://`): MCP tool call staging (see [API Mediation](#api-mediation))

### Database Proxy

`db://` is a governed resource scheme like `fs://` — an agent working inside a goal never
connects to a real database directly. Postgres, MySQL, and SQLite ship as ordinary
[Plugin-category](#authoring-a-plugin) packages under `.ta/plugins/db/<name>/` (bundled with TA
by default, but structurally identical to what a third party would author — see
[`docs/community-db-plugin.md`](community-db-plugin.md) to add a new engine).

**How mutations are captured and reviewed:**

1. At goal start, TA resolves the real connection string from the credential vault and calls the
   matching plugin's `start_capture` — a Postgres logical replication slot, a recorded MySQL
   binlog position, or a SQLite shadow-copy snapshot, depending on the engine.
2. The agent only ever sees the proxy's own local address, never the real DSN.
3. At `ta draft apply` or `ta draft deny`, `stop_capture` drains whatever changed into
   `db-overlay.jsonl` (on apply) or discards it (on deny) — either way, the capture resource
   (replication slot, etc.) is released so nothing leaks past the goal's lifetime.
4. Captured mutations show up in `ta draft view` as row-level diffs, same as file changes.

**Enforcement — the agent can't bypass the proxy.** Two independent mechanisms guarantee this,
not just convention:

- **Network policy**: for any goal referencing a `db://` URI, `ta-sandbox`'s `NetworkPolicy` is
  configured via `NetworkPolicy::for_db_proxy(...)` to deny direct egress to the real database's
  host:port and allow only the proxy's own listen address. A sandboxed command pointed directly at
  the real host (`psql -h realhost -p 5432 ...`, or a DSN embedded in an argument) is rejected
  before it spawns.
- **Credential vault**: the real DSN is resolved exclusively by the proxy process from
  `ta-credentials`'s vault and handed to the plugin — never to the agent's environment.

**Policy default — `review`, not `auto`:**

```toml
# .ta/workflow.toml
[actions.db_query]
policy = "review"               # default — every mutation held for human review
auto_approve_reads = true       # SELECT-class queries can still auto-approve
allow_schema_drops = false      # default — DROP TABLE/TRUNCATE/ALTER...DROP COLUMN blocked
```

`policy = "auto"` requires explicit opt-in; there's no way to skip review for DB mutations by
omission.

**Constitution rules (`.ta/constitution.toml`)** — active by default, no configuration required:

| Rule | Fires when | Effect | Override |
|---|---|---|---|
| Large mutation count | A draft modifies more than 100 rows (configurable via `threshold` on a custom `[[rules.warn]]`) | Warn — reviewer sees a flag on the draft | N/A (informational) |
| Schema-altering statement | A draft contains `DROP TABLE`, `TRUNCATE`, or `ALTER TABLE ... DROP COLUMN` | Block | Set `allow_schema_drops = true` under `[actions.db_query]` |

Note the schema-drop rule is only as strong as what each plugin can actually see: Postgres logical
replication and MySQL row-based binlog events don't carry DDL at all (a property of those
replication mechanisms, not a gap in TA) — SQLite's shadow-copy diff does capture it. See each
plugin's module docs (`plugins/ta-db-proxy-*/src/main.rs`) for what's captured on that engine.

### Channel Registry

TA's IO channels (terminal, webhook, Slack, etc.) register through a pluggable `ChannelFactory` trait. All channels are equal — the routing config determines which channel handles review, notifications, sessions, and escalation.

Configure channels in `.ta/config.yaml`:

```yaml
channels:
  review: { type: terminal }
  notify:
    - { type: terminal }
    - { type: webhook, endpoint: "https://hooks.example.com/ta", level: warning }
  session: { type: terminal }
  escalation: { type: webhook, endpoint: "https://hooks.example.com/escalate" }
  default_agent: claude-code
```

Built-in channel types: `terminal`, `auto-approve`, `webhook`. Third-party channels implement the `ChannelFactory` trait and register in the `ChannelRegistry`.

Each channel declares capabilities (`supports_review`, `supports_session`, `supports_notify`, `supports_rich_media`, `supports_threads`) so TA can validate routing config at startup.

#### Multi-Channel Routing

Send review requests and escalations to multiple channels simultaneously. Each route (`review`, `escalation`) accepts either a single channel object or an array:

```yaml
channels:
  review:
    - type: terminal
    - type: webhook
      endpoint: .ta/channel-exchange
  escalation:
    - type: webhook
      endpoint: .ta/esc-exchange-1
    - type: webhook
      endpoint: .ta/esc-exchange-2
  strategy: first_response   # or "quorum"
```

Dispatch strategies:
- **first_response** (default) — first channel to return a response wins; failures fall through to the next channel.
- **quorum** — require N approvals before returning (default quorum size: 2).

Notifications (`notify`) already support arrays and fan out to all configured channels.

#### Channel Plugins

Add custom channel integrations (Teams, PagerDuty, ServiceNow, etc.) without writing Rust or modifying TA source. Plugins are external executables in any language.

**Two protocols:**

| Protocol | How it works | Best for |
|----------|-------------|----------|
| **json-stdio** | TA spawns plugin, sends question JSON on stdin, reads result from stdout | Local tools, scripts, CLIs |
| **http** | TA POSTs question JSON to a URL, reads result from response body | Cloud functions, webhooks, running services |

**Writing a plugin:**

Create a directory with a `channel.toml` manifest:

```toml
name = "teams"
version = "0.1.0"
command = "python3 ta-channel-teams.py"
protocol = "json-stdio"
capabilities = ["deliver_question"]
description = "Microsoft Teams channel plugin"
timeout_secs = 30
```

The plugin reads `ChannelQuestion` JSON from stdin and writes `DeliveryResult` JSON to stdout:

```python
#!/usr/bin/env python3
import json, sys

question = json.loads(sys.stdin.readline())
# Deliver the question (Teams API, webhook, etc.)
print(json.dumps({
    "channel": "teams",
    "delivery_id": "msg-123",
    "success": True,
    "error": None
}))
```

Human responses flow back via `POST {callback_url}/api/interactions/{id}/respond`.

**Building plugins from source:**

If you have Rust plugin source code in `plugins/`, build and install in one step:

```bash
# Build a specific plugin by name
ta plugin build discord

# Build multiple plugins
ta plugin build discord,slack

# Build all discoverable plugins in plugins/
ta plugin build --all
```

This scans `plugins/` for subdirectories containing both `Cargo.toml` and `channel.toml`, runs `cargo build --release`, and copies the binary + manifest to `.ta/plugins/channels/<name>/`. You can reference plugins by their manifest name (e.g., `discord`), directory name (e.g., `ta-channel-discord`), or shorthand (e.g., `discord` resolves to `ta-channel-discord/`).

**Installing pre-built plugins:**

```bash
# Install to project (.ta/plugins/channels/)
ta plugin install ./my-plugin-dir

# Install globally (~/.config/ta/plugins/channels/)
ta plugin install ./my-plugin-dir --global

# List installed plugins
ta plugin list

# Validate all plugins
ta plugin validate
```

**Inline config (no install needed):**

Register plugins directly in `.ta/daemon.toml`:

```toml
[[channels.external]]
name = "teams"
command = "ta-channel-teams"
protocol = "json-stdio"

[[channels.external]]
name = "pagerduty"
protocol = "http"
deliver_url = "https://my-service.com/ta/deliver"
auth_token_env = "TA_PAGERDUTY_TOKEN"
```

**Plugin discovery order:**
1. `[[channels.external]]` in daemon.toml (inline config)
2. `.ta/plugins/channels/*/channel.toml` (project-local)
3. `~/.config/ta/plugins/channels/*/channel.toml` (user-global)

Inline config takes priority — if a plugin name is already registered from daemon.toml, discovered plugins with the same name are skipped.

**Starter templates** are provided in `templates/channel-plugins/` for Python, Node.js, and Go.

**Checking and upgrading plugins:**

```bash
# Check all installed plugins for version drift and compatibility
ta plugin check

# Upgrade a specific plugin from source
ta plugin upgrade discord
```

`ta plugin check` compares installed plugin versions against source in `plugins/`, and validates `min_daemon_version` compatibility. `ta plugin upgrade` rebuilds the named plugin from source and re-installs it.

Plugins can declare a minimum daemon version in `channel.toml`:

```toml
min_daemon_version = "0.10.16"
```

If the running daemon is older than the declared minimum, `ta plugin check` warns about the incompatibility.

#### Authoring a Plugin

TA's extensibility model has four categories (see `docs/design/ta-concepts-and-architecture.md` §2.2). Pick the right one before writing code:

| Category | Shape | Use when |
|---|---|---|
| **Plugin** | External process, call/response, `plugin.toml` manifest, `.ta/plugins/<kind>/<name>/` discovery | The integration is optional, should be swappable without a TA release, and a community member should be able to author one — VCS, messaging, social, agent runtimes, optional tools, database adapters, release adapters |
| **Channel/Listener** | External, long-running, supervised, `channel.toml` manifest, `.ta/plugins/channels/<name>/` discovery | The integration needs to maintain a persistent session (Discord, Slack, Email, Teams) rather than answer discrete calls — see [Channel Plugins](#channel-plugins) above |
| **Backend** | In-process Rust trait, core-only | It's first-party, needs zero IPC overhead, or has no reason to be community-extensible (connectors, output renderers) |
| **Resource list** | Declarative registry (TOML), no executable contract | There's nothing to execute, just configuration or a pointer to a Plugin/Backend (`.ta/community-resources.toml`, `.ta/db-adapters.toml`) |

This section covers the **Plugin** category, unified onto one shared transport/manifest/discovery crate (`ta-plugin`) as of v0.17.0.12.14.

**Kinds shipped today:**

| Kind | Discovery dir | Example manifest `command` |
|---|---|---|
| `vcs` | `.ta/plugins/vcs/<name>/` | `ta-submit-perforce` |
| `messaging` | `.ta/plugins/messaging/<name>/` | `ta-messaging-gmail` |
| `social` | `.ta/plugins/social/<name>/` | `ta-social-linkedin` |
| `agent` | `.ta/plugins/agent/<name>/` | `ta-agent-ollama` |
| `tool` | `.ta/plugins/tool/<name>/` | (community-defined; see `plugins/tool/*/plugin.toml` for examples) |
| `db` | `.ta/plugins/db/<name>/` | (community-defined DB proxy adapter) |
| `release` | `.ta/plugins/release/<name>/` | (community-defined release adapter) |
| `adapter` | `.ta/plugins/adapter/<name>/` | `plugins/adapter/paper-trading/paper_trading_adapter.py` |

**Discovery order:** project-local (`.ta/plugins/<kind>/<name>/plugin.toml`) is checked first, then user-global (`~/.config/ta/plugins/<kind>/<name>/plugin.toml`).

**Manifest schema (`plugin.toml`):**

```toml
name = "my-plugin"
version = "0.1.0"
type = "vcs"                 # the plugin kind — must match the discovery directory
command = "my-plugin-binary" # executable to spawn (relative to the manifest's directory, or on PATH)
args = []                    # extra args appended on every invocation
capabilities = ["commit", "push"]
description = "One-line description"
timeout_secs = 30            # per-call timeout; defaults vary by kind (VCS: 30s, messaging/social: 60s)

[staging_env]                # static env vars merged into the agent's spawn env (VCS only)
MY_VAR = "value"
```

**Wire protocol:** newline-delimited JSON, one request line in, one response line out. New plugin kinds (`tool`, `db`, `release`) use the canonical envelope:

```
TA → plugin: {"method":"<name>","params":{...}}\n
plugin → TA: {"ok":true,"result":{...}}\n
         or  {"ok":false,"error":"..."}\n
```

If you're authoring a **new** VCS/messaging/social/agent-runtime plugin, use each family's existing request/response shape (documented in `docs/PLUGIN-AUTHORING.md` and `docs/plugin-traits.md`) — those wire formats did not change when the transport was unified. Only the underlying spawn/framing/timeout/manifest/discovery code is now shared across all seven kinds; each kind's protocol is otherwise untouched.

**Minimal example — a `tool`-kind community plugin** (`.ta/plugins/tool/widget-cli/plugin.toml`):

```toml
name = "widget-cli"
type = "tool"
command = ""                 # declarative-only; nothing to spawn for `tool` kind
description = "Community widget CLI"

[tool]
label = "Widget CLI"
detect_command = "widget --version"
install_hint = "cargo install widget-cli"

[tool.install]
kind = "cargo"
package = "widget-cli"
```

Run `ta tools list` / `ta tools install widget-cli` — no TA core PR required.

**Minimal example — a `db`/`release`-kind external plugin** (call/response, canonical envelope):

```toml
name = "my-db-adapter"
type = "db"
command = "my-db-adapter-binary"
timeout_secs = 30
```

The binary reads one JSON line (`{"method":"classify_query","params":{"query":"..."}}`), and writes one JSON line back (`{"ok":true,"result":{"class":"read"}}`).

For `db`-kind plugins specifically — the full method list (`start_capture`/`stop_capture`
change-capture lifecycle, `apply_mutation` replay), the `db-overlay.jsonl` wire shape, and the
network-policy/credential-vault guarantee a plugin author relies on — see
[`docs/community-db-plugin.md`](community-db-plugin.md) and [Database Proxy](#database-proxy).

**Domain-Action Adapters (`adapter` kind, v0.17.5.3).** Any external side effect an agent
wants to take that isn't already one of the four built-in `ta_external_action` types
(`email`/`social_post`/`api_call`/`db_query`) — placing a trade, filing a support ticket,
triggering a CI pipeline, anything — is a user-authored `adapter`-kind plugin, not a TA core
change. A plugin declares the verb(s) it handles as `capabilities` entries prefixed `verb:`
(e.g. `capabilities = ["verb:trade.execute"]`), and implements two methods over the same
canonical envelope every other Plugin-category kind uses:

```toml
# .ta/plugins/adapter/paper-trading/plugin.toml
name = "paper-trading"
type = "adapter"
command = "python3"
args = ["paper_trading_adapter.py"]
capabilities = ["verb:trade.execute"]
```

```
→ {"method":"risk_score","params":{"verb":"trade.execute","payload":{"symbol":"ACME","amount":500}}}
← {"ok":true,"result":{"risk_score":25,"confidence":0.9}}

→ {"method":"execute","params":{"verb":"trade.execute","payload":{"symbol":"ACME","amount":500}}}
← {"ok":true,"result":{"status":"filled", ...}}
```

An agent calls `ta_external_action` with `action_type: "trade.execute"` exactly as it would
for a built-in type; TA scores the trade's real, plugin-computed risk (never a hardcoded `0`),
runs it through the same `ta_decision::gate::decide()` used by `ta_human_verify` and code
drafts, consults the calling goal's `security_tier`, and checks any declared budget guardrail
— only committing to the plugin's `execute` method when every gate passes. Anything else is
captured for human review, never silently dropped. Calling `ta_external_action` with a verb no
plugin has registered returns a clear "no adapter registered for this verb" error.

See [`docs/community-adapter-plugin.md`](community-adapter-plugin.md) for the full authoring
guide (the wire protocol in detail, the gating pipeline, and how to test a new adapter without
a live external dependency) and `templates/workflows/trading-desk.yaml` for a worked
end-to-end reference (an analyst/strategist/trader persistent team session dispatching through
the shipped `plugins/adapter/paper-trading/` mock adapter).

#### Channel Access Control

Restrict who can interact with channels using access control lists in `.ta/daemon.toml`:

```toml
# Global access control (applies to all channels)
[channels.access_control]
denied_users = ["bot-spam"]
allowed_roles = ["reviewer", "admin"]

# Per-plugin access control
[[channels.external]]
name = "slack"
command = "ta-channel-slack"
protocol = "json-stdio"

[channels.external.access_control]
allowed_users = ["alice", "bob"]
denied_roles = ["readonly"]
```

Rules follow deny-first precedence:
1. Denied users/roles are always blocked
2. If allowed lists are non-empty, only matching users/roles are permitted
3. Empty allowed lists mean "allow all" (after deny checks)

The daemon enforces these lists on everything a channel plugin does on a person's behalf: commands, draft approve and deny buttons, interaction answer buttons, and goal input (`>text` or `ta input <goal> <text>`). The plugin only reports who acted (the channel name, the sender's platform user id and, where the platform provides them, their roles); the daemon decides. The Discord plugin sends all three on every one of those routes. Slack and email do not forward commands to the daemon today, so they have no sender to check.

A per-plugin `[[channels.external]]` list whose `name` matches the channel (for example `name = "discord"`) overrides the global list for that channel. Everything else uses `[channels.access_control]`.

Example: only two Discord users may run commands.

```toml
[channels.access_control]
allowed_users = ["112233445566778899", "998877665544332211"]
```

What happens:
- A sender on the list runs the command as usual.
- A sender who is not allowed gets a `403` and nothing happens: the command does not run, the draft stays pending, the question stays unanswered and no input reaches the agent. The error names the sender id and channel and points at `allowed_users` in `[channels.access_control]`. A barred person who clicks a draft button gets a reply saying they are not permitted.
- A channel with any list configured refuses requests that arrive without a sender id, so a plugin that does not report senders cannot slip past it.
- A channel with no lists configured stays open to everyone who can post there. The daemon logs a warning the first time it sees such a channel after each start.
- CLI and web UI callers do not send a channel or sender id and are not affected by these lists. They are governed by their own tokens. This is a boundary, not a gap: anyone holding a valid daemon token can leave the channel fields out, and closing that would need per-channel scoped tokens.
- The standalone review UI listener (`--web-port`) has no daemon config and does not apply these lists. Point channel plugins at the main daemon address.

Every channel decision, allowed or denied, is appended to `.ta/audit.jsonl` with the channel, sender id, roles, the action, the route (for example `POST /api/drafts/{id}/approve`) and the decision. Denials are also logged as warnings.

To find a Discord user id, open Discord, go to User Settings, Advanced, and turn on Developer Mode. Then right-click the person's name and choose Copy User ID. Role ids work the same way: Server Settings, Roles, right-click the role, Copy Role ID. Put role ids in `allowed_roles` or `denied_roles`.

#### Agent Tool Access Control

Restrict which MCP tools agents can use in `.ta/daemon.toml`:

```toml
[agent]
allowed_tools = ["ta_fs_read", "ta_fs_write", "ta_draft"]   # Only these tools
denied_tools = ["ta_fs_write"]                                # Or deny specific tools
```

Deny takes precedence over allow. Empty `allowed_tools` means all tools are available (minus denied ones).

#### Inspecting Channel Configuration

View the resolved channel setup for your project:

```bash
ta config channels           # Show active channels, types, capabilities
ta config channels --check   # Verify each channel builds successfully
```

Example output:
```
Config: /path/to/project/.ta/config.yaml

Review (2 channels):
  [ok] type: terminal
    Capabilities: review=true, session=true, notify=true, rich_media=false, threads=false
  [ok] type: webhook
    Capabilities: review=true, session=false, notify=true, rich_media=false, threads=false
  Strategy: first_response

Registered channel types: auto-approve, terminal, webhook
```

### External Channel Delivery

When an agent calls `ta_ask_human`, the question can be delivered to external channels (Slack, Discord, email) in addition to the local `ta shell`. Configure channels in `.ta/daemon.toml`:

```toml
[channels]
default_channels = ["discord"]  # Deliver questions to these channels by default

# Slack is an external plugin (v0.10.3). Set TA_SLACK_BOT_TOKEN and
# TA_SLACK_CHANNEL_ID as environment variables. The plugin is auto-discovered
# from .ta/plugins/channels/slack/ or can be configured inline:
# [[channels.external]]
# name = "slack"
# command = "ta-channel-slack"
# protocol = "json-stdio"

# Discord is an external plugin (v0.10.2.1). Set TA_DISCORD_TOKEN and
# TA_DISCORD_CHANNEL_ID as environment variables. The plugin is auto-discovered
# from .ta/plugins/channels/discord/ or can be configured inline:
# [[channels.external]]
# name = "discord"
# command = "ta-channel-discord"
# protocol = "json-stdio"

[channels.email]
send_endpoint = "https://api.sendgrid.com/v3/mail/send"
api_key = "your-api-key"
from_address = "agent@yourcompany.com"
to_address = "reviewer@yourcompany.com"
```

Each channel renders questions in its native format:

| Channel | Rendering | Response mechanism |
|---------|-----------|-------------------|
| **Slack** | Block Kit message with action buttons | Button click or thread reply |
| **Discord** | Embed with button components | Button interaction or thread reply |
| **Email** | HTML email with choices listed | Reply email or API call |

All responses flow back through `POST /api/interactions/:id/respond`, which is the same endpoint `ta shell` uses. This means any channel adapter is a thin delivery layer — the core interaction protocol is channel-agnostic.

Questions can specify routing hints via the `channels` field in the `AgentNeedsInput` event. If no hints are provided, the daemon uses `default_channels` from the config.

### API Mediation

The `ApiMediator` stages intercepted MCP tool calls for human review before execution. It implements the `ResourceMediator` trait for the `mcp://` URI scheme.

When an agent calls an MCP tool (e.g., `gmail_send`, `slack_post_message`), TA:
1. **Stages** the call as a JSON file with tool name, parameters, and classification
2. **Previews** a human-readable summary with risk flags (IRREVERSIBLE, EXTERNAL)
3. **Applies** the call after human approval (marks ready for MCP gateway replay)
4. **Rolls back** by removing the staged file if denied

Tool calls are auto-classified by name patterns:
- **ReadOnly**: `_read`, `_get`, `_list`, `_search`, `_find`, `_query`, `_fetch`
- **Irreversible**: `_send`, `_publish`, `_tweet`, `_delete`, `_drop`
- **ExternalSideEffect**: `_post`, `_create`, `_update`, `_put`, `_patch`, `_upload`
- **StateChanging**: everything else

### Terms & First-Run Setup

The first time you run a command that starts an agent (`ta init`, `ta run`, or `ta goal start`), TA displays its terms of use and asks you to accept them. Acceptance is recorded at `~/.config/ta/accepted_terms` and is not asked again unless the terms change.

Read-only commands (`ta plan list`, `ta draft view`, `ta goal list`, `ta stats`, etc.) never require acceptance and work immediately after installation.

**Interactive terminals** — TA prints the terms and prompts `[y/N]`:

```
$ ta run "Fix the login bug"
Trusted Autonomy — Terms of Use
================================
...
Do you accept these terms? [y/N] y

Terms accepted. You can now use ta.
```

**CI / headless environments** — pre-accept with `--yes` before running any workflow:

```bash
# Accept terms non-interactively (install scripts, CI pipelines)
ta accept-terms --yes

# Then run as normal
ta run "task title"
```

**Other useful commands:**

```bash
# View the full terms text
ta view-terms

# Check acceptance status (current or stale)
ta terms-status

# Accept interactively in a terminal session
ta accept-terms
```

If the terms change in a future release, TA prompts once more on the next mutating command.

### Agent Terms Consent

> **Planned for v0.10.18.4** — not yet implemented.

When using AI agents (like Claude Code or Codex), TA requires explicit consent for each agent's terms of service. This replaces the previous behavior where the daemon silently passed `--accept-terms` on the user's behalf.

```bash
# View an agent's terms summary
ta terms show claude-code

# Accept an agent's terms (interactive prompt)
ta terms accept claude-code

# Check consent status for all agents
ta terms status
```

Consent is stored per-project in `.ta/consent.json` and tracked per-agent and per-version. When an agent's terms version changes, `ta shell` will prompt you to re-accept before dispatching goals.

### Live Agent Output in Shell

> **Planned for v0.10.18.4** — not yet implemented.

When `ta shell` dispatches a goal, the daemon now runs the agent in headless mode with streaming output. For Claude Code, this uses `--output-format stream-json` to stream rich progress (text output, tool calls, results) to the shell TUI in real time.

Background commands emit a completion bookend when they finish:
- Success: `✓ <command> completed`
- Failure: `✗ <command> failed (exit N)` with the last 10 lines of stderr

Agent-specific streaming arguments can be configured in YAML agent configs using the `headless_args` field:

```yaml
# .ta/agents/claude-code.yaml
command: claude
args_template: ["{prompt}"]
headless_args: ["--output-format", "stream-json"]
```

### Agent Output Schemas

TA uses YAML schema files to parse agent output. Each agent can define its own output format — what JSON fields contain text, tool use, model names, and which events to suppress. This replaces hardcoded parsers with a configurable, extensible system.

**Schema resolution order** (first match wins):

1. **Project-local**: `.ta/agents/output-schemas/<agent-name>.yaml`
2. **User-global**: `~/.config/ta/agents/output-schemas/<agent-name>.yaml`
3. **Embedded defaults**: Ships with the `ta` binary (claude-code, claude-code-v1, codex)
4. **Passthrough**: If no schema matches, raw output is shown as-is

**Built-in schemas**: `claude-code` (current Claude Code format), `claude-code-v1` (legacy format), `codex` (OpenAI Codex CLI).

**Creating a custom schema** for a new agent:

```yaml
# .ta/agents/output-schemas/my-agent.yaml
agent: my-agent
schema_version: 1
format: stream-json

# Paths to extract model name from any JSON event.
model_paths:
  - message.model
  - model

# Events to suppress (no display).
suppress:
  - ping
  - heartbeat

extractors:
  # Extract text from assistant messages.
  - type_match: [assistant]
    output: text
    paths:
      - message.content
      - content
    content_type_filter: text   # Only collect items with "type":"text"

  # Extract streaming text chunks.
  - type_match: [content_block_delta]
    output: text
    paths:
      - delta.text

  # Show tool invocations.
  - type_match: [tool_use]
    output: tool_use
    paths:
      - name
```

**Path syntax**: Dotted paths navigate JSON objects (`message.model`). Array iteration uses `[]` suffix (`content[].text` iterates an array and extracts `text` from each item). The first non-null match in the `paths` list is used.

### Project Setup

Use `ta setup` to configure TA for an existing project interactively.

```bash
# Full wizard — auto-detects project type, generates all config
ta setup wizard

# Refine a single section
ta setup refine policy
ta setup refine memory
ta setup refine agents

# Show resolved configuration
ta setup show
```

The wizard detects your project type (Rust, TypeScript, Python, Go, or generic) and generates appropriate `.ta/` configuration files: `workflow.toml`, `memory.toml`, `policy.yaml`, agent YAML, and channel config.

Use `ta setup refine <section>` to update one config file at a time. Available sections: `workflow`, `memory`, `policy`, `agents`, `channels`.

```bash
# Resolve and install plugins from .ta/project.toml
ta setup resolve

# CI mode — fails hard on any missing plugin or env var
ta setup resolve --ci

# Show plugins section (installed vs required)
ta setup show --section plugins
```

### Conversational Project Bootstrapping (`ta new`)

Create a new project through an interactive conversation with a planner agent. The agent asks about your goals, proposes a development plan, and generates a project scaffold with a PLAN.md.

```bash
# Start an interactive bootstrapping session
ta new run --name my-project

# Use a project template (rust-cli, rust-lib, ts-api, ts-app, python-cli, python-api, go-service, generic)
ta new run --name my-project --template rust-cli

# Seed from a written description (PRD, spec, brief)
ta new run --name my-project --from docs/brief.md

# Specify a version schema for the plan
ta new run --name my-project --version-schema calver

# Create in a specific directory
ta new run --name my-project --output-dir ~/projects

# Non-interactive mode (scaffold only, no agent conversation)
ta new run --name my-project --template rust-cli --non-interactive

# List available templates and version schemas
ta new templates
ta new version-schemas
```

The agent generates language-specific project scaffolds (Cargo.toml, package.json, pyproject.toml, etc.), initializes the `.ta/` workspace, and produces a PLAN.md with versioned development phases. After creation, it offers to start the first goal.

The daemon also exposes `POST /api/project/new` for remote bootstrapping from Discord, Slack, or email channel interfaces.

### Project Initialization

Use `ta init` to bootstrap a new TA-managed project. When run with no flags, it asks a few questions and handles everything automatically:

```bash
$ ta init run

? Project name: cinepipe
? Template [python-ml]:
? VCS: (auto-detected: git) ✓
? Create GitHub remote? [Y/n] Y
? Org/name [org/repo]: amplifiedxai/cinepipe

TA project initialized successfully!
  .ta/workflow.toml      -- workflow configuration
  .ta/memory.toml        -- memory key schema and backend
  .ta/policy.yaml        -- security policy
  .ta/project.toml       -- project version (0.1.0-alpha)
  .gitignore             -- TA local-state entries added

Next: generate your project plan
  ta plan new "description of your project"
  ta plan new --file product-spec.md
```

For scripted or CI use, all prompts can be bypassed with flags:

```bash
ta init run --template python-ml --vcs git --remote github.com/org/repo --non-interactive
```

```bash
# Auto-detect project type (default behavior)
ta init run

# Use a specific template
ta init run --template rust-workspace

# Non-interactive (CI / scripted)
ta init run --template generic --non-interactive

# List available templates
ta init templates
```

Available templates: `rust-workspace`, `typescript-monorepo`, `python-ml`, `go-service`, `generic`.

`ta init run` automatically:
- Detects your VCS (git / perforce) and runs `ta setup vcs` to write the correct ignore entries
- Writes `.vscode/settings.json` with `files.exclude` and `search.exclude` entries for all TA runtime directories (see [IDE Integration](#ide-integration))
- Creates `.ta/project.toml` with `version = "0.1.0-alpha"` as the starting point for semver tracking
- Optionally creates a GitHub remote via `gh repo create` (requires `gh` CLI)

Each template generates:
- `CLAUDE.md` — agent instructions tailored to the project type (build command, verify steps, git rules)
- `.ta/workflow.toml` — workflow defaults for the project type
- `.ta/memory.toml` — key schema and backend config
- `.ta/policy.yaml` — starter policy with appropriate security level
- `.ta/agents/claude-code.yaml` — agent config with bounded actions
- `.taignore` — exclude patterns for the language/framework
- `.ta/constitutions/` — starter constitutions for common task types
- Seeded memory entries from project structure (e.g., Cargo.toml workspace members → `arch:module-map`)

`ta init` reads existing project files and tailors config to the actual structure — not just generic templates.

#### CLAUDE.md generation

`ta init` writes a `CLAUDE.md` to the project root containing the build command, verify steps (the same commands configured in `.ta/workflow.toml`), git branching rules, and project-specific conventions. Agents running under TA pick this file up automatically — it tells them exactly how to build and verify before submitting a draft.

```bash
# First init — CLAUDE.md created alongside .ta/ config
ta init run --template rust-workspace

# Re-running on an already-configured project — CLAUDE.md created if missing, everything else unchanged
ta init run

# Regenerate CLAUDE.md from scratch (e.g., after changing template)
ta init run --overwrite
```

If `CLAUDE.md` already exists, `ta init run` leaves it untouched and prints:
```
  CLAUDE.md already exists — skipping (use --overwrite to replace)
```

Edit the generated `CLAUDE.md` to add project-specific rules (protected files, code style, reviewer names) — the generated sections are a starting point, not a locked-down template.

### IDE Integration

TA runtime directories (`.ta/staging/`, `.ta/goals/`, `.ta/sessions/`, etc.) contain staging copies of the entire workspace, JSONL event logs, and lock files. Without exclusion, IDE indexers treat these as source files — every symbol appears twice, search results show staging artifacts, and autocomplete slows down.

#### VS Code

`ta init run` automatically writes `.vscode/settings.json` with `files.exclude` and `search.exclude` entries for all TA runtime directories:

```json
{
  "files.exclude": {
    ".ta/staging/": true,
    ".ta/goals/": true,
    ".ta/sessions/": true,
    ".ta/store/": true,
    ".ta/memory/": true
  },
  "search.exclude": {
    ".ta/staging/": true,
    ".ta/goals/": true
  }
}
```

The merge is non-destructive — your existing `files.exclude` and `search.exclude` entries are preserved. If you add VS Code to a project after `ta init`, run:

```bash
ta doctor --fix
# [warn] .vscode/settings.json is missing N TA runtime exclude(s)
#   Apply fix? [y/N]: y
#   ✓ Updated .vscode/settings.json with TA runtime excludes
```

#### JetBrains (IntelliJ IDEA, CLion, RustRover, PyCharm)

The **Trusted Autonomy** JetBrains plugin registers a `DirectoryIndexExcludePolicy` that dynamically excludes all `.ta/` runtime directories at IDE startup. No `.idea/` file changes are needed — the policy applies automatically to any project where the plugin is installed and the `.ta/` directory exists.

Install from the JetBrains Marketplace: search for "Trusted Autonomy".

#### Community editor plugins (Zed, Helix, Neovim, Nova, Cursor, and others)

`ta init` writes `.ta/ide-excludes.json` — a machine-readable manifest that lists every TA runtime directory that should be excluded from file search and symbol indexing:

```json
{
  "version": 1,
  "ta_dir": ".ta",
  "dirs": ["staging/", "goals/", "sessions/", "store/", "backups/", "memory/",
           "events/", "interactions/", "pr_packages/", "review/", "heartbeats/",
           "workflow-runs/", "advisor-notes/", "draft-build-ctx/", "link-cache/"]
}
```

**To add TA index exclusion support for any editor**: read `.ta/ide-excludes.json`. The `dirs` array lists paths relative to the `.ta/` directory that should be excluded from file search and symbol indexing. The file is regenerated by `ta init` and `ta doctor --fix`, so it stays current after TA upgrades — no fork or Rust knowledge required.

The JetBrains plugin is the reference implementation: it reads this file at IDE startup and falls back to a hardcoded list for projects that have not yet been re-initialized. See [`plugins/jetbrains-ta/src/main/kotlin/com/trustedautonomy/ta/TaDirectoryIndexExcludePolicy.kt`](../plugins/jetbrains-ta/src/main/kotlin/com/trustedautonomy/ta/TaDirectoryIndexExcludePolicy.kt).

The manifest is machine-local and gitignored (`ta setup vcs` adds `.ta/ide-excludes.json` to `.gitignore`). Run `ta doctor --fix` after upgrading TA to refresh it:

```
[warn] IDE manifest  .ta/ide-excludes.json is out of date — 1 dir(s) missing: link-cache/
       run `ta doctor --fix` to regenerate the manifest
```

#### `ta doctor` check

`ta doctor` includes an "IDE exclusions" check. If `.vscode/` exists and `settings.json` is missing TA entries, it emits:

```
[warn] IDE exclusions  .vscode/settings.json is missing 34 TA runtime exclude(s) — IDE may index staging dirs
       run `ta doctor --fix` to add the missing entries to .vscode/settings.json
```

Run `ta doctor --fix` to apply the fix interactively, or `ta doctor --fix --yes` to apply without prompts.

### Generating a Project Plan

After `ta init`, generate a phased development plan with `ta plan new`. This is the project's first agent-run: the agent reads your input, produces a structured PLAN.md, and the result enters the draft review queue.

```bash
# From a short description (single agent pass):
ta plan new "Orchestrates ComfyUI for AI cinematic rendering — LoRA loading, batch pipeline, output validation"

# From a product specification document:
ta plan new --file docs/product-spec.md

# From stdin (pipe a document):
cat requirements.md | ta plan new --stdin

# With BMAD planning roles (recommended for larger/complex projects):
ta plan new --file docs/spec.md --framework bmad
```

After the agent session completes, review and apply the generated plan:

```bash
ta draft view        # see the proposed PLAN.md
ta draft approve <id>  # apply it to your project
```

`ta plan new` also works on existing projects to regenerate or extend a plan from an updated spec.

**`--framework` options:**
- `default` — single optimised agent pass (good for most projects)
- `bmad` — BMAD planning roles (Analyst → Architect → Product Manager) for richer phase decomposition on larger projects

When `.ta/bmad.toml` exists (created automatically by game-engine templates), `bmad` is the default framework.

### Add TA to an Existing Project

If you have an existing codebase and want to add TA governance:

```bash
# Auto-detect project type and installed agent frameworks
ta init run --detect

# Or use the setup wizard for more control
ta setup wizard
```

Both commands detect your project type (Rust, TypeScript, Python, Go) and scan for installed agent frameworks on your PATH. They generate appropriate `.ta/` configuration files.

**What TA creates:**
- `.ta/workflow.toml` — auto-capture settings for memory
- `.ta/memory.toml` — key schema tuned to your project type
- `.ta/policy.yaml` — starter security policy (checkpoint mode)
- `.ta/agents/<framework>.yaml` — agent launch config for each detected framework
- `.taignore` — exclude patterns for your language/framework

**What you provide:**
- Your project's source code (TA reads but doesn't modify existing files during setup)
- A `PLAN.md` if you want plan-linked goals (optional)

**Framework-specific notes:**
- **Ollama**: Requires a running Ollama server (`ollama serve`). Configure model in `.ta/agents/ollama.yaml`.
- **LangChain / LangGraph**: Requires Python environment with packages installed (`pip install langchain langchain-cli` or `pip install langgraph langgraph-cli`).
- **BMAD-METHOD**: Wraps another runtime (typically Claude Code). No separate install needed beyond the wrapped agent.

### Framework Registry

TA ships a built-in registry of known agent frameworks. During `ta init` and `ta setup wizard`, TA checks which frameworks are installed on your PATH and generates agent configs automatically.

**Supported frameworks:**

| Framework | Command | Runtime |
|-----------|---------|---------|
| Claude Code | `claude` | native-cli |
| Codex | `codex` | native-cli |
| Ollama | `ollama` | native-cli |
| LangChain | `langchain` | python |
| LangGraph | `langgraph` | python |
| BMAD-METHOD | *(methodology)* | wraps another runtime |
| Claude Flow | `claude-flow` | native-cli |

**Override the registry** by placing a `frameworks.toml` at `.ta/frameworks.toml` (project-level) or `~/.config/ta/frameworks.toml` (user-level). Project overrides take priority.

```toml
[frameworks.my-agent]
name = "My Custom Agent"
description = "A custom agent framework"
homepage = "https://example.com"
install = "npm install -g my-agent"
detect = ["my-agent"]
agent_config = "my-agent.yaml"
runtime = "native-cli"
```

After adding a custom framework, run `ta setup refine agents` to generate its agent config.

### Using TA with BMAD-METHOD

[BMAD-METHOD](https://github.com/bmad-method) is a structured AI-assisted development methodology that uses persona-based agents (Analyst, Product Manager, Architect, Developer, QA) to guide work through defined phases. BMAD wraps an underlying agent runtime — typically Claude Code — so no separate install is needed beyond `claude`.

TA governs BMAD goals the same way it governs any other agent: staging, draft review, and human approval before any change reaches your codebase. BMAD's structured phases map naturally onto TA's plan phases.

#### Setup

```bash
# 1. Initialize TA for your project (detects Claude Code, which BMAD uses)
ta init run --detect

# 2. TA generates .ta/agents/claude-code.yaml — BMAD uses the same runtime.
#    Optionally create a named BMAD agent config for clarity:
ta setup refine agents
```

When prompted during `ta setup refine agents`, select "Claude Code" as the runtime. You can rename the generated config to `bmad.yaml` and set a distinct display name:

```yaml
# .ta/agents/bmad.yaml
name: BMAD
display_name: "BMAD-METHOD Agent"
runtime: claude-code
launch:
  command: claude
  args: []
description: "Persona-driven development via BMAD-METHOD"
```

#### Running a BMAD goal

BMAD goals work like any TA goal. Pass your BMAD prompt (persona + task) as the goal title or via a context file:

```bash
# Start a goal with a BMAD persona prompt
ta run "As the Architect persona: design the authentication module for this service" \
  --agent bmad \
  --phase v0.13.2

# Or run interactively — BMAD personas work naturally in ta shell
ta shell
ta> run "As the PM persona: create a PRD for the new notification system"
```

TA stages the agent's output, builds a draft, and routes it for your review — regardless of which persona produced it.

#### Mapping BMAD phases to TA plan phases

BMAD's methodology phases (Discovery → Architecture → Implementation → QA) map well onto TA plan phases. You can link each BMAD phase run to its corresponding plan entry:

```bash
# Analyst phase
ta run "As the Analyst: define requirements for v0.13.7 goal workflows" --phase v0.13.7

# Architect phase
ta run "As the Architect: design the workflow DAG structure for v0.13.7" --phase v0.13.7

# Developer phase
ta run "As the Developer: implement the workflow engine described in the architect draft" --phase v0.13.7
```

Each run produces a separate draft. You review and apply them in sequence. The draft chain (`--follow-up`) links the implementation draft back to the architecture draft so the full reasoning is traceable.

#### BMAD + ta shell (recommended)

Running BMAD personas interactively in `ta shell` lets you guide the persona conversation and approve drafts without leaving the shell:

```bash
ta shell

ta> run "As the PM persona: write a one-page brief for X feature" --agent bmad
# ... agent works, draft produced ...
ta> draft view latest
ta> draft approve latest
```

#### Notes

- BMAD requires no special TA configuration beyond a Claude Code agent entry — the methodology is in the prompts, not the runtime.
- If your BMAD workflow produces multiple artifacts across personas, use `--follow-up` to chain them into a single reviewable draft thread.
- BMAD's QA persona pairs well with TA's `[validate]` commands in `constitution.toml` — the QA persona writes the tests, and TA's validation gate runs them before the draft is built.

### Governed Workflow

> **Before you start**: Make sure TA is configured for your project. Run `ta install` to open the setup wizard, or `ta doctor` to check your current configuration. The wizard handles API keys, VCS credentials, and project setup without any YAML editing.

The **governed workflow** is the canonical safe autonomous coding loop built into TA. It runs a goal through a five-stage governance sequence — agent work, independent review, human gate, apply, and PR sync — as a single composable command.

```
ta workflow run governed-goal --goal "Fix the auth bug"
  │
  ├─ [1] run_goal      → ta run "<goal>" → draft ready
  │
  ├─ [2] review_draft  → reviewer agent reads draft artifacts,
  │                       writes verdict.json
  │
  ├─ [3] human_gate    → verdict=approve → proceed automatically
  │                      verdict=flag    → prompt human [y/N]
  │                      verdict=reject  → deny draft, stop
  │
  ├─ [4] apply_draft   → ta draft apply --git-commit
  │
  └─ [5] pr_sync       → polls gh pr view until merged/closed
```

#### Running the governed workflow

```bash
# Run a goal through the full governance loop
ta workflow run governed-goal --goal "Fix the auth bug"

# See the stage graph without running anything
ta workflow run governed-goal --goal "..." --dry-run

# Resume after a human_gate pause or failure
ta workflow run governed-goal --goal "..." --resume <run-id>

# Check the status of a running or completed workflow
ta workflow status
ta workflow status <run-id>
```

Progress streams to stdout as each stage completes:

```
Started workflow run: a3f7bc12
  Workflow: governed-goal
  Goal:     Fix the auth bug

━━━ Stage: run_goal ━━━
  Running: ta run "Fix the auth bug" --agent claude-code --headless
  [run_goal] completed in 183s — draft a3f7bc12

━━━ Stage: review_draft ━━━
  Spawning reviewer agent (claude-code) for draft a3f7bc12
  [review_draft] completed in 47s — verdict=approve, confidence=92%, findings=0

━━━ Stage: human_gate ━━━
  [human_gate] completed in 0s — verdict=approve — proceeding

━━━ Stage: apply_draft ━━━
  [apply_draft] completed in 3s — applied, PR: https://github.com/…/pull/42

━━━ Stage: pr_sync ━━━
  Polling PR: https://github.com/…/pull/42
  PR merged — goal state updated (GoalSynced)
  [pr_sync] completed in 240s — PR merged after 240s

Workflow 'governed-goal' completed successfully.
  Run ID: a3f7bc12
  PR:     https://github.com/…/pull/42

Audit trail: ta audit export --workflow-run a3f7bc12
```

#### Human gate

When the reviewer flags issues, the gate pauses and prompts:

```
Reviewer flagged issues (confidence 72%):
  - Missing test coverage for the new API endpoint
  - No rollback path documented

Reviewer flagged issues — apply anyway? [y/N]:
```

Answering **y** overrides the flag and proceeds to apply. Answering **n** (or Enter) denies the draft and stops the workflow.

When the reviewer rejects outright, the draft is automatically denied and the workflow stops with a clear error message listing the findings.

#### Reviewer resilience

The reviewer agent reads the draft package directly — it does **not** need access to the staging workspace directory. The draft's change summary, artifact list, and decision log are embedded in the reviewer prompt. This means:

- The reviewer works correctly even if staging has been cleaned up by GC.
- The reviewer marks `Failed` only if it produces no `verdict.json` — not on staging absence.
- If staging is available, the reviewer may use `ta_fs_read` for additional context but will proceed without it.

Reviewer goals with the title `"Review draft <id> for governed workflow"` are system artifacts. If such a goal appears as Failed in `ta status`, it is only shown as URGENT if the associated draft has not yet been reviewed — not if the draft was already Applied or Denied.

#### Customising the workflow

Copy the built-in template to your project to customise it:

```bash
ta workflow new my-governed-goal --from governed-goal
# Creates: .ta/workflows/my-governed-goal.toml
```

Key configuration knobs in the TOML:

```toml
[workflow.config]
reviewer_agent = "claude-code"    # Agent used for review_draft
gate_on_verdict = "auto"          # auto | prompt | always
pr_poll_interval_secs = 120       # How often to poll PR status
sync_timeout_hours = 72           # Max wait time for PR merge
```

Run your customised workflow by name:

```bash
ta workflow run my-governed-goal --goal "Add rate limiting"
```

#### Viewing the audit trail

Every stage transition is recorded. Export the full audit trail for a workflow run:

```bash
ta audit export --workflow-run a3f7bc12
```

Output is JSON with `run_id`, `workflow_name`, `goal_title`, per-stage records, and an `audit_trail` array with `stage`, `agent`, `verdict`, `duration_secs`, and timestamp for each transition.

---

### Multi-Phase Workflows

TA supports two built-in strategies for iterating over pending plan phases — Mode A (PR per phase) and Mode B (milestone batch). Both are native workflows that replace `build_phases.sh`.

#### Mode A vs. Mode B

| | Mode A — `plan-build-phases` | Mode B — `plan-build-milestone` |
|---|---|---|
| **PR cadence** | One PR per phase | One PR for all phases |
| **Review cadence** | Per-phase review | Single milestone review |
| **VCS history** | Granular commits | Batch commit |
| **Best for** | Fine-grained traceability | Sprint batches, low-overhead builds |
| **Template** | `plan-build-phases.toml` | `plan-build-milestone.toml` |

#### Using Mode A (PR per phase)

```bash
# Run all pending phases, one PR each
ta workflow run plan-build-phases --goal "Build all pending phases"

# Preview without executing
ta workflow run plan-build-phases --goal "..." --dry-run
```

Each iteration runs the full governed build cycle (agent goal → review → human gate → apply → PR merge → VCS sync) for one phase, then moves to the next.

#### Using Mode B (milestone batch)

```bash
# Accumulate all phases into one milestone draft
ta workflow run plan-build-milestone --goal "Sprint milestone"
```

Phase drafts are applied locally without per-phase PRs. After all phases complete, a `MilestoneDraft` is created, reviewed in one human gate, and submitted as a single PR.

#### Reviewing a Milestone Draft

When `kind = "aggregate_draft"` completes, the milestone is saved to `.ta/milestones/<id>.json`:

```bash
# Check which milestone was created
ta workflow status

# Inspect the milestone draft directly
cat .ta/milestones/<milestone-id>.json
```

The `ta workflow status` output shows milestone info under "Milestone drafts" when one has been created.

#### Workflow Loops & Sub-workflows

TA workflows support six step kinds for composable, looping execution: `plan_next`, `loop_next`, `workflow`, `goto`, `aggregate_draft`, `apply_draft_branch`, and `join`. Together they replace `build_phases.sh` with a VCS-agnostic native workflow.

#### Built-in: `plan-build-loop`

The `plan-build-loop` template iterates all pending plan phases through the `build` workflow:

```bash
# Run all pending plan phases (replaces ./build_phases.sh)
ta workflow run plan-build-loop --goal "Run all pending phases"

# Preview what would run without executing anything
ta workflow run plan-build-loop --goal "..." --dry-run

# Check status
ta workflow status
ta workflow status <run-id>
```

The loop runs until all phases in `PLAN.md` are marked done, or until `max_phases` (default 99) iterations have been completed. On each iteration it:

1. Calls `ta plan next` to find the next pending phase
2. Invokes the `build` workflow as a sub-workflow for that phase
3. Loops back to step 1

When a reviewer flags a draft and `stop_on_flag = true` (the default), the loop halts and requires manual resume.

#### Step kinds

**`kind = "plan_next"`** — Shells out to `ta plan next` and emits structured outputs:

```toml
[[stages]]
name = "plan_next"
kind = "plan_next"
description = "Get the next pending plan phase"
```

Outputs available to downstream stages as `{{plan_next.phase_id}}`, `{{plan_next.phase_title}}`, `{{plan_next.done}}`.

**`kind = "workflow"`** — Invokes another named workflow as a sub-workflow:

```toml
[[stages]]
name = "run_phase"
kind = "workflow"
workflow = "build"
goal = "{{plan_next.phase_id}} — {{plan_next.phase_title}}"
phase = "{{plan_next.phase_id}}"
condition = "!plan_next.done"
depends_on = ["plan_next"]
description = "Run the build workflow for the current phase"
```

The `goal` and `phase` fields support `{{stage_name.field}}` template interpolation from previous stage outputs. Sub-workflows are depth-limited to 5 levels.

**`kind = "goto"`** — Jumps to a target stage when a condition is true:

```toml
[[stages]]
name = "loop"
kind = "goto"
target = "plan_next"
condition = "!plan_next.done"
depends_on = ["run_phase"]
description = "Loop back when more phases remain"
```

When `condition` is false, the step falls through and the workflow ends normally.

**`kind = "loop_next"`** — Alias for `plan_next` that makes loop intent explicit. Produces the same `{phase_id, phase_title, done}` outputs and is interchangeable with `plan_next` in loop workflows:

```toml
[[stages]]
name = "next"
kind = "loop_next"
description = "Advance phase cursor"
```

**`kind = "apply_draft_branch"`** — Like `apply_draft` but targets a named branch instead of the default feature branch. Used in milestone mode to accumulate changes without per-phase PRs:

```toml
[[stages]]
name = "apply_local"
kind = "apply_draft_branch"
milestone_branch = "feature/milestone-build"
condition = "!plan_next.done"
description = "Apply draft to milestone branch"
```

If `milestone_branch` is not set, falls back to regular apply behavior.

**`kind = "aggregate_draft"`** — Collects `draft_id` values from stage outputs and creates a `MilestoneDraft`:

```toml
[[stages]]
name = "aggregate"
kind = "aggregate_draft"
source_stages = "all"       # "all" or comma-separated stage names
milestone_title = "Sprint milestone"
milestone_branch = "feature/milestone-build"
depends_on = ["loop"]
description = "Collect all phase drafts into a MilestoneDraft"
```

The milestone is saved to `.ta/milestones/<uuid>.json`. The `milestone_id` is emitted into `run.outputs["aggregate"]["milestone_id"]` for downstream stages.

**`kind = "join"`** — Synchronization point for parallel stage groups. Validates that all group members completed:

```toml
[[stages]]
name = "sync"
kind = "join"
join_group = "workers"
on_partial_failure = "continue"   # "continue" or omit (default: halt)
description = "Wait for parallel workers"
```

#### Parallel stage groups

Mark stages with `parallel_group` to declare that they belong to a concurrent group (future execution; currently runs sequentially):

```toml
[[stages]]
name = "worker_a"
parallel_group = "workers"
max_parallel = 3
description = "Parallel worker A"

[[stages]]
name = "worker_b"
parallel_group = "workers"
description = "Parallel worker B"
```

#### VCS sync after PR merge

The `pr_sync` stage automatically calls `git pull --ff-only` after detecting a merged PR to keep the local workspace in sync. If the sync fails, a warning is printed and the workflow continues — run `git pull` manually to recover.

#### Template interpolation

Stage fields (`goal`, `phase`, `condition`) support `{{stage_name.field}}` placeholders:

```toml
goal = "{{plan_next.phase_id}} — {{plan_next.phase_title}}"
```

Placeholders are resolved from the outputs of previously executed stages. Unresolved placeholders are left verbatim and cause a hard error if used in a `workflow` stage.

#### Condition expressions

The `condition` field supports three forms:

| Expression | Meaning |
|---|---|
| `!stage.field` | Boolean not — field must be `"true"` or `"false"` |
| `stage.field == "value"` | Equality check |
| `stage.field != "value"` | Inequality check |

For non-goto stages, a false condition skips the stage. For `goto` stages, a false condition falls through (ends the loop).

#### Sub-workflow status

When a `workflow` step completes, the child run ID is recorded and shown in `ta workflow status`:

```
Sub-workflow runs:
  [run_phase] stage='run_phase' workflow='build' child-run=b1c2d3e4
    ta workflow status b1c2d3e4
```

You can inspect the child run independently:

```bash
ta workflow status b1c2d3e4
```

#### Loop configuration

Configure loop behaviour in the workflow TOML:

```toml
[workflow.config]
max_phases = 99       # Halt with CHECKPOINT after this many iterations
stop_on_flag = true   # Stop if reviewer flags; require manual resume
```

When `max_phases` is reached, the workflow emits a clear CHECKPOINT message and stops. Resume with:

```bash
ta workflow run plan-build-loop --goal "Run all pending phases" --resume <run-id>
```

---

### Static Analysis

TA integrates first-class static analysis for Python, TypeScript, Rust, and Go. Tools are configured per-language in `.ta/workflow.toml`. The optional agent correction loop iterates on findings until the analyzer is clean or a limit is hit — all without manual intervention.

#### Configuration

Add `[analysis.<lang>]` blocks to `.ta/workflow.toml`:

```toml
[analysis.python]
tool = "mypy"            # or "pyright", "ruff check"
args = ["--strict"]
on_failure = "agent"     # "fail" | "warn" | "agent"
max_iterations = 3       # correction loop limit (default: 3)

[analysis.typescript]
tool = "pyright"
args = []
on_failure = "agent"

[analysis.rust]
tool = "cargo-clippy"
args = ["-D", "warnings"]
on_failure = "warn"      # clippy already runs in verify; warn is non-blocking

[analysis.go]
tool = "golangci-lint"
args = ["run"]
on_failure = "agent"
```

Language is auto-detected from workspace marker files (`Cargo.toml` → rust, `go.mod` → go, `pyproject.toml`/`requirements.txt` → python, `package.json` + `.ts` → typescript). Manual config always wins.

#### `on_failure` modes

| Value | Behaviour |
|-------|-----------|
| `fail` | Fail immediately and print the findings table (default) |
| `warn` | Log findings and continue — non-blocking |
| `agent` | Spawn a targeted fix agent and re-run until clean or `max_iterations` reached |

#### Running analysis manually

```bash
# Run the configured analyzer for the detected language
ta analysis run

# Override language
ta analysis run --lang python

# Trigger the agent correction loop — produces a draft for human review
ta analysis run --fix

# Use a specific agent for the fix loop
ta analysis run --fix --agent claude-code
```

`ta analysis run` prints a structured findings table. With `--fix`, it spawns a fix goal and produces a draft for review via the normal `ta draft view / approve / apply` workflow.

#### Correction loop behaviour

When `on_failure = "agent"`:

1. The analyzer runs and findings are parsed into a structured table.
2. A targeted fix goal is spawned with the findings, affected files, and a scope instruction ("fix only what the analyzer flagged").
3. After the agent applies fixes, the analyzer re-runs.
4. Steps 2–3 repeat until the analyzer is clean or `max_iterations` is exhausted.

When `max_iterations` is exhausted:

- `on_max_iterations = "warn"` (default): remaining findings are logged and the step continues.
- `on_max_iterations = "fail"`: the step fails with remaining findings listed.

```toml
[analysis.python]
tool = "mypy"
on_failure = "agent"
max_iterations = 5
on_max_iterations = "fail"   # block apply when iterations run out
```

#### As a governed workflow step

Add a `kind = "static_analysis"` stage to any governed workflow TOML:

```toml
[[stages]]
name = "lint"
kind = "static_analysis"
description = "Run mypy before the main goal"
# lang = "python"   # optional — auto-detected when absent
```

The stage reads `[analysis.<lang>]` from the project's `.ta/workflow.toml` and dispatches on `on_failure`. With `on_failure = "agent"`, it runs the full correction loop inline — all correction passes are applied before the workflow proceeds.

Example: static analysis as a pre-flight check before `run_goal`:

```toml
[[stages]]
name = "lint"
kind = "static_analysis"
description = "Ensure type checker passes before agent run"

[[stages]]
name = "run_goal"
description = "Run the agent goal"
depends_on = ["lint"]

[[stages]]
name = "review_draft"
description = "Review the draft"
depends_on = ["run_goal"]
```

#### Chaining in `plan-build-phases.toml`

```toml
[[stages]]
name = "static_check"
kind = "static_analysis"
description = "Language-aware static analysis"

[[stages]]
name = "run_phase"
kind = "workflow"
workflow = "build"
goal = "{{plan_next.phase_id}} — {{plan_next.phase_title}}"
phase = "{{plan_next.phase_id}}"
depends_on = ["static_check"]
```

#### Supported tools

| Language | Default tool | Output format |
|----------|-------------|---------------|
| Python | `mypy` | text (`file:line: severity: msg [code]`) |
| Python | `pyright` | JSON (`--outputjson`) |
| TypeScript | `pyright` | JSON (`--outputjson`) |
| TypeScript | `eslint` | JSON array |
| Rust | `cargo-clippy` | NDJSON (`--message-format json`) |
| Go | `golangci-lint` | JSON (`--out-format json`) |
| Any | custom tool | raw line capture |

TA injects the machine-readable output flags automatically (e.g. `--outputjson` for pyright, `--message-format json` for clippy) unless you already include them in `args`.

---

### Workflow Engine

TA includes a pluggable workflow engine for orchestrating multi-stage, multi-role workflows. Define stages, assign roles to agents, and let TA handle routing, verdict scoring, and human-in-the-loop interaction.

#### Quick start

```bash
# Scaffold a new workflow
ta workflow new my-workflow

# Scaffold from a built-in template
ta workflow new my-pipeline --from deploy-pipeline

# Validate before running
ta workflow validate .ta/workflows/my-workflow.yaml

# Start a workflow from a YAML definition
ta workflow start .ta/workflows/my-workflow.yaml

# Check status
ta workflow status <workflow-id>

# List active workflows
ta workflow list

# Browse available templates
ta workflow list --templates

# Cancel a workflow
ta workflow cancel <workflow-id>

# Show stage transitions and routing history
ta workflow history <workflow-id>
```

#### Artifact-Typed Workflows

Workflow stages can declare the artifact types they consume (`inputs`) and produce (`outputs`). The engine resolves the execution DAG automatically from type compatibility — no explicit `depends_on` needed when types match.

**Declaring inputs and outputs:**

```yaml
name: plan-implement-review
stages:
  - name: generate-plan
    roles: [planner]
    outputs: [PlanDocument]

  - name: implement-plan
    roles: [engineer]
    inputs: [PlanDocument]
    outputs: [DraftPackage]

  - name: review-draft
    roles: [reviewer]
    inputs: [DraftPackage]
    outputs: [ReviewVerdict]

roles:
  planner:
    agent: claude-code
    prompt: "Generate a structured plan."
  engineer:
    agent: claude-code
    prompt: "Implement the plan."
  reviewer:
    agent: claude-code
    prompt: "Review the implementation."
```

The engine automatically wires `generate-plan → implement-plan → review-draft` because the output types match the input types. No `depends_on` entries are needed.

**Built-in artifact types:**
- `GoalTitle` — short goal description string
- `PlanDocument` — structured plan with acceptance criteria
- `DraftPackage` — TA draft package ready for review
- `ReviewVerdict` — pass/fail/flag from a reviewer agent
- `AuditEntry` — audit ledger entry
- `ConstitutionReport` — constitution compliance review output
- `AgentMessage` — message emitted by or to an agent
- `FileArtifact` — file or diff artifact
- `TestResult` — test run results

Custom types: any unrecognized string (use `x-` prefix by convention, e.g. `x-my-artifact`).

**Visualising the DAG:**

```bash
# Print the resolved DAG as ASCII art
ta workflow graph .ta/workflows/my-workflow.yaml

# Emit Graphviz DOT format (pipe to dot for image)
ta workflow graph .ta/workflows/my-workflow.yaml --dot | dot -Tsvg > dag.svg
```

**Inspecting artifacts during a run:**

Artifacts are stored in `.ta/memory/workflow/<run-id>/<stage>/<ArtifactType>.json`. Inspect them with:

```bash
ta memory retrieve --key workflow/<run-id>/generate-plan/PlanDocument
```

**Resuming an interrupted workflow:**

If a workflow crashes mid-run, any stages that already wrote their outputs to the artifact store are automatically skipped on resume:

```bash
# Check which stages completed
ta workflow resume <run-id>

# Re-run the workflow — completed stages are skipped automatically
ta workflow run governed-goal --goal "..."
```

**Live status dashboard:**

```bash
# Watch artifact store and run state update in real time (Ctrl-C to exit)
ta workflow status --live <run-id>
```

**Validating type declarations:**

`ta workflow validate` warns on unresolved input types — stages that declare an input type for which no other stage produces an output:

```bash
ta workflow validate .ta/workflows/my-workflow.yaml
# Warning: stage 'implement-plan' declares input 'PlanDocument' but no stage produces it.
# Either add a stage that outputs 'PlanDocument' or pre-populate with:
#   ta memory store --key workflow/<run-id>/implement-plan/PlanDocument
```

#### Authoring a workflow end-to-end

Creating a custom workflow is a three-step process: scaffold the workflow, create any missing agent configs, then validate and run.

**Step 1: Scaffold a workflow.**

```bash
ta workflow new my-pipeline
```

This creates `.ta/workflows/my-pipeline.yaml` with annotated comments explaining every field. The default scaffold is a 2-stage build→review workflow. To start from a richer template:

```bash
ta workflow new my-pipeline --from deploy-pipeline
```

Available templates: `governed-goal`, `simple-review`, `security-audit`, `milestone-review`, `deploy-pipeline`, `plan-implement-review`, `autonomous-phase-loop`. Browse them with `ta workflow list --templates`.

**Step 2: Create missing agent configs.**

After scaffolding, TA checks which agents the workflow references and tells you which ones are missing:

```
Created workflow: .ta/workflows/my-pipeline.yaml

Missing agent configs (create them to complete setup):
  ta agent new claude-code --type developer
```

Each workflow role has an `agent:` field that points to a config file in `.ta/agents/`. TA guesses the right agent type from the role name (reviewer → auditor, planner → planner, etc.). Run the suggested commands:

```bash
ta agent new claude-code --type developer
```

This creates `.ta/agents/claude-code.yaml` with appropriate defaults for the agent type:

| Type | Security level | Permissions |
|------|---------------|-------------|
| `developer` | `checkpoint` | read, write, execute |
| `auditor` | `supervised` | read, list, search (read-only) |
| `planner` | `checkpoint` | read, list, search, plan |
| `orchestrator` | `checkpoint` | read, list, search, plan, delegate |

Edit the generated config to customize the command, args, and alignment for your project. Validate it:

```bash
ta agent validate .ta/agents/claude-code.yaml
```

This checks required fields, verifies the command exists on PATH, and warns on common misconfigurations (e.g., `injects_settings: true` without `injects_context_file: true`).

**Step 3: Validate and run.**

```bash
ta workflow validate .ta/workflows/my-pipeline.yaml
```

Validation checks:
- **Schema**: required fields, non-empty name, at least one stage
- **References**: every role used in a stage is defined in `roles:`
- **Dependencies**: no cycles, no references to undefined stages
- **Agents**: every `roles.*.agent` has a matching config in `.ta/agents/`
- **Verdict config**: valid threshold range, referenced roles exist

Even when the workflow is valid, the validator shows any remaining missing agent configs with ready-to-run commands. Once everything passes:

```bash
ta workflow start .ta/workflows/my-pipeline.yaml
```

#### Step-Based Workflows for Autonomous Loops

The standard stage-based workflow model runs linearly: stage A → stage B → stage C. For autonomous phase loops — where outcomes drive routing decisions — TA supports a _step-based_ model with explicit `on_*` routing keys.

**Five step types:**

| Type | What it does |
|------|-------------|
| `agent_review` | Invokes an advisor agent to review the latest draft. Routes on `Apply`, `Deny`, `Escalate`, or `PlanMod`. |
| `pr_monitor` | Polls `gh pr view` for CI status. Routes on `pass` (CI green), `fail` (check failed), or `timeout`. |
| `plan_check` | Invokes an architect agent to review upcoming plan phases. Routes on `modification` or `no_change`. |
| `sync_build` | Runs a sequence of named build steps (`git_pull`, `cargo_build`, `install_local`). Routes on `failure`. |
| `human_gate` | Non-blocking escalation point. In headless mode, emits `Escalate` without blocking the loop thread. |

**Creating the built-in autonomous phase loop:**

```bash
ta workflow init autonomous-phase-loop
# → creates .ta/workflows/autonomous-phase-loop.yaml
```

Or scaffold one from the template:

```bash
ta workflow new my-loop --from autonomous-phase-loop
```

**Example step workflow YAML:**

```yaml
name: autonomous-phase-loop
initial_step: agent_review

steps:
  agent_review:
    type: agent_review
    role: reviewer
    draft: latest
    timeout: 30m
    on_apply: pr_monitor      # draft approved → watch CI
    on_deny: human_gate       # draft denied → escalate
    on_escalate: human_gate
    on_plan_mod: plan_check   # plan change proposed → check phases
    on_timeout: human_gate

  pr_monitor:
    type: pr_monitor
    wait_for: ci_pass
    timeout: 60m
    on_pass: [merge, sync_build]  # sequence: merge then rebuild
    on_fail: human_gate
    on_timeout: human_gate

  merge:
    type: sync_build
    steps: [git_pull]
    on_failure: human_gate

  sync_build:
    type: sync_build
    steps: [cargo_build, install_local]
    on_failure: human_gate

  plan_check:
    type: plan_check
    agent_role: architect
    check_phases: next_3
    on_modification: human_gate
    on_no_change: done

  done:
    type: sync_build
    steps: []

  human_gate:
    type: human_gate
    message: "{{escalation.question}}"
    options: [apply, deny, modify]
```

**Validating a step workflow:**

```bash
ta workflow validate .ta/workflows/autonomous-phase-loop.yaml
```

The validator checks:
- `initial_step` exists in the steps map
- All `on_*` targets reference defined steps (including sequences)
- No static cycles reachable from `initial_step`
- Blocking steps (`agent_review`, `pr_monitor`, `human_gate`) have `on_timeout` configured — warns if missing
- Unreachable steps (warning only)

**Headless escalation:** In autonomous/headless contexts, `human_gate` steps do not block the loop. Instead they fire an `Escalate` action and the loop suspends at that step until a human response is received via `ta workflow resume`.

#### Managing agents and workflows

```bash
# List configured agents
ta agent list

# List active workflows
ta workflow list

# Browse agent templates
ta agent list --templates

# Browse workflow templates
ta workflow list --templates
```

#### Version schema templates

Pre-built version schemas in `templates/version-schemas/`:

```bash
# Copy a version schema to your project
cp templates/version-schemas/semver.yaml .ta/version-schema.yaml
```

| Schema | Format | Use case |
|--------|--------|----------|
| `semver.yaml` | MAJOR.MINOR.PATCH-pre | Standard semantic versioning |
| `calver.yaml` | YYYY.MM.PATCH | Calendar-based releases |
| `sprint.yaml` | sprint-N.iteration | Agile sprint cycles |
| `milestone.yaml` | vN.phase | Simple milestone tracking |

#### Workflow YAML format

```yaml
name: my-workflow
stages:
  - name: build
    roles: [engineer]
  - name: review
    depends_on: [build]
    roles: [reviewer]
    review:
      pass_threshold: 0.7
      required_pass: [security-reviewer]
    on_fail:
      route_to: build
      max_retries: 3
    await_human: on_fail    # always | never | on_fail

roles:
  engineer:
    agent: claude-code
    prompt: "Build the feature described in the goal"
  reviewer:
    agent: claude-code
    prompt: "Review the implementation for correctness and security"

verdict:
  pass_threshold: 0.7
  required_pass: [security-reviewer]
  scorer:
    agent: claude-code
    prompt: |
      Synthesize review verdicts into an aggregate assessment.
      Weight security findings 2x.
```

**Stages** execute in dependency order (topological sort). Each stage assigns one or more roles. When a stage completes, verdicts are scored and the engine decides: proceed, route back, complete, or pause for human input.

**Verdict scoring** aggregates findings from all roles. Findings have severity levels (critical, major, minor) that affect the aggregate score. Required roles must pass for the overall verdict to pass.

**Failure routing** sends work back to an earlier stage with feedback from the review. `max_retries` prevents infinite loops.

#### Interactive workflow prompts

When a stage has `await_human: always` or `await_human: on_fail` (and the verdict fails), the workflow pauses and presents options in `ta shell`:

```
[workflow] Review stage paused — 2 findings need attention:
  1. Security: SQL injection risk (critical)
  2. Style: Inconsistent error format (minor)

Options: [1] proceed  [2] revise  [3] cancel
workflow> _
```

Respond via the daemon API:

```bash
# POST /api/workflow/:id/input
curl -X POST http://localhost:3001/api/workflow/<id>/input \
  -H 'Content-Type: application/json' \
  -d '{"decision": "proceed", "feedback": "Accepted with minor issue noted"}'
```

Valid decisions: `proceed`, `revise`, `cancel`.

#### Built-in templates

TA ships three workflow templates:

| Template | Stages | Use case |
|----------|--------|----------|
| `simple-review.yaml` | build → review | Quick build-and-review cycle |
| `milestone-review.yaml` | plan → build → review → approval | Full milestone with scorer |
| `security-audit.yaml` | scan → review → remediate | Security-focused audit |

Role definitions are in `templates/workflows/roles/` (engineer, reviewer, security-reviewer, planner, pm).

#### Framework adapters

For LangGraph or CrewAI users, TA ships adapter scripts that bridge the JSON-over-stdio protocol:

```bash
# LangGraph adapter
python templates/workflows/adapters/langraph_adapter.py

# CrewAI adapter
python templates/workflows/adapters/crewai_adapter.py
```

Configure a process-based engine in `.ta/config.yaml`:

```yaml
workflow:
  engine: process
  command: "python templates/workflows/adapters/langraph_adapter.py"
  args: []
  timeout_secs: 30
```

The process engine spawns the configured command and communicates via newline-delimited JSON on stdin/stdout. The engine process stays alive for the lifetime of the workflow and receives `start`, `stage_completed`, `status`, `cancel`, and `inject_feedback` messages. See `crates/ta-workflow/src/process_engine.rs` for the full protocol specification.

#### MCP tool

Orchestrator agents can manage workflows via the `ta_workflow` MCP tool:

```json
{"action": "start", "definition_path": "templates/workflows/simple-review.yaml"}
{"action": "status", "workflow_id": "abc-123"}
{"action": "list"}
{"action": "cancel", "workflow_id": "abc-123"}
{"action": "history", "workflow_id": "abc-123"}
```

### Creating Custom Workflows

You can define project-specific workflows as YAML files in `.ta/workflows/`. A workflow is an ordered pipeline of stages, each assigned to agent roles, with optional review gates and failure routing.

#### Step-by-step

1. Create the workflow file:

```yaml
# .ta/workflows/deploy.yaml
name: deploy
stages:
  - name: build
    roles: [engineer]
  - name: test
    depends_on: [build]
    roles: [tester]
  - name: review
    depends_on: [test]
    roles: [reviewer]
    review:
      reviewers: [security-reviewer]
      require_all: true
    on_fail:
      route_to: build
      max_retries: 2
    await_human: on_fail
  - name: deploy
    depends_on: [review]
    roles: [engineer]

roles:
  engineer:
    agent: claude-code
    prompt: "Build and deploy the feature"
  tester:
    agent: claude-code
    prompt: "Write and run tests for the implementation"
  reviewer:
    agent: claude-code
    prompt: "Review the code for correctness and security"
  security-reviewer:
    agent: claude-code
    prompt: "Audit for OWASP Top 10 vulnerabilities"

verdict:
  pass_threshold: 0.8
  required_pass: [security-reviewer]
```

2. Run it:

```bash
ta workflow start .ta/workflows/deploy.yaml
```

#### Workflow YAML reference

**Stages:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `name` | string | yes | Unique stage identifier |
| `depends_on` | string[] | no | Stages that must complete first (topological sort) |
| `roles` | string[] | no | Roles that execute in parallel within this stage |
| `then` | string[] | no | Roles that execute sequentially after parallel roles |
| `review` | object | no | Review gate configuration |
| `on_fail` | object | no | Where to route on review failure |
| `await_human` | string | no | `always`, `never` (default), or `on_fail` |

**Roles:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `agent` | string | yes | Agent config name (e.g., `claude-code`, `codex`, or custom) |
| `prompt` | string | no | System prompt for this role |
| `constitution` | string | no | Path to constitution YAML |
| `framework` | string | no | Override framework detection |

**Review:**

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `reviewers` | string[] | `[]` | Roles that perform the review |
| `require_all` | bool | `true` | All reviewers must pass (vs any one) |

**Failure routing:**

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `route_to` | string | — | Stage to retry |
| `max_retries` | int | `3` | Maximum retries before workflow fails |

**Verdict scoring:**

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `pass_threshold` | float | `0.7` | Minimum aggregate score (0.0–1.0) |
| `required_pass` | string[] | `[]` | Roles that must pass regardless of aggregate |
| `scorer.agent` | string | — | Agent that synthesizes review verdicts |
| `scorer.prompt` | string | — | System prompt for the scorer |

#### Example workflows

**Code review pipeline** — build, then parallel code review + security review:

```yaml
name: code-review
stages:
  - name: implement
    roles: [engineer]
  - name: review
    depends_on: [implement]
    roles: [code-reviewer, security-reviewer]
    review:
      reviewers: [code-reviewer, security-reviewer]
    on_fail:
      route_to: implement
      max_retries: 2
roles:
  engineer:
    agent: claude-code
    prompt: "Implement the feature"
  code-reviewer:
    agent: claude-code
    prompt: "Review for correctness, readability, and test coverage"
  security-reviewer:
    agent: claude-code
    prompt: "Audit for security vulnerabilities (OWASP Top 10)"
```

**Multi-stage with human gate** — plan, build, review with mandatory human approval:

```yaml
name: milestone
stages:
  - name: plan
    roles: [planner]
    await_human: always
  - name: build
    depends_on: [plan]
    roles: [engineer]
  - name: review
    depends_on: [build]
    roles: [reviewer]
    await_human: always
roles:
  planner:
    agent: claude-code
    prompt: "Break the goal into implementation steps"
  engineer:
    agent: claude-code
    prompt: "Implement the plan"
  reviewer:
    agent: claude-code
    prompt: "Review the implementation"
```

### Multi-Agent Consensus Review

**The consensus algorithms are a standalone crate.** As of v0.17.10, the Raft/Paxos/weighted-average aggregation below lives in [`Trusted-Autonomy/consensus-panel`](https://github.com/Trusted-Autonomy/consensus-panel), a public, dependency-light Rust crate — TA's own `ta-workflow` depends on it rather than carrying an in-tree copy. It ships an optional `decision-gate` feature that bridges a `ConsensusResult` into [`decision-gate`](https://github.com/Trusted-Autonomy/decision-gate)'s `Commit`/`Reject`/`Rework`/`Escalate` policy gate — the same pipeline TA uses internally. Reach for it directly if you need N-reviewer score aggregation outside TA — see the crate's README for the full API and the honest-limits section on what it deliberately doesn't decide for you.

The `code-review-consensus` workflow runs a panel of specialist agents in parallel — architect, security, principal engineer, and PM — and aggregates their scores into a single readiness score. Apply is blocked when the score falls below a configurable threshold.

#### Running a consensus review

```bash
ta workflow run code-review-consensus --goal "Add rate limiting to the auth endpoint"
```

Live status shows each reviewer as it completes:

```
[1/4] architect_review  ✓  score=0.88
[2/4] security_review   ✓  score=0.72
[3/4] principal_review  ✓  score=0.85
[4/4] pm_review         ✓  score=0.90
[Raft] Committed log entry 4/4 (majority: 3), score=0.83, threshold=0.75, proceed=true
Consensus: PROCEED  score=0.83
```

#### Reviewer roles

| Role | Focus |
|------|-------|
| `architect` | System design, modularity, API contracts, dependency graph |
| `security` | OWASP top-10, trust boundaries, secrets handling, input validation |
| `principal` | Correctness, edge cases, test coverage, performance, maintainability |
| `pm` | Goal alignment, scope, user-visible impact, backwards compatibility |

Each reviewer runs as a headless agent in the staging workspace with `Read`/`Grep`/`Glob` tool access. It reads the staged files directly, produces a score (0.0–1.0), and lists findings with `file:line` citations.

#### Configuring weights and threshold

```toml
# .ta/workflow.toml (or inline in code-review-consensus.toml)
[workflow.config]
gate_threshold = 0.75           # minimum score to auto-proceed
reviewer_timeout_mins = 30      # per-reviewer timeout (slot omitted from quorum on timeout)
consensus_algorithm = "raft"    # raft | paxos | weighted
require_all_reviewers = false   # if true, any timeout is a hard failure

[workflow.config.weights]
architect = 1.0
security  = 1.5   # security findings weighted higher
principal = 1.0
pm        = 0.5
```

#### Understanding `consensus_algorithm`

| Algorithm | When to use |
|-----------|-------------|
| `raft` (default) | Multi-agent panels of 3+ reviewers. Crash-fault-tolerant: the Raft log is persisted to `.ta/workflow-runs/<run-id>/raft.log` so the run can recover if the coordinator crashes mid-decision. Majority quorum (⌊n/2⌋+1) commits each reviewer's entry. |
| `paxos` | Single-round agreement when Raft's multi-round log is overkill. Suitable for two-reviewer panels. Uses the classic prepare/promise/accept/accepted phases, tracked in a Paxos audit log. |
| `weighted` | No coordination overhead — just a weighted average. Auto-selected when there is only one active reviewer. Appropriate for single-agent or no-swarm workflows where consensus is a no-op. |

Raft and Paxos **auto-degrade** to Weighted when only one non-timed-out reviewer is active, so there is no coordination overhead on single-agent workflows.

#### When a reviewer times out

A reviewer that does not complete within `reviewer_timeout_mins` has its slot marked `timed_out=true`. By default (`require_all_reviewers = false`) this:
- Reduces the quorum threshold (Raft: majority of remaining active reviewers; Paxos: quorum of remaining active reviewers)
- Notes the timed-out role in `ConsensusResult.timed_out_roles`
- Flags the result in `ta workflow status`

When `require_all_reviewers = true`, any timeout is a hard failure and the run stops.

#### Overriding a blocked consensus

If the consensus score falls below `gate_threshold` and you need to proceed anyway:

```bash
ta workflow run code-review-consensus --goal "Critical hotfix" \
    --override --override-reason "Emergency hotfix — approved by tech lead (2026-04-14)"
```

The override:
- Forces `proceed = true` regardless of score
- Sets `override_active = true` in `ConsensusResult`
- Appends an `OVERRIDE` entry with the reason to the consensus summary
- Is logged to `goal-audit.jsonl` by the workflow runtime

```
[Weighted] score=0.42, threshold=0.75, proceed=true, OVERRIDE reason="Emergency hotfix..."
```

Overrides are visible in `ta workflow status <run-id>` and in the audit trail.

#### Single-reviewer variant

The `review-specialist` template runs a single reviewer with a configurable objective:

```bash
ta workflow run review-specialist --goal "Add OAuth2 to the API" \
    --set role=security \
    --set objective="Review as a security engineer. Focus: OWASP top-10, token handling."
```

Output: a `verdict.json` with `{ "role": "security", "score": 0.78, "findings": [...], "proceed": true }`. This is the same format consumed by the `consensus` step in `code-review-consensus`.

### External Workflows & Agents

Share and reuse workflow definitions and agent configurations across projects by pulling them from external sources — registries, GitHub repos, or raw URLs.

#### Adding external workflows

```bash
# Pull a workflow from a registry
ta workflow add security-review --from registry:trustedautonomy/workflows

# Pull from a GitHub repo
ta workflow add deploy-pipeline --from gh:myorg/ta-workflows

# Pull from a raw URL
ta workflow add ci-pipeline --from https://example.com/workflows/ci.yaml

# List installed external workflows
ta workflow list --source external

# Update all pinned workflows to latest
ta workflow update --all

# Update a specific workflow
ta workflow update security-review

# Remove an external workflow
ta workflow remove security-review
```

External workflows are cached locally in `~/.ta/cache/workflows/` and version-pinned in `.ta/workflow-lock.yaml`. The lockfile records the source URL, SHA-256 checksum, and fetch timestamp for each entry.

#### Adding external agents

```bash
# Pull an agent config from a registry
ta agent add security-reviewer --from registry:trustedautonomy/agents

# Pull from a URL
ta agent add code-auditor --from https://example.com/agents/auditor.yaml

# List external agents
ta agent list --source external

# Remove an external agent
ta agent remove code-auditor
```

Agent configs are cached in `~/.ta/cache/agents/` with the same lockfile-based version pinning.

#### Publishing workflows

Package and publish your workflows for others to use:

```bash
# Publish a workflow to a registry
ta workflow publish my-workflow --registry trustedautonomy

# Bump the version before publishing
ta workflow publish my-workflow --bump minor
```

Publishing generates a `workflow-package.yaml` manifest if one doesn't exist:

```yaml
# workflow-package.yaml
name: my-workflow
version: 1.0.0
author: your-org
description: "Multi-stage deploy pipeline with review gates"
ta_version: ">=0.10.5"
files:
  - workflows/my-workflow.yaml
  - agents/deployer.yaml
  - policies/deploy-baseline.yaml
```

#### Source URL schemes

| Scheme | Example | Resolves to |
|--------|---------|-------------|
| `registry:` | `registry:org/name` | TA registry (future) |
| `gh:` | `gh:org/repo` | GitHub raw content |
| `https://` | `https://example.com/file.yaml` | Direct URL fetch |

### Press Release Generation

Generate a press-release-style announcement from your release notes:

```bash
# Configure a sample press release as the style template
ta release config set press_release_template ./samples/sample-press-release.md

# Generate a press release during release
ta release run --press-release

# Provide a custom prompt to guide the content
ta release run --press-release --prompt "Focus on the workflow engine improvements"
```

The agent reads `.release-draft.md` (or falls back to recent `git log`), matches the tone and structure of your template document, and produces a draft press release that goes through the normal TA review process.

### Multi-Language Plugin Builds

Channel plugins can now use any language — not just Rust. Add a `build_command` field to `channel.toml` to specify how to build your plugin:

```toml
# channel.toml for a Go plugin
name = "teams"
version = "0.1.0"
protocol = "jsonrpc"
transport = "stdio"
build_command = "go build -o ta-channel-teams ."
```

```toml
# channel.toml for a Python plugin (no build needed, install deps)
name = "webhook"
version = "0.1.0"
protocol = "jsonrpc"
transport = "stdio"
build_command = "pip install -e ."
```

When `ta plugin build` runs, it uses `build_command` if present, otherwise falls back to `cargo build --release` for Rust plugins. Non-Rust plugin directories are copied in their entirety (excluding `target/`, `node_modules/`, `__pycache__/`).

### Creating Custom Agent Profiles

Agent profiles control how TA launches and constrains an agent. Create profiles for different roles (auditor, planner, full developer) or different agent tools (Ollama, LangChain, custom CLI).

#### When to customize

| Scenario | What to change |
|----------|----------------|
| Use a different AI tool | `command`, `args_template` |
| Restrict agent to read-only | `alignment.bounded_actions`, `alignment.forbidden_actions` |
| Agent needs env vars (API keys, config) | `env` |
| Agent should see goal context in CLAUDE.md | `injects_context_file: true` |
| Agent needs auto-approved permissions | `injects_settings: true` |
| Interactive terminal session | `interactive` section |
| Multi-agent coordination | `alignment.coordination` |

#### Building a read-only auditor

An agent that can read your project but not write files or run commands:

```yaml
# .ta/agents/auditor.yaml
name: auditor
description: "Read-only code auditor — no write access"
command: claude
args_template:
  - "--allowedTools"
  - "Read,Grep,Glob,WebFetch,WebSearch"
  - "--system-prompt"
  - "{prompt}"
injects_context_file: false
injects_settings: false
env: {}

alignment:
  principal: "project-owner"
  autonomy_envelope:
    bounded_actions:
      - "fs_read"
    escalation_triggers: []
    forbidden_actions:
      - "fs_write_patch"
      - "fs_apply"
      - "shell_execute"
      - "network_external"
      - "credential_access"
  constitution: "default-v1"
```

#### Building a full developer agent

An agent with read/write file access and build tool execution:

```yaml
# .ta/agents/developer.yaml
name: developer
description: "Full developer agent with build tool access"
command: claude
args_template:
  - "{prompt}"
injects_context_file: true
injects_settings: true
env: {}

alignment:
  principal: "project-owner"
  autonomy_envelope:
    bounded_actions:
      - "fs_read"
      - "fs_write_patch"
      - "fs_apply"
      - "exec: npm test"
      - "exec: npm run build"
      - "exec: npm run lint"
    escalation_triggers:
      - "new_dependency"
      - "security_sensitive"
      - "breaking_change"
    forbidden_actions:
      - "network_external"
      - "credential_access"
  constitution: "default-v1"
  coordination:
    allowed_collaborators: ["auditor"]
    shared_resources: ["src/**", "tests/**"]
```

#### Building a non-Claude agent

Any CLI tool that accepts a prompt and writes to the filesystem:

```yaml
# .ta/agents/ollama-coder.yaml
name: ollama-coder
description: "Local Ollama model for code generation"
command: ollama
args_template:
  - "run"
  - "codellama"
  - "{prompt}"
injects_context_file: false
injects_settings: false
env:
  OLLAMA_HOST: "http://localhost:11434"

alignment:
  principal: "project-owner"
  autonomy_envelope:
    bounded_actions:
      - "fs_read"
      - "fs_write_patch"
    forbidden_actions:
      - "network_external"
      - "credential_access"
```

#### Using custom profiles

Reference your custom agent in goals or workflows:

```bash
# Use directly in a goal
ta run "Add input validation" --agent auditor

# Reference in a workflow role
roles:
  security-check:
    agent: auditor
    prompt: "Audit for injection vulnerabilities"
```

Agent configs are resolved in priority order: `.ta/agents/` (project) → `~/.config/ta/agents/` (user) → built-in defaults.

---

## Choosing Your Orchestration Stack

TA, Claude Code's native multi-agent capabilities, and ruflow/claude-flow serve different layers. They are additive, not competing. This section is the "how to configure it" companion to the design overview in the README.

### Decision Table

| Layer | Tool | What it does | When to add it |
|---|---|---|---|
| **Governance** | TA | Staged execution, policy gates, audit, draft review | Always — this is the substrate |
| **Agent runtime** | Claude Code / Codex / Ollama | Executes the work in the staging workspace | Always — pick one per goal |
| **Within-session parallelism** | Claude Code native `Agent` tool | Spawns subagents in parallel inside a single `ta run` — no extra install | When one goal needs concurrent subtasks (research + code + tests in parallel) |
| **Cross-session memory** | ruflow MCP server | Persists semantic embeddings (HNSW) and agent state across separate `ta run` invocations | When later goals need to recall findings from earlier runs |
| **Distributed coordination** | ruflow hive-mind | Byzantine consensus, mesh/hierarchical topology, agent pool routing | Multi-machine or multi-team deployments |

**For most goals**: TA + Claude Code, no ruflow needed. Claude Code's built-in `Agent` tool handles parallel subtasks natively inside a `ta run` session — zero extra config.

**Add ruflow when**: you need memory that survives across separate `ta run` invocations (e.g., a multi-week research sprint where agent findings accumulate), or when coordinating agents across multiple machines.

### Within-Session Parallelism (No Config Needed)

When Claude Code is running inside `ta run`, it can spawn parallel subagents automatically using its native `Agent` tool. This requires no extra installation, no `.mcp.json` entry for ruflow, and no `--workflow swarm` flag.

Example: Claude Code internally fans out research, coding, and test-writing in parallel, then merges the results — all within a single `ta run` invocation and a single staged workspace:

```bash
ta run "Add OAuth2 login — research providers, implement, add tests"
# Claude Code handles the parallelism internally.
# TA sees one staging workspace and one draft to review.
```

This is the right choice for the vast majority of goals. It adds zero latency overhead compared to ruflow and requires nothing beyond your existing setup.

### ruflow MCP Configuration Guide

Install ruflow when you need cross-session memory or distributed coordination.

#### Step 1 — Install

```bash
npm install -g claude-flow      # installs the `claude-flow` CLI
```

Verify:

```bash
claude-flow --version
```

#### Step 2 — Register the MCP Server

Add a `claude-flow` entry to your project's `.mcp.json` (create it at the project root if it doesn't exist):

```json
{
  "mcpServers": {
    "ta": {
      "command": "ta",
      "args": ["mcp"],
      "env": {}
    },
    "claude-flow": {
      "command": "claude-flow",
      "args": ["mcp", "--port", "3001"],
      "env": {
        "CLAUDE_FLOW_MEMORY_BACKEND": "hybrid"
      }
    }
  }
}
```

`CLAUDE_FLOW_MEMORY_BACKEND=hybrid` enables both in-memory (fast) and on-disk (persistent) storage. For pure in-memory use `memory`; for disk-only use `sqlite`.

#### Step 3 — Configure Agent Routing (optional)

To make a specific agent always use ruflow memory, add a routing rule to `.ta/daemon.toml`:

```toml
[agent_routing]
# Route goals tagged "research" through claude-flow agent
research = "claude-flow"
# All other goals use the default claude-code agent
default = "claude-code"
```

#### Step 4 — Verify Tool Availability

Start a `ta run` session and confirm ruflow tools are visible to the agent:

```bash
ta run "Smoke-test ruflow connection" --agent claude-code
```

Inside the session the agent should have access to tools like `mcp__claude-flow__memory_retrieve`, `mcp__claude-flow__memory_store`, and `mcp__claude-flow__agentdb_session-start`. If those tools are absent, check that the `claude-flow` MCP server is listed in `.mcp.json` and that `claude-flow mcp` starts cleanly:

```bash
claude-flow mcp --port 3001     # should start without errors
```

### Combined Stack Examples

#### Example 1 — Simple Goal (TA + Claude Code only)

The default. No extra config required.

```bash
ta run "Refactor the auth module"
# Claude Code works in the staging workspace.
# TA captures the draft; you review and approve.
```

**workflow.toml** — no changes needed from the default.

#### Example 2 — TA Swarm Workflow (parallel governed sub-goals)

Use when a large task can be split into independent sub-goals that each need their own staging workspace and review cycle.

```bash
ta run "Large refactor" --workflow swarm \
  --sub-goals "Refactor auth" "Refactor payments" "Refactor UI"
```

Or define the swarm in `.ta/workflow.toml`:

```toml
[workflow]
type = "swarm"

[[workflow.sub_goals]]
title = "Refactor auth"

[[workflow.sub_goals]]
title = "Refactor payments"

[[workflow.sub_goals]]
title = "Refactor UI"
```

Each sub-goal runs in its own staging directory with its own Claude Code agent. TA produces one draft per sub-goal. No ruflow needed — this is TA's built-in swarm capability.

#### Example 3 — Cross-Session Memory with ruflow

Use when findings from an earlier `ta run` need to be available to a later one.

```bash
# Phase 1 — research and store findings
ta run "Research authentication options" --agent claude-code
# Agent uses mcp__claude-flow__memory_store to persist findings to ruflow agentdb.

# Phase 2 — implementation; agent recalls earlier research
ta run "Implement chosen auth approach" --agent claude-code
# Agent calls mcp__claude-flow__memory_retrieve / mcp__claude-flow__agentdb_hierarchical-recall
# to pull the prior session's findings into context.
```

The `.mcp.json` entry (see [Step 2](#step-2--register-the-mcp-server) above) is the only setup required. TA governs both phases independently — ruflow just provides the memory bridge.

### When NOT to Add ruflow

Adding ruflow to every goal increases startup latency (MCP server boot) and introduces an external process dependency. It is not the right choice when:

- **The goal is self-contained** — a single `ta run` that doesn't need to recall anything from prior runs.
- **Parallelism is within one session** — Claude Code's native `Agent` tool handles this with zero overhead.
- **The project is short-lived** — no cross-session continuity is needed.
- **You don't have Node.js available** — ruflow requires Node.js; the rest of TA does not.

**Rule of thumb**: if you can complete the work in one or two `ta run` invocations and don't need to share findings with future sessions, skip ruflow entirely. Add it when goals span multiple sessions and need to share findings — a multi-week research sprint, a phased migration where each phase builds on the last, or a multi-machine pipeline.

---

## Developer Style Constitution

Write your coding philosophy once — in `~/.config/ta/style.md` — and have it automatically injected into every `ta run` session. Agents receive it under a `## Developer Style` heading before any project-specific context, so your preferences apply consistently across all projects and goal types.

### Four ways to build your style file

**1. Interactive interview (`ta style init`)**

Walks through 7 topic areas — code density, error handling, abstraction, tests, naming, comments, and a free-form section — all skippable. Answers are assembled into `~/.config/ta/style.md`.

```sh
ta style init
```

**2. Apply a curated template**

TA ships four built-in templates. View them with `ta style template list`, then apply one:

```sh
ta style template list

# NAME           DESCRIPTION                                               ATTRIBUTION
# karpathy       Flat code, minimal abstraction, explicit over implicit    Andrej Karpathy
# minimal        No comments, no helpers, explicit errors                  TA built-in
# documented     Full docstrings, typed interfaces, integration tests      TA built-in
# pragmatic      WHY-only comments, extract at 3+, anyhow for errors       TA built-in

ta style template apply pragmatic
```

**3. Import from a file or URL**

Any Markdown file works — your own `CLAUDE.md` preferences, a team style guide, a public gist:

```sh
ta style import ./team-style.md
ta style import https://gist.github.com/yourname/abc123/raw/style.md
```

Content is copied locally — no remote reference that can drift.

**4. Discover from a codebase**

Analyse an existing codebase and infer its style automatically. The agent examines comment density, function length distribution, abstraction patterns, error handling, test structure, and naming conventions, then produces a draft for you to review before saving:

```sh
ta style discover                    # analyses current directory
ta style discover ~/projects/myapp   # analyses a specific project
```

This is useful when joining an existing project, or when your style evolved organically and was never written down.

### Viewing and editing

```sh
ta style show          # print current style
ta style edit          # open in $EDITOR (creates file if absent)
ta style clear         # remove the style file
```

### How injection works

When `~/.config/ta/style.md` exists and is non-empty, `ta run` prepends it under `## Developer Style` in the agent's context. If the file is absent, nothing is injected — no-op. Use `ta run --no-launch` to preview what would be injected without starting an agent session.

### Sharing

Style files are plain Markdown. Share yours by posting it as a GitHub Gist, a repo file, or a wiki page. Others can import it with:

```sh
ta style import https://gist.github.com/yourname/abc123/raw/style.md
```

TA does not host a registry — sharing is URLs, the same way dotfiles are shared today.

---

## Cross-Project TA Links

When you work across multiple related projects — a suite of microservices, a game engine with a plugin framework, a training pipeline feeding an inference service — agents need to understand the API contracts and integration points between projects. TA links give every agent this context automatically at goal start, without copy-pasting documentation into CLAUDE.md.

### When to use it

Use cross-project links when:
- An agent in project A needs to know what endpoints project B exposes
- A change in one project could break a consumer in another
- Multiple projects share conventions and you want agents to stay consistent
- You want to quickly see the public surface of a related project without switching directories

### Setting up a workspace (example: cinepipe)

Suppose `cinepipe` has three sub-projects side by side:

```
~/projects/
  cinepipe-core/    # the inference service
  cinepipe-train/   # the training pipeline
  cinepipe-ui/      # the web frontend
```

**Step 1 — Create manifests in each project:**

```bash
cd ~/projects/cinepipe-core
ta manifest init          # scaffolds .ta/project-manifest.md
# Edit the manifest to describe cinepipe-core's REST API and integration notes

cd ~/projects/cinepipe-train
ta manifest init
ta manifest validate      # check required sections are filled in
```

**Step 2 — Declare links from the project you work in:**

```bash
cd ~/projects/cinepipe-ui
ta link add ../cinepipe-core --relationship dependency --description "REST inference API"
ta link add ../cinepipe-train --relationship reference --description "Training pipeline"
ta link list   # verify
```

From now on, every `ta run` in `cinepipe-ui` injects cinepipe-core's manifest into the agent's CLAUDE.md context under `## Cross-Project Context`. The agent sees the API contract without you doing anything extra.

### Cross-machine links (example: PRagma + game engine)

For a project in another repository, use the `repo` field. `ta link add` takes any of these forms:

```bash
ta link add github:myorg/pragma --relationship dependency \
  --description "Procedural graphics framework used by the renderer"
ta link add https://git.example.com/team/pragma.git          # a git URL (https or ssh)
ta link add git@git.example.com:team/pragma.git              # scp-style ssh
ta link add git:team/pragma                                  # owner/repo on this project's own git host
ta link add svn:https://svn.example.com/repos/pragma/trunk   # Subversion (https or svn+ssh)
ta link add p4://depot/pragma                                # Perforce depot path
```

A bare `team/pragma` is a relative local path, not a repository; add the `git:` prefix (or write the full URL) to name a repository. In `.ta/links.toml` the same strings go in `repo = "..."`. Entries are validated: TA refuses `file://` and `git://`, plain `http://`, URLs with embedded credentials, whitespace, a leading `-`, and `..` path segments, and says why.

**TA reads the manifest through your project's own VCS**, with your own credentials, never a token it collects itself. It fetches `.ta/project-manifest.md` from the remote's default branch and caches it in `.ta/link-cache/pragma.md`; re-fetch it with:

```bash
ta link refresh pragma
ta link refresh         # refresh all remote links
```

| Project VCS (`[submit] adapter`) | How the file is read | Credentials |
|---|---|---|
| `git` | shallow, blob-less clone into a temporary directory (only the one file is downloaded; no checkout, no hooks, no LFS) | your git credential helper or ssh agent; prompts are disabled, so a failure tells you to check `git ls-remote <url>` |
| `svn` | `svn cat <url>/.ta/project-manifest.md` | Subversion's cached login (run `svn ls <url>` once to authenticate) |
| `perforce` | `p4 print -q //depot/path/.ta/project-manifest.md` on the server `P4PORT`/`P4CONFIG` select | your Perforce ticket (`p4 login`) |
| a VCS plugin | the plugin's `fetch_remote_file` method, if its handshake lists the `fetch_remote_file` capability | whatever the plugin uses |

A plugin that does not declare `fetch_remote_file` cannot be used for remote links: TA says so and suggests linking a local checkout instead. Plugin authors: the method receives `project_root`, `remote` (the `links.toml` string, after TA's generic checks: no `file://`, no embedded password, no whitespace or leading `-`), `rel_path`, `timeout_secs` and `max_bytes`, and returns `{"found": true, "content": "..."}` or `{"found": false}`. The plugin must not prompt, run hooks from the remote, or return more than `max_bytes`.

**No VCS configured?** `ta link` then explains what to do. Run `ta setup vcs` (it detects git, Subversion, Perforce or an installed VCS plugin and writes `[submit] adapter` to `.ta/workflow.toml`), or name one yourself with `ta setup vcs --vcs git`, or set `adapter = "git"` under `[submit]` in `.ta/workflow.toml`. Only a `github:owner/repo` entry still works without one (and in a git project when git cannot reach github.com): TA then reads it from GitHub's raw content API, which works for public repositories, and for private ones with `GITHUB_TOKEN` or `gh auth login` after you approve (below). Subversion, Perforce and plugin projects do not use GitHub's API; link those repositories through their own VCS.

`.ta/links.toml` comes with the project, so a project you just cloned decides which hosts these commands contact. TA therefore asks before using your credentials:

- In a terminal, `ta link add` / `ta link refresh` list the hosts they are about to read from with your VCS credentials and ask once. A GitHub token is a separate question, asked per repository, and only when the raw-content fallback is actually used. Answers are remembered in `trusted-links.txt` in your per-user state directory (`~/.config/ta/human/`, or `$TA_USER_STATE_DIR`) as `host:<name>` and `owner/repo` lines; edit or delete that file to withdraw approval.
- `--yes` (`-y`) approves in that run only and does not remember it. Use it in scripts.
- Without a terminal and without `--yes`, TA does not contact unapproved hosts and prints why; a `github:` entry can still be read anonymously from GitHub's raw content API.
- A repository whose host is reachable but has no manifest is reported as such (run `ta manifest init` there and commit it); it is not retried elsewhere.

Remote manifests are read when you run `ta link add` or `ta link refresh`; nothing refreshes the cache in the background, so run `ta link refresh` when the other project's manifest changes.

### Manifest format

Each project needs a `.ta/project-manifest.md` file. The format is minimal by design:

```markdown
name: cinepipe-core
type: service          # service | library | cli | plugin | game | app
language: python
version: 0.3.0
api_base: http://localhost:8080   # optional
---

## Purpose

One paragraph on what this project does and who it serves.

## Architecture

Key components and how they fit together. 3–5 sentences.

## Public API / Interface

What external callers depend on. For a service: endpoints + payloads.
For a library: key types and functions. For a CLI: commands + flags.

## Integration Notes

What callers need to know: auth, data formats, error conventions,
versioning guarantees, known quirks.
```

Keep manifests to 1–2 pages. TA truncates each to ~800 tokens before injection so they stay within budget.

### Relationship types

When adding a link, the `--relationship` flag tells the agent how to interpret it:

| Relationship | What the agent is told |
|---|---|
| `dependency` | "This project calls into `<name>`. Do not break its API contract." |
| `consumer` | "`<name>` depends on this project's interface. Changes here may break it." |
| `workspace-member` | "Co-developed sibling. Coordinate types, naming, and protocols." |
| `sibling` | "Parallel development. Shared conventions but no direct API coupling." |
| `reference` | "Architecturally related but no code-level coupling. Background context only." |

### What agents see

When a goal starts, the injected context block looks like this:

```
## Cross-Project Context

The following linked projects are relevant to this goal. Use their manifests
to understand API contracts, shared conventions, and integration points.

### `cinepipe-core`

This project calls into `cinepipe-core`. Do not break its API contract.

name: cinepipe-core
type: service
language: python
---

## Purpose

Inference service for LoRA-based image generation...
...
```

### Command reference

```bash
ta manifest init               # scaffold .ta/project-manifest.md
ta manifest validate           # check required sections + frontmatter
ta manifest show               # print this project's manifest
ta manifest show cinepipe-core # print a linked project's manifest

ta link add ../cinepipe-train --relationship workspace-member
ta link add github:myorg/pragma --relationship dependency
ta link list                   # table of all links + manifest presence
ta link status                 # check reachability of all linked projects
ta link refresh                # re-fetch remote manifests
ta link refresh pragma         # refresh one link by name
ta link remove cinepipe-train  # remove a link
```

### Studio Links panel

The TA Studio dashboard shows a "Linked Projects" section below the Project Health panel. Each linked project appears as a card with:

- A colored dot: green = manifest found, grey = unreachable, orange = stale cache, red = manifest missing
- The relationship badge
- The first sentence of the manifest's Purpose section

Click a card to see the full manifest in a modal.

---

## Community Knowledge Hub

The Community Knowledge Hub gives every TA agent access to curated, community-maintained knowledge. Agents can search documentation before making API calls, check threat intelligence before security decisions, and contribute discovered gaps back as draft artifacts that you review before they're submitted upstream.

### Configuration

Create `.ta/community-resources.toml` in your project to configure knowledge resources:

```toml
[[resources]]
name = "api-docs"
intent = "api-integration"
description = "Curated API documentation to reduce hallucinations when integrating third-party services"
source = "github:andrewyng/context-hub"
content_path = "content/"
access = "read-write"        # "read-only" | "read-write" | "disabled"
auto_query = true            # Register in compact community note (default behavior)
pre_inject = false           # Set true to inject full guidance block into CLAUDE.md
languages = ["python", "javascript", "rust"]

[[resources]]
name = "security-threats"
intent = "security-intelligence"
description = "Known threats, CVEs, and secure coding patterns"
source = "local:.ta/security-kb/"
access = "read-only"
auto_query = true
update_frequency = "weekly"

[[resources]]
name = "project-local"
intent = "project-knowledge"
description = "Project-specific knowledge base"
source = "local:.ta/community/"
access = "read-write"
auto_query = true
```

**Access levels:**
- `read-only` — agent can search and fetch, but cannot annotate, suggest, or rate content
- `read-write` — agent can also stage annotations, feedback, and new document proposals
- `disabled` — resource exists in config but is never queried

### Listing resources

```bash
ta community list             # table view with sync status
ta community list --json      # machine-readable output
```

Output shows each resource's name, intent, access level, and cache status (synced/stale/not synced with document count).

### Syncing the local cache

```bash
ta community sync             # sync all enabled resources
ta community sync api-docs    # sync a specific resource
```

For `local:` sources, TA scans the directory for `.md` files and indexes them locally.

For `github:` sources, TA uses the GitHub API via `curl` to download markdown files from the configured `content_path`. Set `GITHUB_TOKEN` to avoid rate limits:

```bash
GITHUB_TOKEN=ghp_xxx ta community sync
```

### Searching

```bash
ta community search "stripe payment intents"
ta community search "CVE-2026" --intent security-intelligence
ta community search "postgres" --resource api-docs --json
```

### Fetching a document

```bash
ta community get api-docs/stripe
ta community get project-local/architecture
```

Documents older than 90 days get a staleness warning with a `ta community sync` hint.

### Agent integration

When resources with `auto_query = true` are configured, TA injects a compact note into the agent's CLAUDE.md context at goal start:

```
# Community Knowledge (MCP)
Available tools: community_search, community_get, community_annotate.
Resources: api-docs (api-integration), security-threats (security-intelligence). Use community_search before making API calls or reviewing security-sensitive code.
```

This compact note stays under 200 tokens regardless of how many resources are registered. Agents use the tools on demand rather than having all guidance pre-loaded.

**Opt-in pre-injection**: For resources where you want full per-resource guidance injected at goal start (for known heavy integration work), set `pre_inject = true`:

```toml
[[resources]]
name = "api-docs"
auto_query = true
pre_inject = true   # Full guidance block injected into CLAUDE.md
```

With `pre_inject = true`, the agent receives:
```
## Community Knowledge Resources (pre-loaded)
- api-docs (intent: api-integration): Curated API documentation...
  → Before calling a third-party API, search:
    community_search { query: "<service> <operation>", intent: "api-integration" }
```

The tradeoff: `pre_inject = false` (default) is surgical — agents pull context on demand, preserving context budget. `pre_inject = true` is pre-loaded — full guidance available without an extra tool call, but consumes more context tokens.

The agent calls the plugin's tools during goal execution:
- `community_search { query, intent?, resource? }` — keyword search across cached docs
- `community_get { id }` — fetch a specific document
- `community_annotate { id, note }` — stage a gap annotation for review
- `community_feedback { id, rating }` — stage an upvote/downvote for review
- `community_suggest { title, content, intent, resource }` — stage a new doc proposal

All write operations are staged to `.ta/community-staging/<resource>/` and appear in the draft for your review — you approve or reject community contributions independently from code changes.

### Shell completion for resource names

The `sync`, `search --resource`, and `get` commands accept resource names. To enable dynamic shell completion, add this to your shell config:

```bash
# bash
complete -W "$(ta community list --json 2>/dev/null | jq -r '.[].name' | tr '\n' ' ')" ta-community-sync

# zsh (add to .zshrc)
_ta_community_resources() { compadd $(ta community list --json 2>/dev/null | jq -r '.[].name'); }
compdef _ta_community_resources 'ta community sync' 'ta community get'
```

### Upstream PR wiring

When a draft contains `community://github:*` artifacts (annotations or suggestions staged against a GitHub-hosted knowledge resource), `ta draft apply` automatically opens a pull request against the upstream repo using the `gh` CLI:

```
[community] 1 community artifact(s) detected — checking for upstream PR opportunities...
[community] Opening upstream PR against andrewyng/context-hub for: community://github:andrewyng/context-hub/stripe.md
[community] PR created: https://github.com/andrewyng/context-hub/pull/42
```

This requires `GITHUB_TOKEN` or `GH_TOKEN` to be set. Local-only resources (`community://local:*`) are skipped automatically.

### Attribution

When an agent uses community knowledge, it attributes the source in its output:

```
[community: api-docs/stripe] Using Stripe PaymentIntents API...
```

Staged contribution artifacts use the `community://` URI scheme:
```
community://api-docs/stripe-payment-intents
```

---

## Feature Velocity Stats

`ta stats` tracks per-goal timing, outcomes, and agent token costs. Data is recorded automatically when goals complete (applied, denied, cancelled, or timed out by GC).

**Two files, two purposes:**

| File | Location | Purpose |
|------|----------|---------|
| `velocity-stats.jsonl` | `.ta/` (gitignored) | Per-machine raw log — written on every goal terminal state |
| `velocity-history.jsonl` | `.ta/` (committed) | Shared cross-machine log — auto-migrated on every `ta draft apply` |

Each entry in `velocity-history.jsonl` carries a `machine_id` (first 8 hex chars of SHA-256(hostname)) and a `committer` (from `git config user.name`). Multi-machine appends are unique lines that merge without conflicts.

Migration is automatic — every `ta draft apply` promotes local entries into the committed history file before making the VCS commit, so the file stays in sync without any manual step.

### Derived titles (Meridian)

When [Meridian](#effort--kpi-analytics-meridian) is installed, `ta draft apply --git-commit` calls `meridian summarize-title` on the goal's objective (its first user message) and stores the result in the `derived_title` field alongside the plain `title` field in `velocity-history.jsonl`. The plain `title` field always remains authoritative — `derived_title` is `null` when Meridian isn't installed or the call fails, and is meant to give Meridian's reporting a more consistent, concise label to group goals by.

### Token cost tracking

Each goal records the tokens the agent used, in four kinds: uncached input, output, cache read and cache write (a long goal's input is mostly cache reads, so leaving them out understates the cost badly). The cost is the agent runtime's own reported cost when it gives one (exact), otherwise it is computed from a price table (an estimate). A model the table does not know, such as an Ollama or Codex model, keeps its tokens and shows $0.00 with no estimate flag: TA never invents a price. See "Tracking spend by origin" below for how to read, price and cap it.

The COST column appears automatically in `ta stats velocity` and `ta stats velocity-detail` when at least one entry has a non-zero cost.

### Tracking spend by origin

Spend can be reported, and capped, by why the work started. Each goal carries an **origin class**:

| Class | Meaning |
|---|---|
| `asked` | A person asked for this work |
| `suggested` | Someone or something suggested it and it was accepted |
| `unasked` | Nobody asked (the default, so unclassified spend is never hidden) |

The class is accounting data only. It never changes whether a draft can be auto-approved, what policy applies, where a goal is routed or what an agent may do. Goals whose origin is `cos` or `chat` are still never auto-approved, whatever their class.

**Setting it.** Whoever launches the goal sets the class, in one of three ways (the flag wins over the provenance file, which wins over the environment):

```bash
ta run "Fix the login redirect" --origin-class asked
TA_GOAL_ORIGIN_CLASS=suggested ta run "Tidy the changelog"
ta run "Triage the inbox" --provenance-file wake.json    # {"requester": {...}, "origin_class": "unasked"}
```

An unknown value is refused with the accepted ones listed. The class is stamped when the goal is created and never changes afterwards (a later `ta run --goal-id` cannot rewrite it). Goals started from inside a running goal inherit its class through `TA_GOAL_ORIGIN_CLASS`.

**An agent cannot set it.** The `ta_goal_start` tool, the chat-mode tools and the daemon API do not accept an origin class, and a `ta run` started from inside an agent ignores a different `--origin-class` and keeps the inherited one (with a warning that says so). Honest limit: that last check reads the agent marker variables (`TA_AGENT_CONTEXT` and friends), and an agent that unsets them could start a nested goal with another class. Until the OS sandbox phases land, treat the class as accounting you trust the launcher for, not as a security boundary.

**The completion record.** When a goal's agent session ends, TA publishes one record in three places:

```bash
ta goal status <id> --json        # under "completion"
curl -s 'http://127.0.0.1:7700/api/events?types=goal.completed'   # a goal.completed event per goal
# headless runs: the __TA_HEADLESS_RESULT__ line carries it under "completion"
```

```json
{
  "goal_id": "3f2a9c10-...", "state": "pr_ready", "model": "claude-sonnet-5-5",
  "input_tokens": 86, "output_tokens": 44216,
  "cache_read_tokens": 4423499, "cache_creation_tokens": 138618,
  "usd": 1.4391539, "cost_estimated": false, "cost_source": "runtime",
  "origin": "cos", "origin_class": "asked",
  "aborted": false, "outcome": null
}
```

`cost_source` is `runtime` (the agent runtime reported the cost: exact, `cost_estimated` is false), `table` (priced from the table: an estimate, `cost_estimated` is true) or `none` (no price: tokens only, `usd` is 0).

**Spend report.** `GET /api/spend` groups spend across the goals the daemon serves. It is read-only and returns only totals, so it needs no human credential:

```bash
curl -s 'http://127.0.0.1:7700/api/spend?group_by=origin_class,project&since=2026-10-01&until=2026-11-01'
```

`group_by` takes any of `origin_class`, `project`, `origin`, `model` (empty gives one total). `since` and `until` take a date or an RFC 3339 time and filter on when the goal was created. Each group carries token totals of all four kinds, `usd`, and the count of goals with an exact cost (`exact_cost_goals`), an estimated cost (`estimated_cost_goals`) and no price (`unpriced_goals`), plus `aborted_budget_goals`. The numbers are read from the goal records, not from the velocity file, because an agent can write to the velocity file. Goals recorded before cost tracking existed are priced as estimates from the price table when they have a model and token counts, and count as unpriced only if they have neither or the model has no price.

**Prices.** The built-in table covers the Claude 3, 4 and 5 families, with cache read at one tenth of the input price and cache write at 1.25 times it. The `claude-sonnet-5-5`, `claude-opus-5-5` and `claude-fable-5-1` rows are provisional (they use their tier's price and have not been checked against a published price sheet), which is one reason the runtime's reported cost is preferred whenever it exists. To set your own, create `.ta/pricing.toml`; its rows are checked before the built-in table:

```toml
[[model]]
name = "claude-sonnet-5-5"   # matches any model name containing this text
input = 3.0                  # USD per million tokens
output = 15.0
cache_read = 0.30
cache_write = 3.75

[[model]]
name = "my-local-model"
exact = true                 # match the whole model name only
input = 0.0
output = 0.0
cache_read = 0.0
cache_write = 0.0
```

All four rates are required. An optional `cache_write_1h = <USD per million>` sets the 1 hour cache-write rate, which otherwise defaults to twice `input`. A malformed file is reported in the log and the built-in table is used.

This repository commits a `.ta/pricing.toml` with the published Claude API list prices (source and date are in its header), including the Claude 5 models that the built-in table prices provisionally or not at all (`claude-sonnet-5`, `claude-opus-5`, `claude-haiku-5-5`). These are API list prices, not what a subscription plan costs. Re-check the pricing page before relying on a report, and note that `claude-haiku-5-5` is priced at its under-100k-prompt rate, so a Haiku 5.5 turn with a longer prompt is understated.

**Capping a goal.** `--max-tokens` and `--max-usd` stop the agent when the goal reaches the ceiling; `[budget] max_tokens` and `max_usd` in `.ta/workflow.toml` set project defaults that the flags override:

```bash
ta run "Large refactor" --headless --max-tokens 5000000 --max-usd 20
```

```toml
[budget]
max_tokens = 5000000   # input + output + cache read + cache write
max_usd = 20.0
```

When a ceiling is reached TA stops the agent, prints which ceiling and what was used, records the outcome `aborted_budget` on the goal, and builds the draft from the partial work, marked as incomplete (`ta draft view` says so first). What it can promise: TA reads the runtime's usage report after each agent turn, so the agent is stopped at the first turn boundary after the ceiling is crossed. Overshoot is possible by up to one turn (a single long turn can cost a lot); undershoot is capped, since a goal is never stopped before it reaches the ceiling. Ceilings are enforced only for headless runs, because that is where TA reads the usage report. `--max-usd` needs a price: from the runtime's reported cost or the price table. For an unpriced model it warns and only `--max-tokens` applies. A goal that finishes on its own over the ceiling is not marked incomplete.

### Spend across goals and interactive sessions

`GET /api/spend` only sees TA goals, but long interactive Claude Code and OMP sessions are often the larger bill. `ta cost report` totals all of them in one table:

```bash
ta cost report                                  # by source
ta cost report --since 2026-10-01 --group-by day,source
ta cost report --group-by model --project myapp
ta cost report --group-by context_bucket --json
```

It reads three sources, each optional and found automatically: this project's TA goals, Claude Code sessions in `~/.claude/projects/**/*.jsonl`, and OMP sessions in `~/.omp/agent/sessions/**/*.jsonl`. Use `--claude-dir` and `--omp-dir` to read from somewhere else. A source that is not there is named in the header as missing; it is not an error.

Scanning transcripts is the slow part: a machine that has run agents for months keeps gigabytes of them, and every line is parsed. TA reads several transcript files at once (up to 8, one per core, with a fixed memory cap) and folds them in file order, so the numbers are the same as a single-threaded read. To skip the transcripts altogether, name the sources you want:

```bash
ta cost report --json --rows --source goals          # TA goals only: no transcript directory is opened
ta cost report --source claude,omp                   # interactive sessions only
```

`--source` takes `goals`, `claude` and `omp` (comma-separated, default all three). A source you do not name is not read and is not listed in the header. Use `--source goals` for anything that only wants per-goal cost, such as a poller that runs on a timer.

`--group-by` takes a comma-separated list of `day`, `source`, `model`, `project`, `context_bucket`, `origin_class`, `goal`, `session_family` and `entrypoint` (`origin_class` and `goal` apply to TA goals; `session_family` and `entrypoint` apply to interactive and headless transcript sessions; other rows show `n/a`). For a flat list with one row per goal and session instead of groups, use `--json --rows` (see below). `--since` and `--until` take a date or an RFC 3339 time (UTC), and `--project` keeps projects whose name contains the text.

Example output (trimmed):

```
Cost report
Sources:
  ta_goals     missing: no .ta/goals directory here (run from a TA project root)
  claude_code  found: 3970 file(s), 53949 turn(s) kept, 48777 duplicate row(s) folded, 85 synthetic skipped  [~/.claude/projects]
  omp          found: 1 file(s), 335 turn(s) kept, 0 duplicate row(s) folded, 0 synthetic skipped  [~/.omp/agent/sessions]
Costs: 335 exact, 17672 estimated, 36277 unpriced (unpriced models count tokens, cost 0)

source / model                      turns   sess     input    output  cache-rd  cache-wr        usd  cost
claude-sonnet-5-5 / claude_code      8661   2437     18.3k     5.32M  1644.13M    115.41M    1249.03  8661 est
claude-sonnet-5-5 / omp               335      1       702    194.0k    43.45M    700.1k       9.09  335 exact

By context size (prompt tokens per turn), per source:
source / bucket           turns   sess  ...  cache-rd        usd  cost
50-100k / claude_code     10682   2061  ...   663.28M     695.18  5111 est, 5571 unpriced
>400k / claude_code       17832     16  ...  11707.21M   1857.21  2311 est, 15521 unpriced
```

How the numbers are made:

- Goals recorded before cost tracking existed (no cost source stored) are priced the same way when they carry a model and token counts: the cost is estimated from the price table and counted as **estimated**, not unpriced, and it is included in the total. Only the in-memory report is changed; the goal record is not rewritten. A goal with no model, no tokens or a model with no price row stays unpriced.
- Claude Code writes an assistant message once per streamed block, all with the same `message.id`. TA keeps the last row for each id, so a message counts once, and skips `<synthetic>` rows. The header says how many duplicates were folded.
- OMP's own per-message cost is used and marked **exact**. Claude Code costs are **estimated** from the price table (`.ta/pricing.toml`, then the built-in table); where a transcript splits cache writes by lifetime, the 1 hour part is priced at twice the input rate. A model with no price row is **unpriced**: its tokens are counted, its cost is 0 and nothing is invented. Add a row to `.ta/pricing.toml` to price it.
- The context-size table groups turns by prompt size (input plus cache-read plus cache-creation tokens): 0 to 50k, 50 to 100k, 100 to 200k, 200 to 400k and over 400k. A long session that keeps re-reading a large context shows up as most of its cost in the top rows. TA goals are many turns each and are not in this table.

#### Where the output tokens go: `--detail`

Output tokens are the expensive ones. `--detail` adds three tables to the text report, and `--json` always carries the same data:

```bash
ta cost report --since 2026-10-14 --detail
ta cost report --since 2026-10-14 --detail --group-by session_family,entrypoint
ta cost report --since 2026-10-14 --json | jq '.session_shape.families'
```

- **Output tokens by kind.** Each turn's output is split into thinking, assistant text and tool-call arguments (the code and edit instructions the agent writes). Claude Code reports its thinking tokens, so `think-exact` is exact. Every column ending `-est` is an **estimate** from the length of the text and arguments (about 4 characters per token); the parts always add up to the output tokens the runtime reported. OMP reports no split, so all three parts are estimates. `unattrib` is output from turns with no readable blocks.
- **Edit tool calls and whole-file writes.** Counts of edit calls, failed edits (the tool result was an error), retries (an edit to a file whose previous edit in that session failed), the estimated tokens spent on the failed calls, file writes, and writes that replaced an existing file (`overwrites`; `large-ovw` is 8 KiB or more). Claude Code `Edit`, `MultiEdit`, `NotebookEdit`, `Write` and OMP `edit`, `write` are covered. Claude Code says whether a write replaced a file. OMP does not, so an OMP write counts as an overwrite only when the session already read, edited or wrote that path: for OMP the overwrite count is a lower bound. `write` calls that target `xd://` devices are not file writes.
- **Sessions that started in the window.** A turns-per-session histogram, the cache write of each session's first turn (the session-start overhead: the context a new session must write before it does any work, with its mean, median, p90, max, share of all cache writes and cost), and the short sessions (5 turns or fewer) grouped by what they were started to do. A session is counted when its first turn is inside `--since`/`--until`, with all its turns.

The family of a session comes from its first user prompt. A known automated job gets a fixed label (`title-extraction`, `supervisor-review`); anything else is `other:` plus 8 hex characters of a hash of the prompt's opening, so equal prompts group together. The prompt text itself is never read into the report, printed or exported. `entrypoint` is `sdk-cli` for a headless `claude -p` run and `cli` for an interactive session. Use `--group-by session_family,entrypoint` to see any cost measure by family.

`--json` reports have `schema_version` (2; a report without the field is version 1). Fields are only added within a version: `detail` on every group and on `totals`, `session_shape`, and `detail_notes` (how to read each number). `detail_notes` is also printed at the end of `--detail`.

### Exporting the cost report to Meridian

To analyse cost against your KPIs, write the same data to a file [Meridian](#effort--kpi-analytics-meridian) can read:

```bash
ta cost report --since 2026-10-01 --meridian cost.jsonl
meridian analyze --source jsonl --path cost.jsonl
```

`--meridian <file.jsonl>` writes one record per TA goal or interactive session, using the same sources, filters and de-duplication as the report (a session whose transcript repeats a message counts once). After the report it prints the path, how many records were written and the exact `meridian` command to read the file.

#### Exporting cost rows for Meridian and Wayfinder

`ta cost report --json --rows` prints a JSON array with one row per TA goal and per interactive session, instead of the grouped report. `--since`, `--until` and `--project` apply as usual. The `--meridian` file is built from the same rows, so ids and token counts always match. A session row also has an `instrumentation` object (`turns`, `first_turn_cache_write_tokens`, `first_turn_context_tokens`, `session_family`, `entrypoint` and a `detail` with the output split and edit counts; `_est` fields are estimates). Goal rows do not have it.

A `--rows` run prints only the array, so it does not read the plan and budget usage ledger or build the grouped report; only `--meridian` (whose records carry usage) reads the ledger.

```bash
ta cost report --since 2026-10-01 --json --rows > cost-rows.json
jq '.[] | select(.kind == "goal") | {id, phase, usd}' cost-rows.json
```

Each row looks like this:

```json
{
  "id": "ta_goals:7c492eb6-fb25-4fb5-b79c-6c5d516ede43",
  "kind": "goal",
  "goal_id": "7c492eb6-fb25-4fb5-b79c-6c5d516ede43",
  "title": "Native per-goal cost export",
  "phase": "v0.17.12.19",
  "project": "myapp",
  "model": "claude-sonnet-5-5",
  "started_at": "2026-10-11T01:00:00+00:00",
  "tokens_input": 100,
  "tokens_output": 20,
  "cache_read_tokens": 3000,
  "cache_write_tokens": 40,
  "usd": 1.5,
  "cost_exact": true,
  "priced": true
}
```

- `kind` is `goal` or `session`. `goal_id` and `phase` are `null` for sessions.
- `id` is stable across runs. Use it as the key when loading rows into Meridian or Wayfinder so a re-export updates a row instead of duplicating it.
- `cost_exact` is `true` only when the runtime reported the cost. `usd` is otherwise an estimate from the price table.
- A model with no price has `usd: null` and `priced: false`. The tokens are still counted, but no price is ever invented. If any turn of a session is unpriced, the whole session is reported as unpriced.
- All counts and `usd` are JSON numbers.

For Meridian, write the JSONL file with `--meridian` as above. For Wayfinder, or any other tool that reads JSON, pipe the rows array straight in. `--rows` requires `--json`.

Each record carries `id`, `title`, `timestamp`, `tokens_input` (uncached input only), `tokens_output`, `source` and, for goals, `phase`. Meridian keeps these string fields as metadata: `cost_usd`, `cost_exact` (`true` only when every turn's cost was reported rather than estimated), `model` (the model with the most tokens), `cache_read_tokens`, `cache_write_tokens`, `context_peak` (largest prompt in the session; `n/a` for goals) and `workload` (`goal` or `interactive`). Cache reads are kept out of `tokens_input` on purpose: they are most of an interactive session's cost, and folding them in would swamp the effort score. Interactive-session records also carry `turns`, `first_turn_cache_write_tokens`, `session_family`, `entrypoint`, `output_thinking_tokens_reported`, `output_thinking_tokens_est`, `output_text_tokens_est`, `output_tool_arg_tokens_est`, `edit_calls`, `edit_failures`, `edit_retries` and `whole_file_overwrites`; goals do not.

Re-running is safe. Records are matched by `id` (`<source>:<session or goal id>`), so a second run updates them in place instead of adding copies, and any other lines already in the file are kept. The file is written to a temporary file and renamed into place, so an interrupted run cannot leave it half-written. If the existing file has a line that is not valid JSON, nothing is changed and the error names the line. With `--json`, the confirmation goes to stderr so stdout stays valid JSON.

### Usage and budget

`ta usage` answers "how much is left?" two ways, kept deliberately separate:

- `plan_usage_pct`: percent (0 to 100) of your subscription window used, as reported by the provider. For Claude Code this is what `/usage` shows. It is `null` on an API key (there is no plan).
- `budget_used_pct`: percent of a budget you set, from the usage ledger. It is `null` until you configure a budget. It can exceed 100.

```bash
ta usage                 # headline, meters, by kind and by model
ta usage --json          # same, machine-readable
ta usage --project       # this project's ledger instead of all projects
ta usage --since 2026-10-01 --max-age-minutes 30
```

Nothing is configured on a fresh install, so the first run prints hints instead of zeros.

#### Feed it your plan usage (Claude Code)

Claude Code passes a JSON object to your statusline command on stdin. That object includes your plan's rate limits. TA never reads credentials, OAuth tokens or the Keychain and calls no endpoint; the statusline JSON is the only source. Chain the capture script from your statusline command (two lines in a Python statusline such as `~/.claude/statusline.py`, right after you parse stdin into `j`):

```python
import subprocess
subprocess.run(["python3", "/path/to/TrustedAutonomy/scripts/ta-usage-capture.py"], input=json.dumps(j), text=True, capture_output=True, timeout=5)
```

In a shell statusline, keep stdin and silence the capture so it never becomes part of the status line:

```bash
input=$(cat)
printf '%s' "$input" | ta usage capture >/dev/null 2>&1 || true
```

`ta usage capture` and the script do the same thing: keep only `rate_limits`, `rate_limits_available` and `subscription_type`, stamp `captured_at`, and write the snapshot atomically to `$TA_USAGE_DIR/plan-usage.json` (default `~/.config/ta/usage/plan-usage.json`; override with `--out`). They print nothing on success. A failure goes to stderr with the reason and a non-zero exit, which the `|| true` above ignores.

Both Claude Code shapes are read: the newer `rate_limits.limits[]` rows (`kind` of `session`, `weekly_all` or `weekly_scoped`, with `percent`, `resets_at` and an optional model or surface `scope`) and the older `five_hour` / `seven_day` / `seven_day_opus` / `seven_day_sonnet` / `model_scoped[]` keys. The newer shape wins when both are present.

**Staleness.** A snapshot older than 15 minutes (change it with `--max-age-minutes` or `[usage] plan_max_age_minutes` in `daemon.toml`), or whose window has already reset, is labelled `STALE`. Stale values stay visible with `stale: true` but are left out of `plan_usage_pct` and the headline, so an old number is never shown as current. Open Claude Code to refresh it.

#### Set a budget

Add a `[budget]` table to `.ta/daemon.toml` (per project) or `~/.config/ta/daemon.toml` (all projects; the project file wins key by key). Per-model entries match the model name as a case-insensitive substring.

```toml
[budget]
window = "month"        # session | day | week | month (default) | custom
usd = 200.0
tokens = 50000000       # optional; with both, the limit closest to binding counts

[budget.model."opus"]
window = "week"
usd = 50.0

[usage]
plan_max_age_minutes = 15
```

Windows are UTC: `session` is a rolling 5 hours, `day` the calendar day, `week` starts Monday 00:00, `month` the calendar month, and `custom` a rolling `window_hours`. A limit that is zero, negative or not a number is ignored with a warning that says which key to fix. With no budget, `budget_used_pct` is `null`, not 0. With no plan snapshot, an API-key user with a budget gets `budget_used_pct` as the headline.

#### The usage ledger

Every finished goal and every model call TA makes on your behalf (release notes, `ta style discover`, constitution review, daemon Q&A, CI follow-up agents) appends one line to `<project>/.ta/usage-ledger.jsonl` and to a global roll-up at `$TA_USAGE_DIR/ledger.jsonl` (default `~/.config/ta/usage/ledger.jsonl`). Each line has `kind` (`goal`, `advisor`, `cos_qa`, `golden_replay`, `release`, `style`, `constitution`, `tool` or `other`), model, input, output and cache tokens, USD, timestamp and goal id. Calls whose CLI returns no token counts are recorded with `tokens_unknown: true`: they count as calls, and `ta usage` prints the by-kind breakdown plus a `tokens_unknown: N of M call(s)` line so you can see how much of the total is unmeasured. A ledger line that cannot be parsed is reported in the summary, never dropped silently. Writes are single appends, safe from concurrent processes.

#### Field names for other tools

`ta usage --json` and the `usage` object of `ta cost report --json` share one shape:

| Field | Meaning |
| --- | --- |
| `plan_usage_pct` | Whole-plan percent used from fresh provider data, else `null` |
| `budget_used_pct` | Percent of your budget used, else `null` (may exceed 100) |
| `headline_pct`, `headline_basis` | The one number to show and whether it is `plan` or `budget` |
| `plan` | Snapshot `status` (`fresh`, `stale`, `missing`, `not_applicable`, `unreadable`), `captured_at`, `age_secs`, `max_age_minutes`, `message` |
| `meters[]` | `window`, `scope`, `plan_usage_pct`, `budget_used_pct`, `budget`, `used`, `resets_at`, `source`, `captured_at`, `stale` |
| `ledger` | Records, `by_kind`, `by_model`, `total`, `unparsable_lines` |
| `notes[]`, `hints[]` | Things to know and things to do next |

`ta cost report --json` gains the `usage` object. `ta cost report --meridian FILE` adds the string fields `plan_usage_pct`, `budget_used_pct` (two decimals, or `n/a` when unknown) and `usage_captured_at` to every record.

`ta golden replay` records the two percentages before and after each replay in the replay record's `usage` object, with `plan_usage_pct_delta` and `budget_used_pct_delta`. The plan delta is only reported when the statusline snapshot was refreshed during the replay; a headless agent does not refresh it, so expect `null` plus an explanatory `note` unless you replay from an interactive session. The budget delta needs a configured budget.

### Testing a cost optimization on identical work (golden set)

A golden entry is a finished goal saved as its start commit, its prompt and its result. Replaying it with one setting changed shows what that setting does to cost and outcome on the same work, without a large multi-arm grid.

```bash
# 1. Save a finished goal. --check is a command that exits 0 when a result is acceptable.
ta golden capture 98a823ac --check "cargo test -p mycrate"

# 2. See what you have (baseline cost, age, replay count).
ta golden list

# 3. Replay it with an override. Prints a cost estimate first.
ta golden replay fix-the-thing-98a823ac --set optimizers.input.use=none --tag no-optimizer --max-usd 5

# 4. Compare every replay with its baseline.
ta golden report fix-the-thing-98a823ac
```

`capture` refuses a goal that started from uncommitted changes, because a replay starts from the clean commit and could differ for that reason alone. Pass `--allow-dirty` to capture it anyway. It also refuses a goal that is unfinished, stopped on a budget ceiling, or has no recorded start commit.

`replay` checks the start commit out into a scratch git worktree and runs a normal `ta run` there, so your working tree, branch and index are never touched. The scratch worktree is removed afterwards. Values given with `--set key=value` are read as JSON where they parse (`3`, `true`, `"x"`) and as plain text otherwise. The replay's draft is never applied for you: review it with `ta draft list` and close it when done. Only committed files are replayed; uncommitted work in your tree is not part of the replay.

`report` shows, per replay, input, output, cache-read and cache-creation tokens, cost, outcome, the check result (command, exit code, test counts), the files and lines changed, diff similarity and when it ran (`run_index` orders the replays of an entry). Replays under the same optimizer settings are summarised together as mean, min, max and sample count; one sample is printed as "n=1, not a distribution". Tokens are the primary metric. `cost_usd` is as reported by the agent runtime and does not reconcile with tokens at fixed prices, so treat it as secondary.

Each replay record under `.ta/golden/<id>/replays/<run-id>.json` holds its own check result: the command line, start and finish times, exit code, the last 4 KB of stdout and stderr, and parsed `cargo test` counts. Records are keyed by the unique run id and are never overwritten; a collision is an error.

Diffs are stored as real unified diffs with 3 lines of context, and their counts equal `git diff --numstat`. Entries captured before this was fixed hold changed-lines-only diffs whose counts were inflated for files with large test modules. `ta golden recompute <id> --dry-run` shows what would change; without `--dry-run` it writes the corrected numbers to a separate `recomputed` field and leaves the original numbers alone. A diff without context is flagged, not guessed, unless you pass `--reconstruct`, which rebuilds the real changes from the stored changed lines and labels them as reconstructed.

The verdict is:

| Verdict | Meaning |
|---|---|
| `equivalent` | The check did not fail and the diff is at least 80% similar to the baseline's. With no check defined, this rests on diff similarity alone. |
| `differs` | The run finished and the check did not fail, but the diff is less than 80% similar. |
| `failed` | The check failed, the replay hit a budget ceiling, or it produced no result to compare. |

Anything that is not `equivalent` is listed for human review and is never accepted automatically. One replay is one sample, since agent runs vary: repeat a replay before acting on a borderline result. Turns are not recorded by the agent runtime, so they are not compared. The `--check` command runs with no timeout, so keep it fast. Use `--json` on `list` and `report` for scripting.

### Viewing aggregate stats

```bash
ta stats velocity                            # aggregate + per-contributor + conflict warnings
ta stats velocity --since 2026-01-01         # since a date
ta stats velocity --phase-prefix 0.15        # only v0.15.x phases
ta stats velocity --json                     # raw JSON (includes by_contributor, phase_conflicts)
```

`ta stats velocity` merges both files (dedup by goal_id) and always shows three sections:

1. **Overall aggregate** — totals, outcomes, build time percentiles, total cost
2. **Per-contributor breakdown** — from committed history entries only (requires `velocity-history.jsonl`)
3. **Phase conflict warnings** — plan phases where more than one person submitted work

Example output:

```
Velocity Stats
──────────────────────────────────────────────────
  Total goals:        42
  Applied:            38 (90%)
  Denied:             2 (5%)
  Cancelled:          1 (2%)
  Failed:             1 (2%)
──────────────────────────────────────────────────
  Avg build time:     14m 10s
  P90 build time:     28m 5s
  Avg rework time:    2m 0s
  Total rework:       1h 24m
  Total cost:         $12.45
  Avg cost/goal:      $0.33

CONTRIBUTOR       GOALS   APPLIED   AVG BUILD     COST
──────────────────────────────────────────────────────────
alice                28        25     12m 30s    $8.20
bob                  10         9     18m 45s    $3.15
a3f1bc20              4         4      9m 10s    $1.10

⚠  Phase conflicts detected (1 phase):
   v0.15.7 — 3 entries from: alice, bob
   Review these phases to ensure work is not being duplicated.
```

Phase conflicts flag any plan phase where committed entries exist from more than one contributor — useful for catching parallel work before it causes merge problems.

### Per-goal breakdown

```bash
ta stats velocity-detail                        # latest 50 goals (merged)
ta stats velocity-detail --limit 20             # show fewer
ta stats velocity-detail --phase-prefix 0.15    # only v0.15.x phases
ta stats velocity-detail --expand-followups     # show rework rows indented under parent
ta stats velocity-detail --since 2026-03-01 --json
```

The `SOURCE` column shows `shared` for entries present in the committed history or `[local]` for entries that exist only on this machine. The `FOLLOWUPS` column shows how many follow-up goals were applied against each goal (useful for identifying which phases needed rework).

### Shell velocity widget

In the interactive shell (`ta shell`), type `:stats` to see a live velocity summary inline without leaving the session:

```
:stats
```

Output is printed directly into the shell output panel. It shows the same aggregate + contributor breakdown as `ta stats velocity`.

After every `ta draft apply`, a one-line velocity summary is printed in the post-apply status block showing build time and, when available, cost.

### Studio Velocity Dashboard

The Studio UI exposes two API endpoints for the velocity dashboard:

| Endpoint | Query params |
|----------|-------------|
| `GET /api/stats/velocity` | `?since=YYYY-MM-DD`, `?phase_prefix=0.15` |
| `GET /api/stats/velocity-detail` | `?since=YYYY-MM-DD`, `?phase_prefix=0.15`, `?limit=50` |

Both endpoints merge local and committed history, apply optional filters, and return JSON. The `/api/stats/velocity` response includes `aggregate`, `by_contributor`, `phase_conflicts`, and `local_only_count` fields.

### Rework tracking

When a follow-up goal is applied against a parent goal, the parent's entry is updated with:
- `follow_up_count` — number of follow-up goals applied
- `rework_seconds` — total build time of all follow-up goals

This lets you see which phases required extra work and how much time was spent on corrections.

### Migrating local history to shared

`ta draft apply` handles migration automatically. The manual `ta stats migrate` command is retained for legacy use (e.g., importing entries from before automatic migration was added):

```bash
ta stats migrate --dry-run    # preview what would be promoted
ta stats migrate              # promote all local-only entries (deprecated: now automatic)
```

### Exporting history

```bash
ta stats export               # JSON (default, merged view)
ta stats export --format csv  # CSV for spreadsheets
ta stats export --committed-only --format csv  # only committed history
```

The CSV export includes `machine_id`, `committer`, `input_tokens`, `output_tokens`, and `cost_usd` columns in addition to the standard fields.

---

## Optional Tools

TA works out-of-the-box but integrates with several optional external tools to add capabilities like multi-agent orchestration, structured planning, and KPI analytics.

### Listing and installing optional tools

```bash
ta tools list            # show all optional tools and their install status
ta tools install <name>  # install a specific tool
```

Example output of `ta tools list`:

```
Optional tools for Trusted Autonomy:

  claude-flow          ✓ installed
                       Multi-agent orchestration with swarm support (npm)
                       npm install -g claude-flow

  bmad                 ✗ not found
                       Structured multi-role planning: Analyst, Architect, PM roles
                       git clone --depth=1 https://github.com/bmadcode/bmad-method ~/.bmad

  meridian             ✗ not found
                       Velocity reports, cost-per-phase, and goal-alignment scoring (cargo)
                       cargo install meridian

Install missing tools with:  ta tools install <name>
```

### Installing interactively

Run `ta onboard` to walk through Step 4 ("Optional Components"), which presents the same list as a checkbox TUI. Check the tools you want and they will be installed before setup completes.

### Adding a new optional tool

Optional tools are registered in `apps/ta-cli/src/commands/tools.rs` in the `EXTERNAL_TOOLS` array. Each entry requires:

1. An `ExternalTool` entry in `EXTERNAL_TOOLS` with a `name`, `detect_command`, `install_hint`, and `install` method.
2. A `plugins/<name>/plugin.toml` manifest documenting the tool and its TA integration.

---

## Effort & KPI Analytics (Meridian)

[Meridian](https://github.com/Trusted-Autonomy/meridian) is a standalone KPI analytics tool that reads TA's velocity history to produce cost-per-phase breakdowns, throughput reports, and goal-alignment scoring. `ta meridian` is a thin delegation layer so you never need to invoke the `meridian` binary directly.

### Installing Meridian

```bash
cargo install meridian
# or from source:
cargo install --git https://github.com/Trusted-Autonomy/meridian
```

If `meridian` is not on your PATH, `ta meridian` will print install instructions and exit.

### Initializing Meridian in a project

Run this once per project to create `meridian.toml` with starter KPI definitions:

```bash
ta meridian init
```

Edit `meridian.toml` to customize your team's success metrics (throughput targets, cost-per-phase budgets, category weights).

### Analyzing velocity data

```bash
ta meridian analyze
```

Reads `.ta/velocity-history.jsonl` and `.ta/velocity-stats.jsonl` to compute cost-per-phase, throughput, and KPI alignment scores. Output includes a summary table and a per-phase breakdown.

### Surfacing alignment suggestions

```bash
ta meridian suggest
```

Runs Meridian's regression engine against your velocity history to classify past plan phases by business category, score them against the KPIs defined in `meridian.toml`, and surface alignment gaps with concrete suggestions for structuring future phases.

### Aligning Plan Phases to KPIs

The commands above delegate to the `meridian` binary. TA also ships a lightweight, in-process KPI scorer that works without the binary installed — it reads `meridian.toml`'s `[[kpi]]` entries directly and classifies plan phases by keyword overlap with each KPI:

```toml
[[kpi]]
name = "Shipping Velocity"
category = "velocity"
keywords = ["release", "ship", "deploy", "milestone"]
weight = 1.0

[[kpi]]
name = "Reliability"
category = "reliability"
keywords = ["test", "bug", "regression", "fix", "stability"]
```

`weight` defaults to `1.0` and `category` defaults to `"general"` if omitted. This scorer is intentionally simpler than Meridian's own regression engine — it's a fast, always-available approximation, not a replacement for `meridian analyze`/`meridian suggest`.

Score every PLAN.md phase in-process:

```bash
ta meridian suggest --phases
```

Prints a per-phase table with the winning KPI, its category, and a match score, plus a list of phases that didn't match any configured KPI.

See KPI alignment inline in plan status:

```bash
ta plan status --kpi
```

Adds a "KPI Alignment" section to `ta plan status` output (and a `kpi_alignment` field per phase in `--json` output) — computed in-process, no subprocess call. If `meridian.toml` has no `[[kpi]]` entries, this prints a note pointing at `ta meridian init` instead of failing.

`ta run "title" --phase X` also prints a one-line KPI alignment hint for the phase being claimed, when `meridian.toml` is configured — purely informational, it never blocks the run.

### How TA feeds Meridian

TA writes token counts and timing data to `.ta/velocity-history.jsonl` whenever a goal completes. Each entry carries Meridian-compatible fields (`tokens_input`, `tokens_output`) in addition to TA's own cost fields, so Meridian can report actual API cost rather than using time as a cost proxy.

The history file is committed to version control (unlike `velocity-stats.jsonl` which is gitignored), so team members and Meridian always see the full multi-machine history.

### Meridian as an MCP sidecar

When Meridian is installed, TA automatically adds `meridian serve` as an MCP sidecar to every goal. Agents running goals get Meridian's analytics as native tool calls — no manual invocation needed:

| Tool | What it does |
|---|---|
| `meridian_report` | Full velocity + cost-per-phase report |
| `meridian_analyze` | KPI alignment analysis against `meridian.toml` |
| `meridian_kpis` | Current KPI definitions and targets |
| `meridian_suggest` | Alignment suggestions for future plan phases |

The sidecar is added automatically when `meridian` is on your PATH. If Meridian is not installed, goals run as normal without the analytics tools.

### Configuring the Meridian binary path

If `meridian` is installed outside your PATH, set its location in `.ta/daemon.toml`:

```toml
[meridian]
binary = "/usr/local/bin/meridian"
```

You can also override the path for a single session with the `TA_MERIDIAN_BINARY` environment variable:

```bash
TA_MERIDIAN_BINARY=/opt/meridian/bin/meridian ta run "My goal"
```

TA checks in order: `TA_MERIDIAN_BINARY` env var → `daemon.toml [meridian].binary` → PATH (cross-platform, handles Windows PATHEXT).

### Discovering available tools

```bash
ta meridian help
```

Starts a short-lived `meridian serve` session, queries the MCP `tools/list` endpoint, and prints every tool name and description. Use this to see exactly which analytics are available as native tool calls inside a running goal — useful after upgrading Meridian to discover new capabilities.

---

## Human Review Items

When an agent completes a plan phase, most items in the checklist are things the agent verified itself — tests passed, linting clean, files written. But some items can only be verified by a human: checking visual output in an editor, confirming UX wording with a stakeholder, testing a connector against a real project.

The `#### Human Review` subsection marks these explicitly so they are tracked separately and never accidentally checked off by an agent.

### Adding human review items to a phase

In your `PLAN.md`, add a `#### Human Review` subsection inside any phase:

```markdown
### v1.2.0 — My Phase <!-- status: pending -->

#### Items
- [ ] Agent writes the new API handler
- [ ] Tests pass in CI

#### Human Review
- [ ] Smoke-test the new endpoint against the staging server
- [ ] Confirm response format matches the API contract
```

Items under `#### Human Review` are **never checked off by agents**. TA extracts them automatically when a phase is marked done.

### What happens when `ta draft apply` runs

When you apply a draft that marks a phase complete, TA automatically:

1. Extracts any unchecked items under `#### Human Review` in that phase
2. Stores them in `.ta/human-review.jsonl`
3. Prints a summary:

```
Phase v1.2.0 marked done.

Human review items require your attention (2):
  [1] Smoke-test the new endpoint against the staging server
  [2] Confirm response format matches the API contract

Run 'ta plan review complete v1.2.0 <N>' when done, or
    'ta plan review defer v1.2.0 <N> --to <phase>' to reschedule.
```

### Viewing pending review items

```bash
ta plan review                    # all pending items across all phases
ta plan review --phase v1.2.0     # filter to one phase
```

### Closing review items

When you have completed a human review step:

```bash
ta plan review complete v1.2.0 1   # mark item 1 as complete
```

If the item can't be done now and belongs to a later phase:

```bash
ta plan review defer v1.2.0 2 --to v1.3.0   # defer item 2 to v1.3.0
```

### Surfacing in `ta status`

If any human review items are pending, `ta status` shows a reminder:

```
Human review: 2 items pending  (run 'ta plan review' to see them)
```

### Storage

Human review records are stored at `.ta/human-review.jsonl` — one JSON record per item. The file is local-only and gitignored. Each record captures the phase, item index, text, status (`pending`/`complete`/`deferred`), creation time, and optional `deferred_to` phase.

---

## Creative Templates

Templates are project scaffolding packages that include a `workflow.toml`, `.taignore`, optional `memory.toml`, and an onboarding goal prompt. They provide a starting point for common project types.

### Listing templates

```bash
ta template list               # show installed + built-in templates
ta template list --available   # query the community registry
```

### Installing a template

```bash
# Install by registry name
ta template install blender-addon

# Install from GitHub
ta template install github:myorg/my-template

# Install from a local directory
ta template install ./my-local-template

# Install as project-local (overrides global for this project only)
ta template install ./my-template --local
```

### Using a template

```bash
ta new run --template blender-addon --name my-addon
```

### Removing a template

```bash
ta template remove blender-addon
ta template remove blender-addon --local   # remove project-local copy
```

### Publishing a template

```bash
ta template publish ./my-template
```

This computes a SHA-256 of the template directory and prints a submission manifest. Set `TA_TEMPLATE_REGISTRY_TOKEN` to publish to the community registry.

### Searching community templates

```bash
ta template search "blender"
ta template search "python creative"
```

### Template manifest (`template.toml`)

A valid template directory must contain `template.toml`:

```toml
name = "blender-addon"
version = "1.0.0"
description = "Blender Python addon"
tags = ["blender", "python", "creative"]
author = "My Name"
ta_version_min = "0.14.8-alpha"

[verify]
commands = ["python -m py_compile src/**/*.py"]

[files]
workflow_toml = "workflow.toml"
taignore = ".taignore"
```

---

## Plan Wizard and Import

### Interactive plan builder wizard

The plan wizard walks you through creating a `PLAN.md` interactively without needing an agent session:

```bash
ta plan wizard
```

You will be prompted for:
- Project name
- One-sentence description
- Main phases (comma-separated)

The wizard writes a structured `PLAN.md` with versioned phases (`v0.1.0`, `v0.2.0`, ...).

### Importing a description

Convert a free-form description or bulleted list into a `PLAN.md`:

```bash
ta plan import --from docs/features.md
ta plan import --from notes.txt --output PLAN.md
```

The import command handles:
- Bullet points: `- item` or `* item`
- Numbered lists: `1. item` or `1) item`
- Blank-line-separated paragraphs (fallback)

---

## One-Step Publish

`ta publish` combines draft apply, git commit, push, and PR creation into one step:

```bash
ta publish                                    # interactive prompts
ta publish --message "feat: add auth"         # specify commit message
ta publish --message "feat: add auth" --yes   # skip all prompts
```

Behavior:
1. Finds the most recently approved draft in `.ta/pr-packages/`
2. Prompts for a commit message (defaults to the draft title)
3. Applies the draft with `ta draft apply`
4. Stages all changes with `git add -A`
5. Commits with the provided message
6. Pushes to the remote (if git is configured)
7. Creates a GitHub PR with `gh pr create` (if `gh` CLI is available)

---

## Event-Driven Workflows

TA can react to VCS events automatically — no polling, no manual `ta run`. When a GitHub PR is merged, a Perforce changelist is submitted, or commits are pushed to a branch, TA receives the event and fires the matching workflow.

### How It Works

1. Your VCS (GitHub, Perforce, self-hosted git) sends a webhook to TA's daemon.
2. The daemon validates the request, maps it to a TA event (`vcs.pr_merged`, `vcs.branch_pushed`, `vcs.changelist_submitted`), and writes it to `events.jsonl`.
3. Any `[[trigger]]` blocks in `.ta/workflow.toml` that match the event fire immediately.

### GitHub Webhook Setup

**1. Configure the secret in `.ta/daemon.toml`:**

```toml
[webhooks.github]
secret = "<your-webhook-secret>"   # Set this to any random string
```

**2. Add the webhook in GitHub:**

- Go to your repository → Settings → Webhooks → Add webhook
- Payload URL: `https://your-ta-host:7700/api/webhooks/github`
- Content type: `application/json`
- Secret: same value as `[webhooks.github] secret`
- Events: "Pull requests", "Pushes"

For local development, expose the daemon with ngrok:
```bash
ngrok http 7700
# Then use the ngrok URL as the Payload URL
```

**3. Add trigger conditions to `.ta/workflow.toml`:**

```toml
[[trigger]]
event = "vcs.pr_merged"
workflow = "governed-goal"

[trigger.filter]
branch = "main"          # Only trigger when merging into main

[[trigger]]
event = "vcs.branch_pushed"
workflow = "governed-goal"

[trigger.filter]
repo = "org/repo"        # Only this repository
```

**4. Test the setup:**

```bash
ta webhook test github pull_request.closed --branch main
```

### Perforce Trigger Setup

TA's Perforce trigger is a script you **commit to your depot**. Once registered with a one-time admin command, future updates are ordinary depot submits — no server access needed again.

**1. Commit the trigger script to your depot:**

```bash
# Copy into your workspace at the path you'll use for TA triggers
# Adjust the depot path to fit your project (e.g., //your-project/main/.ta/triggers/)
p4 add //depot/.ta/triggers/ta-p4-trigger.sh
# (copy scripts/ta-p4-trigger.sh from the TA install into your workspace mapping first)
p4 submit -d "Add TA VCS event webhook trigger"
```

**2. Register with Perforce (one-time, requires p4 admin):**

```bash
p4 triggers -o > /tmp/p4triggers.txt
```

Add this line under `Triggers:` — replace the placeholders marked with `<>`:

```
ta-cl-submitted change-commit //depot/... "bash -c 'TA_DAEMON_URL=<http://your-ta-host:7700> TA_VCS_SECRET=<your-secret> p4 print -q //depot/.ta/triggers/ta-p4-trigger.sh | bash -s -- %change%'"
```

Then apply:

```bash
p4 triggers -i < /tmp/p4triggers.txt
```

`p4 print -q` fetches the **latest committed version** from the depot each time the trigger fires. The script never lives on the Perforce server filesystem — only in the depot.

**Placeholders to replace:**

| Placeholder | Value |
|---|---|
| `<http://your-ta-host:7700>` | URL of the machine running the TA daemon |
| `<your-secret>` | `[webhooks.vcs] secret` from `.ta/daemon.toml` (empty = localhost-only, no auth) |
| `//depot/.ta/triggers/...` | The depot path where you committed the script in step 1 |
| `//depot/...` (first field) | Narrow this to the paths that should fire — e.g., `//depot/main/...` |

**3. Configure in `.ta/daemon.toml`:**

```toml
[webhooks.vcs]
secret = "<your-vcs-secret>"
```

**4. Add trigger condition to `.ta/workflow.toml`:**

```toml
[[trigger]]
event = "vcs.changelist_submitted"
workflow = "governed-goal"

[trigger.filter]
depot_path = "//depot/main/..."
```

**5. Verify:**

```bash
ta webhook test vcs changelist_submitted --change 12345 --depot //depot/main/...
```

**Updating the trigger:** Submit a new version to the depot. The next changelist that fires the trigger automatically uses the updated script. No server access required.

### Git Post-Receive Hook (Self-Hosted Git)

For self-hosted Gitea, GitLab, Bitbucket Server, or Gitolite:

```bash
# Copy the hook script
cp scripts/ta-git-post-receive.sh /path/to/repo.git/hooks/post-receive
chmod +x /path/to/repo.git/hooks/post-receive

# Set the repo name (optional — defaults to directory name)
export TA_REPO_NAME=org/repo
```

For localhost git servers (hook runs on same machine as TA daemon), no secret is needed. For remote hook execution:

```bash
export TA_VCS_SECRET=your-vcs-secret
```

**Trigger condition:**

```toml
[[trigger]]
event = "vcs.branch_pushed"
workflow = "governed-goal"

[trigger.filter]
branch = "main"
```

### Testing Webhook Triggers

Use `ta webhook test` to simulate events without a real VCS:

```bash
# Test a GitHub PR merge
ta webhook test github pull_request.closed --branch main --pr 123

# Test a Perforce changelist submit
ta webhook test vcs changelist_submitted --change 12345 --depot //depot/main/...

# Test a branch push
ta webhook test vcs branch_pushed --branch main --repo org/repo
```

If the event is accepted and matches a trigger, you'll see:
```
Webhook accepted
  Event ID:   a1b2c3d4-...
  Event type: vcs.pr_merged

Check events: ta events list
```

If no trigger matches:
```
Event sent but not matched by any workflow trigger.
To trigger a workflow, add a [[trigger]] block to .ta/workflow.toml:
  [[trigger]]
  event = "vcs.pr_merged"
  workflow = "governed-goal"
```

### SA Cloud Webhook Relay (Coming Soon)

For teams where the TA daemon runs on a machine without a public IP, SA provides a cloud relay that tunnels VCS events through HTTPS to your local daemon.

Configure in `.ta/daemon.toml`:

```toml
[webhooks.relay]
endpoint = "https://relay.secureautonomy.dev"
secret = "<your-relay-secret>"
poll_secs = 30      # How often the daemon reconnects (default: 30)
```

The relay configuration structure is available now so SA can build the relay service. Watch for updates.

---

## Roadmap

### What's Done

TA has a working end-to-end workflow: staging isolation, agent wrapping, draft review with per-artifact approval, follow-up iterations, macro goals with inner-loop review, interactive sessions, plan tracking, release pipelines, behavioral drift detection, access constitutions, alignment profiles, decision observability, credential management, MCP tool call interception, web review UI, webhook review channels, persistent context memory with semantic search, session lifecycle management, unified policy configuration (6-layer cascade), resource mediation (extensible by URI scheme), pluggable channel registry, API mediation for MCP tool calls, agent-guided project setup, project template initialization, interactive developer loop (`ta dev`), extensible agent framework registry with auto-detection, daemon HTTP API with SSE events and agent session management, an interactive terminal shell (`ta shell`), and a pluggable workflow engine for multi-stage, multi-role orchestration with verdict scoring and human-in-the-loop interaction, multi-project office management, channel plugin system (Discord, Slack, Email), external workflow and agent definitions, release pipeline hardening with interactive mode, conversational project bootstrapping via interactive mode, external channel delivery, multi-language plugin builds, platform installers (macOS DMG, Windows MSI), feature velocity telemetry, local model agent support (ta-agent-ollama, experimental), advanced swarm orchestration with sub-goals and department routing, VCS-aware team setup with large-workspace staging, watchdog/exit-handler race fixes with goal recovery, product constitution framework with cross-language templates, agent sandboxing (macOS sandbox-exec, Linux bwrap, experimental), hardware attestation with Ed25519 verifiable audit trails, and multi-party approval governance.

### Phase Status

| Phase | Description | Status |
|-------|-------------|--------|
| Phase 0 | Repo layout and core data model | Done |
| Phase 1 | Kernel: audit, policy, changeset, workspace | Done |
| Phase 2 | MCP gateway, goal lifecycle, CLI | Done |
| Phase 3 | Transparent overlay mediation | Done |
| Phase 4a | Agent prompt enhancement | Done |
| Phase 4a.1 | Plan tracking and lifecycle | Done |
| Phase 4b | Per-artifact review model | Done |
| Phase 4c | Selective review CLI | Done |
| v0.1 | Public preview and call for feedback | Deferred |
| v0.1.1 | Release automation and binary distribution | Deferred |
| v0.1.2 | Follow-up goals and iterative review | Done |
| v0.2.0 | SubmitAdapter trait and git implementation | Done |
| v0.2.1 | Concurrent session conflict detection | Done |
| v0.2.2 | External diff routing | Done |
| v0.2.3 | Tiered diff explanations and output adapters | Done |
| v0.2.4 | Terminology and positioning pass | Done |
| v0.3.0 | Review sessions | Done |
| v0.3.0.1 | Consolidate pr.rs into draft.rs | Done |
| v0.3.1 | Plan lifecycle automation | Done |
| v0.3.1.1 | Configurable plan format parsing | Done |
| v0.3.1.2 | Interactive session orchestration | Done |
| v0.3.2 | Configurable release pipeline | Done |
| v0.3.3 | Decision observability and reasoning capture | Done |
| v0.3.4 | Draft amendment and targeted re-work | Done |
| v0.3.5 | Release pipeline fixes | Done |
| v0.3.6 | Draft lifecycle hygiene | Done |
| v0.4.0 | Alignment profiles and policy compiler | Done |
| v0.4.1 | Macro goals and inner-loop iteration | Done |
| v0.4.1.1 | Runtime channel architecture | Done |
| v0.4.1.2 | Follow-up draft continuity | Done |
| v0.4.2 | Behavioral drift detection | Done |
| v0.4.3 | Access constitutions | Done |
| v0.4.4 | Interactive session completion (PTY) | Done |
| v0.4.5 | CLI UX polish | Done |
| v0.5.0 | Credential broker and identity abstraction | Done |
| v0.5.1 | MCP tool call interception | Done |
| v0.5.2 | Minimal web review UI | Done |
| v0.5.3 | ReviewChannel adapters (webhook) | Done |
| v0.5.4 | Context memory store | Done |
| v0.5.5 | RuVector memory backend (semantic search, HNSW indexing) | Done |
| v0.5.6 | Framework-agnostic agent state (auto-capture, context injection) | Done |
| v0.5.7 | Semantic memory queries and memory dashboard | Done |
| v0.6.0 | Session & human control plane | Done |
| v0.6.1 | Unified policy config | Done |
| v0.6.2 | Resource mediation trait | Done |
| v0.6.3 | Active memory injection (project-aware keys, phase tagging, smart context) | Done |

### v0.6 -- Platform Substrate

| Phase | Description | Status |
|-------|-------------|--------|
| v0.6.0 | Session & human control plane (TaSession, SessionManager, CLI commands) | Done |
| v0.6.1 | Unified policy config (PolicyDocument, PolicyCascade, PolicyContext) | Done |
| v0.6.2 | Resource mediation trait (ResourceMediator, FsMediator, MediatorRegistry) | Done |
| v0.6.3 | Active memory injection (project-aware keys, smart context injection) | Done |

### v0.7 -- Extensibility

| Phase | Description | Status |
|-------|-------------|--------|
| v0.7.0 | Channel registry (pluggable IO channels, ChannelFactory, ChannelRegistry) | Done |
| v0.7.1 | API mediator (MCP tool call staging via ResourceMediator) | Done |
| v0.7.2 | Agent-guided setup (`ta setup wizard/refine/show`) | Done |
| v0.7.3 | Project templates and `ta init` (5 built-in templates) | Done |
| v0.7.4 | Memory & config cleanup (backend toggle, guidance domain classification) | Done |
| v0.7.5 | Interactive session fixes & cross-platform release | Done |
| v0.7.6 | Interactive developer loop (`ta dev`) | Done |
| v0.7.7 | Agent framework registry & setup integration | Done |

### v0.8+ — Event System through Channels & Plugins

| Phase | Description | Status |
|-------|-------------|--------|
| v0.8.0 | Event system and subscription API | Done |
| v0.8.1 | Solution memory export | Done |
| v0.8.2 | Developer loop refinements and orchestrator wiring | Done |
| v0.9.0 | Distribution and packaging (Dockerfile, install.sh, PWA) | Done |
| v0.9.1 | Native Windows support (CI, cross-platform builds) | Done |
| v0.9.2 | Sandbox runner (command allowlisting, path escape detection) | Done |
| v0.9.3 | Dev loop access hardening (`--unrestricted`, audit, CallerMode) | Done |
| v0.9.4 | Orchestrator event wiring and gateway refactor | Done |
| v0.9.4.1 | Event emission plumbing fix | Done |
| v0.9.5 | Enhanced draft view output | Done |
| v0.9.5.1 | Goal lifecycle hygiene and orchestrator fixes | Done |
| v0.9.6 | Orchestrator API and goal-scoped agent tracking | Done |
| v0.9.7 | Daemon API expansion (HTTP API, SSE events, agent sessions) | Done |
| v0.9.8 | Interactive TA shell (`ta shell` REPL, daemon client) | Done |
| v0.9.8.1 | Auto-approval, lifecycle hygiene & operational polish | Done |
| v0.9.8.1.1 | Unified allow/deny list pattern | Done |
| v0.9.8.2 | Pluggable workflow engine & framework integration | Done |
| v0.9.8.3 | Full TUI shell (ratatui) | Done |
| v0.9.8.4 | VCS adapter abstraction & plugin architecture | Done |
| v0.9.9 | Conversational project bootstrapping (`ta new`) | Pending |
| v0.9.9.1 | Interactive mode core plumbing | Done |
| v0.9.9.2 | Shell TUI interactive mode | Done |
| v0.9.9.3 | `ta plan from <doc>` wrapper | Done |
| v0.9.9.4 | External channel delivery | Done |
| v0.9.9.5 | Workflow & agent authoring tooling | Done |
| v0.9.10 | Multi-project daemon & office configuration | Done |
| v0.10.0 | Gateway channel wiring & multi-channel routing | Done |
| v0.10.1 | Native Discord channel | Done |
| v0.10.2 | Channel plugin loading (multi-language) | Done |
| v0.10.2.1 | Refactor Discord channel to external plugin | Done |
| v0.10.2.2 | `ta plugin build` command | Done |
| v0.10.3 | Slack channel plugin | Done |
| v0.10.4 | Email channel plugin | Done |
| v0.10.5 | External workflow & agent definitions | Done |
| v0.10.6 | Release process hardening & interactive release flow | Done |
| v0.10.7 | Documentation review & consolidation | Done |
| v0.10.8 | Pre-draft verification gate | Done |
| v0.10.9 | Smart follow-up UX | Done |
| v0.10.10 | Daemon version guard | Done |
| v0.10.11 | Shell TUI UX overhaul | Done |
| v0.10.12 | Streaming agent Q&A & status bar enhancements | Done |
| v0.10.13 | `ta plan add` command (agent-powered plan updates) | Done |
| v0.10.14 | Deferred items: shell & agent UX | Done |
| v0.10.15 | Deferred items: observability & audit | Done |
| v0.10.16 | Deferred items: platform & channel hardening | Done |
| v0.10.17 | `ta new` — conversational project bootstrapping | Done |
| v0.10.17.1 | Shell reliability & command timeout fixes | Done |
| v0.10.18 | Deferred items: workflow & multi-project | Done |
| v0.10.18.1 | Developer loop: verification, notifications & shell fixes | Done |
| v0.10.18.2 | Shell TUI: scrollback & command output visibility | In Progress |
| v0.10.18.3 | Verification streaming, heartbeat & configurable timeout | In Progress |
| v0.10.18.4 | Live agent output in shell & terms consent | Done |
| v0.10.18.5 | Agent stdin relay & interactive prompt handling | Done |
| v0.10.18.6 | `ta daemon` subcommand (start/stop/restart/status/log) | Done |
| v0.10.18.7 | Per-platform icon packaging | Done |
| v0.11.0 | Event-driven agent routing | Done |
| v0.11.0.1 | Draft apply defaults & CLI flag cleanup | Done |
| v0.11.1 | `SourceAdapter` unification & `ta sync` | Done |
| v0.11.2 | `BuildAdapter` & `ta build` | Done |
| v0.11.2.1 | Shell agent routing, TUI mouse fix & agent output diagnostics | Done |
| v0.11.2.2 | Agent output schema engine | Done |
| v0.11.2.3 | Goal & draft unified UX (tags, VCS tracking, auto-merge, heartbeat) | Done |
| v0.11.2.4 | Daemon watchdog & process liveness (zombie detection, stale questions, health events) | Done |
| v0.11.2.5 | Prompt detection hardening & version housekeeping | Done |
| v0.11.3 | Self-service operations, draft amend & plan intelligence | Done |
| v0.11.3.1 | Shell scroll & help | Done |
| v0.11.4 | Plugin registry & project manifest (`ta setup resolve`, daemon enforcement) | Done |
| v0.11.4.1 | Shell reliability: command output, text selection & heartbeat polish | Done |
| v0.11.4.2 | Shell mouse & agent session fix (scroll+selection, persistent QA, input threading) | Done |
| v0.11.4.3 | Smart input routing & intent disambiguation | Done |
| v0.11.4.4 | Constitution compliance remediation | Done |
| v0.11.4.5 | Shell large-paste compaction | Done |
| v0.11.5 | Web shell UX, agent transparency & parallel sessions | Done |
| v0.11.6 | Constitution audit completion | Done |
| v0.11.7 | Web shell stream UX polish | Done |
| v0.12.0 | Template projects & bootstrap flow | Done |
| v0.12.0.1 | PR merge & main sync completion | Done |
| v0.12.0.2 | VCS adapter externalization | Done |
| v0.12.1 | Discord channel polish | Done |
| v0.12.2 | Shell paste-at-end UX | Done |
| v0.12.2.1 | Draft compositing: parent + child chain merge | Done |
| v0.12.2.2 | Draft apply: transactional rollback on validation failure | Done |
| v0.12.2.3 | Follow-up draft completeness & injection cleanup | Done |
| v0.12.3 | Shell multi-agent UX & resilience | Done |
| v0.12.4 | Plugin template publication & registry bootstrap | Done |
| v0.12.4.1 | Shell: clear working indicator & auto-scroll fix + channel goal input | Done |
| v0.12.5 | Semantic memory: RuVector backing store & context injection | Done |
| v0.12.6 | Goal lifecycle observability & channel notification reliability | Done |
| v0.12.7 | Shell UX: working indicator clearance & scroll reliability | Done |
| v0.12.8 | Alpha bug-fixes: Discord notification flood & draft CLI disconnect | Done |
| v0.13.0 | Reflink/COW overlay optimization (APFS + Btrfs zero-cost staging) | Done |
| v0.13.1 | Autonomous operations & self-healing daemon | Done |
| v0.13.1.6 | Intelligent surface & operational runbooks | Done |
| v0.13.2 | MCP transport abstraction (TCP/Unix socket) | Done |
| v0.13.3 | Runtime adapter trait & pluggable agent runtimes | Done |
| v0.13.4 | External action governance framework (policy, capture, rate limiting, dry-run) | Done |
| v0.13.6 | Community Knowledge Hub plugin (Context Hub integration, `ta community` CLI) | Done |
| v0.13.7 | Goal workflows: serial chains, parallel swarms & office routing | Done |
| v0.13.8 | Agent framework: pluggable backends with shared memory | Done |
| v0.13.9 | Product constitution framework | Done |
| v0.13.10 | Feature velocity stats & outcome telemetry (`ta stats velocity/velocity-detail/export`) | Done |
| v0.13.11 | Platform installers — macOS DMG, Windows MSI, WiX v4 | Done |
| v0.13.12 | Beta bug bash & polish — staging guard, startup profiler, GC lockfile | Done |
| v0.13.13 | VCS-aware team setup & large-workspace staging | Done |
| v0.13.14 | Watchdog/exit-handler race & goal recovery (`ta goal recover`) | Done |
| v0.13.15 | Fix pass, cross-language onboarding & constitution completion | Done |
| v0.13.16 | Local model agent (ta-agent-ollama, experimental) & advanced swarm orchestration | Done |
| v0.13.17.5 | Gitignored artifact detection & human review gate — `.mcp.json` excluded from diffs, gitignore-aware `git add`, `ta draft view` ignored artifacts section | Done |
| v0.14.0 | Agent sandboxing — macOS sandbox-exec, Linux bwrap (experimental) | Done |
| v0.14.1 | Hardware attestation & verifiable audit trails (Ed25519, `ta audit verify-attestation`) | Done |
| v0.14.2 | Multi-party approval & threshold governance (`ta draft approve --as`, `--override`) | Done |
| v0.14.3 | Plan phase ordering enforcement (`ta plan status --check-order`) | Done |
| v0.14.3.1 | CLAUDE.md context budget & injection trim (`ta context size`, windowed plan checklist) | Done |
| v0.14.3.2 | Full MCP lazy context (`context_mode = "mcp"/"hybrid"`, `ta_plan_status` tool) | Done |
| v0.14.4 | Central daemon & multi-user deployment | Pending |
| v0.14.5 | Enterprise identity & SSO integration | Pending |
| v0.14.6 | Compliance-ready audit ledger (builds on v0.14.4 Central Daemon) | Pending |
| v0.14.6.5 | Pluggable memory backends (ExternalMemoryAdapter, Supermemory plugin) | Pending |
| v0.14.7 | Draft view polish — agent decision log, collapsible HTML | Pending |
| v0.14.9 | Qwen3.5 local agent profiles & Ollama install flow | Done |
| v0.14.9.1 | Shell paste & tail reliability (Ctrl+V clipboard, auto-tail resume) | Done |
| v0.14.18 | TA Studio: Multi-Project Support, Project Browser & Platform Launchers | Done |
| v0.14.19 | TA Studio: Plan Tab (Phase Browser, One-Click Run & Custom Goals) | Done |
| v0.14.20 | TA Studio: Workflows, Agent Personas & New Project Wizard | Done |
| v0.15.0 | VS Code extension | Pending |
| v0.15.1 | JetBrains plugin (PyCharm / WebStorm / IntelliJ) | Pending |
| v0.15.2 | Neovim plugin | Pending |
| v0.16.0 | Stable & nightly release channels | Pending |
| v0.16.1 | Homebrew tap | Pending |
| v0.16.2 | VCS-agnostic release pipeline | Pending |
| v0.17.0.7 | Context Compression via headroom proxy (`ta compression` CLI, HeadroomSupervisor, per-agent config) | Done |
| v0.17.1 | Database Proxy — Postgres/MySQL/SQLite as external `db` plugins, sandbox network-policy enforcement, `db_query` constitution rules | Done |

See [PLAN.md](../PLAN.md) for full details on each phase.

---

## Using TA with Python, TypeScript, and Node.js

TA works with any language ecosystem. This section shows complete onboarding examples for Python, TypeScript, and Node.js projects, with language-specific `workflow.toml`, `.taignore`, and `constitution.toml`.

### Why `.taignore` matters for non-Rust projects

Without `.taignore`, staging copies `node_modules/` (200MB+) or `.venv/` into every staging directory, making first-time staging extremely slow. TA applies default excludes automatically (`target/`, `node_modules/`, `__pycache__/`, `.venv/`, `dist/`, `build/`, `.next/`, `.cache/`) but you can customize them via `.taignore` at the project root.

```
# .taignore — place at project root
# Lines starting with # are comments; blank lines ignored.
# dirname/   — exclude any directory with this name at any depth
# *.ext      — exclude files with this extension

# Python
__pycache__/
*.pyc
.venv/
venv/
*.egg-info/

# IDE
.idea/
.vscode/
*.swp
.DS_Store
```

`ta init` generates a pre-populated `.taignore` automatically. For existing projects, create it manually at the project root or run:

```bash
ta init run --detect    # auto-detects language, writes .taignore + .ta/ config
```

---

### Python

**1. Initialize TA** in an existing Python project:

```bash
ta init run --template python
```

This writes:
- `.ta/workflow.toml` with `ruff`, `mypy`, and `pytest` verify commands
- `.taignore` excluding `__pycache__/`, `.venv/`, `*.pyc`, `*.egg-info/`
- `.ta/constitution.toml` extending `ta-default` with Python validate steps

**2. Verify configuration** (`.ta/workflow.toml`):

```toml
# TA Workflow Configuration

[memory.auto_capture]
on_goal_complete = true
on_draft_reject  = true

[verify]
commands = [
    "ruff check .",
    "mypy src/",
    "pytest",
]
on_failure = "block"
timeout    = 300

[submit.git]
branch_prefix = "ta/"
auto_review   = true
```

**3. Constitution** (`.ta/constitution.toml`):

```toml
extends = "ta-default"   # inherits TA's injection/cleanup rules

[scan]
include      = ["src/"]
on_violation = "warn"

[[validate]]
stage      = "pre_draft_build"
commands   = ["ruff check .", "mypy src/"]
on_failure = "block"

[[validate]]
stage      = "pre_draft_apply"
commands   = ["pytest"]
on_failure = "warn"
```

**4. First goal**:

```bash
ta run "Add FastAPI health endpoint"
```

**Common pitfalls**:
- Ensure `.venv/` is in `.taignore` (default) so the virtual environment is never staged.
- Run `mypy` with `--ignore-missing-imports` if the project uses untyped third-party packages.
- If `pytest` needs `PYTHONPATH`, set it in `[verify]` env: `commands = ["PYTHONPATH=src pytest"]`.

---

### TypeScript

**1. Initialize TA** in an existing TypeScript project:

```bash
ta init run --template typescript
```

This writes:
- `.ta/workflow.toml` with `npm run typecheck`, `npm test`, `npm run lint`
- `.taignore` excluding `node_modules/`, `dist/`, `.next/`, `build/`

**2. Workflow config** (`.ta/workflow.toml`):

```toml
[verify]
commands = [
    "npm run typecheck",
    "npm test",
    "npm run lint",
]
on_failure = "block"
timeout    = 300

[submit.git]
branch_prefix = "ta/"
auto_review   = true
```

**3. `.taignore`**:

```
# TypeScript/JavaScript
node_modules/
dist/
build/
.next/
.cache/

# IDE and OS
.idea/
.vscode/
.DS_Store
```

**Common pitfalls**:
- `node_modules/` exclusion is critical — without it, staging a typical Next.js project copies hundreds of MB.
- Map `npm run typecheck` to `tsc --noEmit` in `package.json` for consistent behavior.
- If tests require a running server, use `vitest` or `jest --passWithNoTests` to avoid hangs.

---

### Node.js (JavaScript, no TypeScript)

**1. Initialize TA**:

```bash
ta init run --template nodejs
```

**2. Workflow config** (`.ta/workflow.toml`):

```toml
[verify]
commands = [
    "node --check src/index.js",
    "npm run lint",
    "npm test",
]
on_failure = "block"
timeout    = 300
```

**3. Constitution with `extends`**:

```toml
extends = "ta-default"

[scan]
include      = ["src/"]
exclude      = ["node_modules/"]
on_violation = "warn"
```

---

### Cross-language `.ta/constitution.toml` with language template

Instead of writing the constitution config by hand, use:

```bash
ta constitution init-toml --template python      # Python verify steps
ta constitution init-toml --template typescript  # TypeScript verify steps
ta constitution init-toml --template nodejs      # Node.js verify steps
ta constitution init-toml --template go          # Go verify steps
ta constitution init-toml                        # auto-detects language
```

Each template extends `ta-default` (inheriting injection/cleanup rules) and pre-populates language-appropriate `validate` steps.

### VCS submit workflow

By default, `ta draft apply` (without `--no-submit`) creates a branch and pull request using the configured adapter. To align with your team's branch naming:

```toml
# .ta/workflow.toml
[submit.git]
branch_prefix = "feature/"   # or "ta/", "agent/", etc.
auto_review   = true         # automatically open a PR
```

`ta setup wizard` generates this section automatically with `branch_prefix = "ta/"`. Adjust it to match your team's convention.

---

## Setting Up TA for Your Team

TA distinguishes between **shared configuration** (checked into VCS, reviewed as normal PRs) and **local runtime state** (machine-specific, should be ignored by your VCS). This section explains the split, how to configure your VCS ignore rules, and how to optimize staging for large workspaces.

### Shared vs Local Files

**Commit these to VCS** — they encode team policy and agent definitions:

| File / Directory | Purpose |
|---|---|
| `.ta/workflow.toml` | Staging strategy, verify commands, channel config |
| `.ta/policy.yaml` | Action governance and auto-approval rules |
| `.ta/constitution.toml` | Behavioral contract for agents |
| `.ta/memory.toml` | Persistent memory backend config |
| `.ta/agents/` | Agent configuration files |
| `.ta/constitutions/` | Constitution documents |
| `.ta/templates/` | Project templates |

**Never commit these** — they are local runtime state and change on every machine:

| File / Directory | Why not commit |
|---|---|
| `.ta/staging/` | Agent workspaces (gigabytes on game projects) |
| `.ta/goals/` | Goal run history and state files |
| `.ta/events/` | Event stream log |
| `.ta/daemon.toml` | Machine-local daemon configuration |
| `.ta/audit-ledger.jsonl` | Audit log (environment-specific) |
| `.ta/velocity-stats.jsonl` | Per-machine velocity stats |
| `.ta/release-history.json` | Release tracking (written by `ta release run`) |
| `.ta/plan_history.jsonl` | Phase-transition history (timestamps differ per developer) |

To audit the current split for your project:

```bash
ta plan shared
```

### Generating VCS Ignore Rules

Run this once per project clone to add the TA block to your VCS ignore file:

```bash
ta setup vcs                        # auto-detect the VCS, update .gitignore / .p4ignore / svn:ignore
ta setup vcs --dry-run              # preview what would change without writing
ta setup vcs --dry-run --json       # machine-readable detection, evidence and changes
ta setup vcs --vcs svn              # force a VCS (git, svn, perforce, none, or a plugin name)
ta setup vcs --force                # rewrite the TA block (e.g. after upgrading TA)
ta setup vcs --project-type rust    # pre-populate [commit] auto_stage with Cargo.lock
ta setup vcs --project-type node    # pre-populate with package-lock.json
ta setup vcs --project-type python  # pre-populate with poetry.lock / Pipfile.lock
ta setup vcs --project-type go      # pre-populate with go.sum
```

`ta setup vcs` also auto-detects lock files on disk and adds them to `[commit] auto_stage` in `.ta/workflow.toml` (if it exists). This ensures that lock files regenerated during the verify step are always committed alongside the code change that triggered them.

For Git projects, this appends a block to `.gitignore`:

```
# Trusted Autonomy — local runtime state (do not commit)
.ta/daemon.toml
.ta/daemon.local.toml
.ta/staging/
.ta/goals/
.ta/events/
...
```

For Perforce projects, it writes the same entries to `.p4ignore`. If `P4IGNORE` is not set, TA prints a reminder:

```
⚠ Perforce: P4IGNORE env var is not set.
  TA wrote local-only paths to .p4ignore, but Perforce won't use it until:
    export P4IGNORE=.p4ignore   (add to your shell profile)
```

### How `ta setup vcs` picks the VCS (detection evidence)

One detector is shared by `ta init`, `ta setup vcs` and `ta doctor`. It recognizes git, Subversion (`svn`), Perforce, VCS adapter plugins, and `none`. Every run prints the markers that led to the choice, so you can see why:

```
VCS: git (detected)
  evidence: .git at .git: .git directory present in the project root
```

A marker in the project root beats one in an enclosing directory, which beats an environment variable (`P4PORT`, `P4CLIENT`; the value is never printed or stored). Within the same level the order is git, svn, perforce, plugin. Markers that were found but lost are listed as `also found (not used)`. In an empty tree the output lists everything that was checked.

For scripts and installers, `--json` prints one document instead of text. It is safe with `--dry-run`:

```bash
ta setup vcs --dry-run --json
ta init --json
```

```json
{
  "schema_version": 1,
  "dry_run": true,
  "forced": false,
  "source": "detected",
  "kind": "git",
  "plugin": null,
  "detection": {
    "schema_version": 1,
    "kind": "git",
    "plugin": null,
    "evidence": [
      { "kind": "git", "plugin": null, "marker": ".git", "path": ".git",
        "reason": ".git directory present in the project root" }
    ],
    "ignored_evidence": [],
    "checked": [".git", ".svn", ".p4config"]
  },
  "ignore": {
    "target": ".gitignore",
    "action": "would_update",
    "added_entries": [".ta/staging/"],
    "preserved_unrecognized": [],
    "note": null
  },
  "workflow_changes": [],
  "notes": []
}
```

- `kind` is `git`, `svn`, `perforce`, `none` or `plugin` (then `plugin` holds the plugin name).
- `evidence` lists what supports the chosen kind; `ignored_evidence` lists markers for other kinds that lost.
- Paths use forward slashes on every platform and are relative to the project root; a marker found in an enclosing directory is an absolute path, and an environment variable appears as `env:P4PORT`.
- `source` is `override` when `--vcs` was given. `detection` still shows what was found.
- `ignore.action` is one of `created`, `updated`, `unchanged`, `would_create`, `would_update`, `skipped`. `ta init --json` wraps the same document as its `vcs` field, next to `project`, `already_initialized`, `created` and `skipped`.
- The JSON Schemas are `schema/vcs_setup_report.schema.json`, `schema/vcs_detection.schema.json` and `schema/init_report.schema.json`.

**Subversion.** `ta setup vcs --vcs svn` adds TA's local paths to the `svn:ignore` property of the `.ta` directory. `svn:ignore` has no comment syntax, so TA has no block to own: it only ever appends missing patterns and never removes, reorders or rewrites a line you already have. The change is a working copy modification you commit yourself. `.ta` must be under version control first (`svn add --depth=empty .ta`); if it is not, or `svn` is not installed, TA says so, changes nothing and exits non-zero.

**VCS adapter plugins.** A plugin can declare detection markers in its `plugin.toml`:

```toml
[detect]
markers = [".hg"]
```

When one of those exists in the project root and no built-in marker does, the kind is `plugin`. TA does not know a plugin's ignore format, so it writes no ignore file and prints what to add by hand. A plugin cannot take the names `git`, `svn`, `perforce` or `none`.

**Re-running.** `ta setup vcs` only touches the TA block of the ignore file: everything else in the file, including its line endings (CRLF stays CRLF), is left exactly as it was. If the block is present but out of date (for example it predates `.ta/setup-progress.json`), a plain run refreshes it in place and lists the entries it added; `--force` is only needed to rewrite a block that is already complete. `ta init` runs the same step every time, including on an already-initialized project, and reports what changed.

**`--force` never silently drops lines it doesn't recognize.** If you've manually added a `.ta/`-prefixed entry to your ignore file that isn't one of TA's own known paths, `ta setup vcs --force` preserves it as-is and prints a warning instead of removing it:

```
⚠ Found 1 unrecognized .ta/-prefixed line(s) in .gitignore that are not in
  LOCAL_TA_PATHS/SHARED_TA_PATHS (crates/ta-workspace/src/partitioning.rs):
      .ta/some-real-file.jsonl
  Preserved as-is — not removed. If this protects a real TA runtime file,
  register it in LOCAL_TA_PATHS so future `--force` runs regenerate it consistently.
```

### Team Onboarding Workflow

When a teammate clones the repo for the first time:

```bash
git clone <repo>
cd <project>
ta setup vcs          # add local state to .gitignore
ta setup wizard       # generate .ta/workflow.toml, policy.yaml, etc.
ta doctor             # verify everything looks healthy
ta daemon start       # start the local TA daemon
```

Policy and constitution changes work like any other code change — agents propose them via draft, the team reviews and merges via the normal PR flow.

### Large-Workspace Staging (Smart Mode)

By default (`strategy = "full"`), `ta goal start` copies the entire project into a staging directory. For large workspaces (Unreal Engine, Node projects with `node_modules/`, etc.) this can be slow or impractical.

**Smart mode** symlinks excluded directories instead of copying them. Only the agent-writable subset is physically copied:

```toml
# .ta/workflow.toml
[staging]
strategy = "smart"    # symlink .taignore / excluded dirs
```

With a `.taignore` or `DEFAULT_EXCLUDES` (includes `node_modules/`, `target/`, etc.):

```
Staging: 55 MB copied, 749 GB symlinked (smart mode)  (13,636× reduction) in 0.3s
```

The agent sees the full project layout. Files behind symlinks are read-only (any write attempt will be flagged). Files in the agent-writable area are fully staged and diffed normally.

**Windows ReFS Dev Drive**: On a Windows machine with a ReFS-formatted Dev Drive, use `strategy = "refs-cow"` for instant zero-cost clones via Copy-on-Write. Falls back to `smart` automatically on NTFS volumes.

```toml
[staging]
strategy = "refs-cow"   # Windows ReFS only; auto-falls back to "smart" on NTFS
```

**`ta doctor` staging check**: `ta doctor` warns when `strategy = "full"` and the workspace exceeds 1 GB:

```
  Staging strategy... full (workspace is 42 GB — consider strategy=smart with a .taignore)
    Add to .ta/workflow.toml: [staging]\nstrategy = "smart"
```

---

## Perforce (P4) Project Setup

This section covers the correct Perforce configuration for Windows Unreal Engine projects — including which `.ta/` paths to ignore, how to set required environment variables, and how to commit the output of the onboarding goal.

### What Goes Into the Depot vs. What Stays Local

Do **not** add all of `.ta/` to `.p4ignore`. The shared config files must go into the depot so every developer on the team uses the same policy and agent definitions.

**Commit to depot** (checked into your Perforce stream):

```
.ta/workflow.toml
.ta/policy.yaml
.ta/constitution.toml
.ta/memory.toml
.ta/agents/
.ta/constitutions/
.ta/templates/
```

**Add to `.p4ignore`** — runtime state, developer-local only:

```
# Trusted Autonomy — local runtime state (do not submit)
.ta/daemon.toml
.ta/daemon.local.toml
.ta/staging/
.ta/goals/
.ta/events/
.ta/audit-ledger.jsonl
.ta/velocity-stats.jsonl
.ta/release-history.json
.ta/plan_history.jsonl
.ta/keys/
.mcp.json
ONBOARDING.md
```

### Required Environment Variables (Windows)

Perforce requires these set before `ta daemon start`. Add them to your Windows user environment variables (System → Advanced → Environment Variables) so they persist across sessions:

```powershell
# PowerShell — add to your $PROFILE for persistence
$env:P4PORT   = "ssl:perforce.example.com:1666"
$env:P4USER   = "your-p4-username"
$env:P4CLIENT = "your-workspace-name"   # must match a valid clientspec
$env:P4IGNORE = ".p4ignore"             # required — P4 won't use .p4ignore without this
```

Without `P4IGNORE` set, TA will print a reminder when you run `ta setup vcs`, but Perforce itself will silently ignore your `.p4ignore` file.

### Project Workspace Configuration

Add a `workflow.local.toml` (developer-local, add to `.p4ignore`) to override the shared workspace name:

```toml
# .ta/workflow.local.toml  ← NOT committed to depot
[submit]
adapter = "perforce"
workspace = "yourname-mygame-ws"   # your personal P4CLIENT
```

The shared `.ta/workflow.toml` sets `adapter = "perforce"` without a `workspace` — each developer's local file supplies their own clientspec name.

### Windows Unreal Project Onboarding Walkthrough

**Prerequisites**: Unreal Engine 5.x installed, `p4` CLI on PATH, `ta` installed via MSI, `claude` installed, `ANTHROPIC_API_KEY` set.

```powershell
# 1. Open your project root (the folder with MyGame.uproject)
cd C:\Perforce\MyDepot\MyGame

# 2. Initialize TA with the Unreal template
ta init run --template unreal-cpp
```

This creates:
```
.ta/workflow.toml      ← set adapter = "perforce" automatically
.ta/policy.yaml
.ta/.taignore          ← pre-configured for Unreal (excludes Binaries/, Intermediate/, Saved/)
.ta/agents/            ← BMAD PM/Architect/Dev/QA agent configs
.mcp.json
ONBOARDING.md
```

```powershell
# 3. Generate the correct .p4ignore block
ta setup vcs

# 4. Verify everything looks healthy
ta doctor

# 5. Start the daemon
ta daemon start

# 6. Run the onboarding discovery goal
ta run --objective-file .ta/onboarding-goal.md
```

The agent walks your `Source/`, `Config/`, and `*.uproject` files and writes:
- `docs/architecture.md` — module graph, key classes, build dependencies
- `docs/bmad/prd.md` — inferred product requirements
- `docs/bmad/stories/` — top 5 inferred feature areas as BMAD story stubs

### Committing the Onboarding Output to Perforce

When the discovery goal completes, review and commit in two steps:

```powershell
# Step 1 — review the draft
ta draft list
ta draft view <id>
ta draft approve <id>   # accept the proposed docs

# Step 2 — apply and submit to Perforce
ta draft apply <id>
# This runs: p4 add / p4 edit on changed files, then shelves a pending CL.
# Review the CL in P4V or p4 describe, then submit:
p4 submit -c <CL-number>
```

What gets submitted:
- `docs/architecture.md`, `docs/bmad/prd.md`, `docs/bmad/stories/` — the agent-written discovery docs
- `.ta/workflow.toml`, `.ta/policy.yaml`, `.ta/constitution.toml` — shared TA config
- `.ta/agents/` — BMAD agent definitions
- `.taignore` — shared staging exclusions

What stays local (not submitted):
- `.mcp.json`, `ONBOARDING.md` — already in `.p4ignore`
- `.ta/staging/`, `.ta/goals/`, `.ta/events/` — runtime state, already in `.p4ignore`

### Staging Strategy for Large Unreal Projects

Unreal projects are typically 10–100+ GB. Use smart staging so only the agent-writable subset is physically copied:

```toml
# .ta/workflow.toml
[staging]
strategy = "smart"   # symlinks Binaries/, Intermediate/, Saved/, Plugins/ (read-only for agent)
```

On a Windows ReFS Dev Drive, use `refs-cow` for instant zero-copy staging:

```toml
[staging]
strategy = "refs-cow"   # instant clone via Windows ReFS CoW; auto-falls back to smart on NTFS
```

---

## Project Sessions

A **project session** bridges plan generation and governed execution. Instead of starting a goal from scratch each time, you describe what you want in a brief, let TA generate a structured plan, review each item interactively, and then watch the items execute with human-in-the-loop oversight.

The workflow is:

```
ta new plan --from brief.md     # 1. Generate a PlanDocument from a brief
ta session start <plan-id>      # 2. Instantiate a session from the plan
ta session review               # 3. Accept/skip/defer each item interactively
ta session run                  # 4. Execute accepted items as governed workflow
ta session status               # 5. Monitor progress
```

### Writing a Brief

A brief is a plain-text or Markdown file describing what you want built. Use H2 headings for plan items and bullet lists for acceptance criteria:

```markdown
## Add OAuth2 login
- Users can sign in with GitHub
- Token stored in session, not cookie
- Logout clears all auth state

## Write onboarding guide
- Covers install, first run, and core concepts
- Examples for each command
```

### Generating a Plan

```bash
ta new plan --from brief.md
# plan-id: a3f1c8d2-...

ta new plan --from brief.md --verbose   # show parsed items during generation
```

The `plan-id` is the key used to start a session. The plan is stored in memory under `plan/<uuid>` and is accessible with `ta memory retrieve --key plan/<uuid>`.

### Starting a Session

```bash
ta session start a3f1c8d2-...
# session-id: b9e2d7f4-...
# Session 'Add OAuth2 login + 1 more' created — 2 items in review
```

A session file is written to `.ta/sessions/workflow-<session-id>.json`. Multiple sessions can exist simultaneously, one per plan.

### Reviewing Plan Items

```bash
ta session review                   # review the most recent session
ta session review b9e2d7f4-...      # review a specific session
```

For each item you are prompted:

```
Item 1/2: Add OAuth2 login
  • Users can sign in with GitHub
  • Token stored in session, not cookie
  • Logout clears all auth state

[A]ccept  [S]kip  [D]efer  [Q]uit  >
```

- **Accept** — item enters the execution queue
- **Skip** — item is recorded as skipped and excluded from this run
- **Defer** — item is recorded as deferred (can be revisited in a future session)
- **Quit** — saves current state and exits; you can resume with `ta session review` again

### Running Accepted Items

```bash
ta session run                      # run the most recent session
ta session run b9e2d7f4-...         # run a specific session
ta session run --gate prompt        # pause before applying each draft
ta session run --gate always        # pause before and after each item
ta session run --gate auto          # apply automatically (default)
```

Gate modes:
- **auto** — drafts are applied without prompting (fastest)
- **prompt** — after each goal runs, you see `[A]pply / [S]kip / [Q]uit` before the draft is applied
- **always** — same as prompt, but also pauses if the governed workflow itself requests a human gate

At each gate prompt you can:
- **Apply** — runs `ta draft apply --git-commit` for the item
- **Skip** — marks the item as skipped, moves to the next
- **Quit** — saves session state as Paused; resume later with `ta session run`

### Checking Session Status

```bash
ta session status                   # status of the most recent session
ta session status b9e2d7f4-...      # status of a specific session
```

Example output:

```
Session: b9e2d7f4-...
Plan:    Add OAuth2 login + 1 more   (2 items)
State:   Running

  ✅ Add OAuth2 login          complete  (draft: d5a7...)
  ⏳ Write onboarding guide    running
```

### Listing Sessions

```bash
ta session list                     # list recent TaSession (goal) sessions
ta session list --workflow          # list workflow (project) sessions
ta session projects                 # alias for --workflow list
```

### Resuming After Interruption

If a session is interrupted (Ctrl-C, network drop, or `[Q]uit` at a gate), it is saved with state `Paused`. Resume it:

```bash
ta session run b9e2d7f4-...         # picks up from the first non-terminal item
```

Items that completed before the interruption are not re-run. Items at `AtGate` are re-presented at the gate prompt.

### Session Memory

After each item is applied, TA commits the result to memory:

```
session/<session-id>/applied/<item-id>  →  { goal_id, draft_id, applied_at }
```

This makes session history queryable and surfaces applied outcomes in future conversations.

### Advisor Agent

By default, `ta session run` uses a binary gate prompt (`[A]pply / [S]kip / [Q]uit`) to ask for approval before applying each item. Add `--gate agent` to replace this with an **advisor agent** — a conversational agent that presents what changed in plain English, proactively flags risks, answers your questions, and applies or denies the draft based on your response.

```bash
ta session run --gate agent
ta session run --gate agent --advisor-security suggest
ta session run --gate agent --persona my-advisor
```

Or set `agent` as the default gate when creating the session:

```bash
ta session start <plan-id> --gate agent --advisor-security read_only
```

#### What the advisor does

When an item completes, instead of a prompt, the advisor:

1. Reads the draft package (change summary, decision log, file list).
2. Presents what changed in plain English — no raw diffs unless you ask.
3. Proactively flags concerns: missing tests, breaking changes, incomplete work.
4. Asks: _"Here's what changed. Any concerns before I apply?"_
5. Interprets your response naturally:
   - **"apply"** / **"looks good"** / **"yes"** → approves and applies the draft.
   - **"skip"** / **"no"** / **"don't apply"** → denies the draft, moves to the next item.
   - **"also add X"** / **"fix Y"** → presents the `ta run "..."` command to run next (or fires it in `auto` mode).
   - **"why did you use approach Z?"** → answers from the decision log, then returns to step 2.

#### Security levels

The advisor's autonomy is controlled by `--advisor-security`:

| Level | What the advisor can do |
|-------|------------------------|
| `read_only` (default) | Answer questions and present diffs. Cannot start goals or apply drafts on its own. |
| `suggest` | Presents exact `ta run "..."` commands for you to copy-paste. |
| `auto` | At ≥80% intent confidence, fires `ta run` directly without asking. Still requires explicit approval to apply. |

Configure in `.ta/workflow.toml`:

```toml
[session]
gate = "agent"
advisor_security = "read_only"   # read_only | suggest | auto
```

**`auto` confirms via `ta_human_verify`, not a blocking question.** At `advisor_security = "auto"`, the advisor's confirmation step ("Here's what changed. Any concerns before I apply?") goes through the confidence-gated [`ta_human_verify`](#confidence-gated-verification-ta_human_verify-and-the-red-team-loop) pipeline instead of the always-blocking `ta_ask_human`: a high-confidence/low-risk synthetic review auto-confirms without ever pausing for you, and anything uncertain still escalates to a real question. `read_only` and `suggest` never reach the auto-confirm path, so they keep using the plain blocking `ta_ask_human`. The advisor's own spawned goal is explicitly tagged `--security <level> --workload advisor-review` so `ta-brain::route()` resolves `security_tier` to match `advisor_security` exactly -- it's never independently reclassified from the goal title, which would otherwise let a low-confidence guess silently downgrade `auto` to a blocking escalation.

#### Multi-phase milestone summary

When a session runs multiple phases back-to-back, the advisor presents a structured summary before asking for final approval:

```
--- Phase Run Summary ---
Phases completed: v0.15.14 → v0.15.14.1 → v0.15.14.2

Phase v0.15.14: Hierarchical Workflows
  Decisions: fan-out uses tokio::spawn, milestone draft on phase boundary
  Files changed: 4 (workflow_manager.rs, session.rs, ...)
  [▶ expand diff]

Phase v0.15.14.1: Human Review Items schema
  Decisions: HumanReviewItem stored in plan.md TOML block
  Files changed: 2
  [▶ expand diff]

Apply all? (y/skip/ask about a phase)
---
```

You can ask the advisor about any individual phase before deciding.

#### Custom advisor persona

Copy the built-in advisor template to customise it:

```bash
cp templates/agents/advisor.yaml .ta/agents/my-advisor.yaml
# Edit my-advisor.yaml to change the system prompt
ta session run --gate agent --persona my-advisor
```

#### Advisor timeout

The advisor waits up to 30 minutes by default. Configure in `.ta/workflow.toml`:

```toml
[session]
advisor_timeout_mins = 60   # default: 30
```

This bounds two things, not just the wait for your answer: the advisor's own subprocess (if it hangs -- e.g. looping on an unanswered question -- it is killed and reported as a real, actionable timeout error instead of blocking the calling process forever) and, separately, how long `ta plan build --autonomous`/`ta session run` then wait for the resulting draft to reach a terminal state. Either way, a stuck advisor review always ends in an observable `[escalate]`/error, never a silently-hung process.

If the advisor times out, the session pauses. Resume with `ta session run <id>`.

---

## Troubleshooting

### Agent cannot access files

**Cause**: Exclude patterns (`.taignore`) blocking access.

**Fix**: Check your exclude patterns:
```bash
cat .taignore
```

The default excludes `target/`, `node_modules/`, `.git/`, and similar build artifacts. Add or remove patterns as needed.

### External handler does not open

**Cause**: Command not found or misconfigured path.

**Fix**:
```bash
# Test the command directly
blender /path/to/file.blend

# Fallback to inline diff
ta draft view <draft-id> --file test.blend --no-open-external
```

### Selective approval fails with dependency errors

**Cause**: An approved file depends on a rejected file.

**Fix**: View dependencies and approve coupled changes together:
```bash
ta draft view <draft-id>
ta draft apply <draft-id> --approve "src/main.rs" --approve "src/lib.rs"
```

### Conflicts on apply

**Cause**: Source files changed since the goal started.

**Fix**:
```bash
# Start a fresh goal (safest)
ta draft apply <draft-id> --conflict-resolution abort
ta run "Redo the task"

# Force overwrite (use with caution)
ta draft apply <draft-id> --conflict-resolution force-overwrite

# Git merge (if git adapter configured)
ta draft apply <draft-id> --conflict-resolution merge
```

### Agent does not pause for review in macro mode

**Cause**: Missing `--macro` flag. Without it, the agent has no MCP tools and exits after one pass.

### Session shows "Aborted"

**Cause**: Agent process crashed or was killed.

**Fix**: Check the session log:
```bash
ta session show <session-id>
```

### Garbled characters in terminal output

**Cause**: HTML tags leaking into terminal rendering.

**Fix**: Update to the latest version. This was fixed in v0.3.1.1 with the `strip_html()` sanitizer.

---

## Maintenance & GC

TA accumulates state over time: staging directories, goal records, and event logs. Use these commands to keep the workspace healthy.

### Garbage Collection

Remove stale staging directories and zombie goal records:

```bash
# Preview what would be removed (no changes made).
ta gc --dry-run

# Remove goals older than 30 days (default threshold).
ta gc

# Use a custom threshold.
ta gc --older-than 14d

# Also remove the staging workspace directories.
ta gc --include-staging
```

### Purging Old Goals

Bulk-delete terminal goal records (applied, closed, denied, completed) to reclaim disk space:

```bash
# Preview purge candidates.
ta goal purge --state closed,denied,applied --older-than 30d --dry-run

# Purge a specific goal by ID prefix.
ta goal purge --id abc12345 --confirm

# Purge all completed goals older than 7 days.
ta goal purge --state completed --older-than 7d
```

> `ta goal purge` refuses to touch active goals (Running, PrReady, UnderReview).
> Every purge writes an audit record.

### `ta doctor` GC Checks

`ta doctor` includes three GC-focused health checks:

| Check | Description | Recommendation |
|---|---|---|
| GC: stale staging dirs | Staging subdirs older than 7 days with no active goal | Run `ta gc` |
| GC: events.jsonl size | Warns if `.ta/events/events.jsonl` exceeds 10 MB | Run `ta gc` to rotate |
| GC: draft_pending timeouts | Goals stuck in `DraftPending` for more than 1 hour | Run `ta draft build --goal <id>` |

Run the full health check:

```bash
ta doctor
```

### `daemon.log` Rotation

`.ta/daemon.log` can grow unbounded — most commonly from a plugin crash loop logging on every restart attempt. The daemon rotates it automatically, so there's normally nothing to do: it checks the log's size once on startup and again on a periodic interval, no manual step required.

```toml
# .ta/daemon.toml
[log_rotation]
max_size_mb = 500          # rotate when daemon.log reaches this size (default: 500; 0 disables)
retention_count = 3        # keep this many rotated generations, daemon.log.1 .. daemon.log.N (default: 3)
check_interval_secs = 300  # periodic size-check cadence in seconds (default: 300 = 5 min)
```

- Rotation uses copy-truncate rather than rename: the current content is copied out to `daemon.log.1` (older generations shift to `.2`, `.3`, ... up to `retention_count`, and anything beyond that is pruned) and the live `daemon.log` is truncated to zero length **in place**. This matters because the daemon's stdout/stderr are OS-redirected into `daemon.log` at process-spawn time — a plain rename doesn't move that redirect, so a naive rotation while the daemon is running silently stopped working until the next restart. Copy-truncate keeps the same file open and valid, so logging continues uninterrupted across a rotation.
- A marker line records the rotation timestamp and the size that was rotated out.
- `ta doctor --fix` still offers manual/forced rotation (e.g. to reclaim space immediately without waiting for the next periodic check) using the same copy-truncate logic and the `retention_count` from `.ta/daemon.toml`:

  ```bash
  ta doctor --fix
  ```

### Auto-Recovery on Daemon Startup

When the daemon starts in API mode (`ta daemon start`), it performs a startup recovery scan:

- Scans all goals in `Running` state.
- For any goal whose agent PID is no longer alive:
  - If the staging workspace exists → transitions to `DraftPending` so you can run `ta draft build`.
  - If staging is absent → transitions to `Failed` and writes an audit record.
- The scan runs once at startup, before the watchdog loop begins.

This prevents goals from being permanently stuck in `Running` after a daemon crash or machine restart.

---

## Memory Sharing

TA memory entries can be tagged with a sharing scope (`"local"` or `"team"`) to control which entries are eligible for sync to a shared backend.

### Configuration

Add a `[memory.sharing]` section to `.ta/memory.toml`:

```toml
# Default scope for all keys not explicitly listed.
[memory.sharing]
default_scope = "local"

# Per-key-prefix scope overrides.
[memory.sharing.scopes]
decisions  = "team"
arch       = "team"
scratch    = "local"
```

- `default_scope = "local"` — entries are not synced by default.
- Add prefixes to `[memory.sharing.scopes]` to tag specific key families as `"team"`.

### Storing with Scope

```bash
# Store an entry; scope resolved from config (arch prefix → "team").
ta memory store arch:api-design "Use REST with OpenAPI 3.1"

# Explicit scope override.
ta memory store decisions:auth "Use JWT RS256" --scope team

# With category and tags.
ta memory store arch:db-schema "Postgres, single DB" \
    --scope team \
    --category architecture \
    --tag db --tag postgres
```

### Listing by Scope

```bash
# List all "team"-scoped entries.
ta memory list --scope team

# List all "local"-scoped entries (default for untagged entries).
ta memory list --scope local
```

### Sync Integration

When `ta memory sync` copies entries to a configured backend (e.g., Supermemory, RuVector), the `scope` field is preserved on each entry. External sync adapters can use `scope = "team"` to decide which entries to share with other team members.

---

## Team Memory (Committed Project-Scoped Memory)

Project-scoped memory entries are stored in `.ta/project-memory/` — a directory that is committed to VCS and shared across the team. Unlike `.ta/memory/` (gitignored, machine-local), project-memory survives machine wipes and is visible to every agent on every teammate's machine.

### When to use project-scoped memory

Store findings that apply to the whole project — architectural decisions, known gotchas, codebase facts, and conventions. Anything that you'd otherwise have to re-derive on every new goal run.

### Storing a project-scoped entry

```bash
# Record an architectural decision.
ta memory store arch:auth "Use JWT RS256; session cookies are deprecated" --scope project

# Tag the entry to a specific file (surfaced whenever that file is in scope).
ta memory store crates/ta-memory/src/fs_store.rs:notes \
    "ProjectMemoryStore.read_merged() merges local and project; project wins on same key" \
    --scope project \
    --file crates/ta-memory/src/fs_store.rs

# Multiple file associations.
ta memory store api:pagination "Use cursor-based pagination throughout" \
    --scope project \
    --file apps/ta-daemon/src/routes/events.rs \
    --file apps/ta-cli/src/commands/memory.rs
```

The entry is written to `.ta/project-memory/<key>.json`. Commit `.ta/project-memory/` to VCS to share it.

### Listing project-scoped entries

```bash
# List all committed project-memory entries.
ta memory list --scope project

# Output includes key, file tags, category, and creation goal ID.
```

### How entries are injected at `ta run` time

When a goal starts, TA injects a **Team Memory** section into CLAUDE.md before the usual goal-title similarity entries. Two types of project entries are included:

1. **File-path-tagged entries** — surfaced unconditionally when any listed file path exists in the staging workspace. Ideal for architecture notes tied to specific modules.
2. **Untagged project entries** — injected unconditionally (subject to the entry budget). These appear after triggered entries and before similarity-based local entries.

This means an agent working on `crates/ta-memory/src/fs_store.rs` automatically sees any entry tagged to that file, regardless of goal title.

### Conflict resolution

When two VCS branches both write a project-memory entry for the same key and are then merged, TA detects the conflict at read time and stores it in `.ta/project-memory/.conflicts/`.

TA uses a pluggable resolution pipeline (configured in `.ta/workflow.toml`):

```toml
[memory.conflict_resolution]
strategy = "timestamp"        # "timestamp" | "agent" | "human"
agent_confidence_threshold = 0.85
escalate_to_human = true
timestamp_threshold_secs = 60
```

- **`timestamp`** (default): if timestamps differ by more than `timestamp_threshold_secs` seconds, the newer entry wins automatically. Timestamps too close → escalate to human.
- **`agent`**: spawn a short-lived LLM agent to synthesize a merged entry. If `confidence >= agent_confidence_threshold`, accept automatically; otherwise escalate.
- **`human`**: always escalate to human review.

### Viewing and resolving conflicts

```bash
# List all unresolved conflicts.
ta memory conflicts

# Accept our version for a specific key.
ta memory conflicts --resolve-ours arch:auth

# Accept their version.
ta memory conflicts --resolve-theirs arch:auth
```

### Health check

```bash
# Check project-memory health: unresolved conflicts, .gitattributes, .gitignore.
ta memory doctor
```

`ta memory doctor` reports:
- Number of unresolved conflicts (with instructions to resolve)
- Whether `.gitattributes` has the `merge=union` hint for project-memory files
- Whether `.ta/project-memory/` is accidentally listed in `.gitignore`

### VCS setup

For git projects, `ta init` adds a `merge=union` hint to `.gitattributes`:

```
.ta/project-memory/*.json merge=union
```

This reduces line-level merge conflicts in JSON files when two branches add different keys. It does not replace TA's conflict detection — both mechanisms complement each other.

`.ta/project-memory/` is intentionally **not** in `.gitignore`. It is meant to be committed.

### Extension point

Implement `MemoryConflictResolver` to register a custom resolution strategy:

```rust
impl MemoryConflictResolver for MyResolver {
    fn resolve(&self, conflict: &ConflictPair) -> ConflictResolution { ... }
    fn name(&self) -> &str { "my-resolver" }
}
```

Then set `strategy = "my-resolver"` in `[memory.conflict_resolution]`.

---

## Unreal Engine Integration

TA can drive the Unreal Editor via MCP tools, with all agent actions mediated through TA's policy, audit, and draft review flow. Three community backends are supported and selectable without code changes.

### Supported Backends

| Backend | Source | Use case |
|---|---|---|
| `flopperam` (default) | `github.com/flopperam/unreal-engine-mcp` | Production — C++ UE5 plugin, full MRQ/Sequencer access |
| `kvick` | `github.com/kvick-games/UnrealMCP` | POC/development — Python server, simple scene ops |
| `special-agent` | `github.com/ArtisanGameworks/SpecialAgentPlugin` | Opt-in — 71+ tools, environment-building |

### Installation

Run `ta connector install` to get exact setup instructions for the chosen backend:

```bash
# Print install steps for the flopperam backend (default for production).
ta connector install unreal --backend flopperam

# Print install steps for the kvick backend (default for POC).
ta connector install unreal --backend kvick

# Print install steps for the special-agent backend.
ta connector install unreal --backend special-agent
```

The command prints:
1. The `git clone` command to download the backend to `~/.ta/mcp-servers/unreal-<backend>`.
2. Plugin copy instructions (for UE5 plugin backends).
3. The TOML config block to paste into your `workflow.toml`.

### Configuration

Add a `[connectors.unreal]` block to `.ta/workflow.toml`:

```toml
[connectors.unreal]
enabled = true
backend = "flopperam"          # "kvick" | "flopperam" | "special-agent"
ue_project_path = "/path/to/MyGame/MyGame.uproject"
editor_path = ""               # auto-detect if empty
socket = "localhost:30100"

[connectors.unreal.backends.kvick]
install_path = "~/.ta/mcp-servers/unreal-kvick"

[connectors.unreal.backends.flopperam]
install_path = "~/.ta/mcp-servers/unreal-flopperam"

[connectors.unreal.backends."special-agent"]
install_path = "~/.ta/mcp-servers/unreal-special-agent"
```

### Switching Backends

Change `backend` in the config, then restart the connector:

```bash
# Switch to kvick for a quick POC.
# In workflow.toml: backend = "kvick"
ta connector stop unreal
ta connector start unreal
ta connector status unreal
```

### Listing and Status

```bash
# List all connectors and their install status.
ta connector list

# Check whether the Unreal MCP server is reachable.
ta connector status unreal
```

### First Scene Query

Once the Unreal Editor is open with the plugin loaded, agents can call the `ue5_scene_query` MCP tool. From within a `ta run` goal:

```python
# The agent calls this tool via the MCP gateway.
result = mcp.call("ue5_scene_query", {
    "level_path": "/Game/Maps/TestLevel",
    "goal_run_id": "<goal-run-id>"
})
```

If the Editor is not running, the tool returns a structured response with `status: connector_not_running` and a hint to start the Editor.

### Available Tools

| Tool | Description | Backend support |
|---|---|---|
| `ue5_python_exec` | Execute a Python script in the UE5 Editor context | kvick, flopperam, special-agent |
| `ue5_scene_query` | Query actors and metadata from a level | kvick, flopperam, special-agent |
| `ue5_asset_list` | List assets under a Content Browser path | kvick, flopperam, special-agent |
| `ue5_mrq_submit` | Submit a Movie Render Queue (MRQ) render job | flopperam, special-agent |
| `ue5_mrq_status` | Poll MRQ job completion and frame progress | flopperam, special-agent |
| `ue5_sequencer_query` | List Level Sequences and their frame ranges | flopperam, special-agent |
| `ue5_lighting_preset_list` | Enumerate available lighting presets (time-of-day, HDRI) | flopperam, special-agent |

### Policy Capabilities

Two capability URIs control access:

- **`unreal://script/**`** — gates Python execution (`ue5_python_exec`). Add this capability to an agent's profile in `policy.yaml` to allow script execution.
- **`unreal://render/**`** — gates MRQ submissions (`ue5_mrq_submit`). Submissions require `RequireApproval` and will be routed through the human review channel before execution.
- **`unreal://scene/**`** — gates scene and sequencer queries (`ue5_scene_query`, `ue5_sequencer_query`, `ue5_lighting_preset_list`). Read-only access.

Example `policy.yaml` grant:

```yaml
capabilities:
  - agent_id: claude-code
    grants:
      - resource: "unreal://scene/**"
        verbs: [read]
      - resource: "unreal://assets/**"
        verbs: [read]
      - resource: "unreal://script/**"
        verbs: [execute]
      - resource: "unreal://render/**"
        verbs: [submit]
        require_approval: true
```

### Governed Render Jobs

The MRQ governed render flow lets agents submit render jobs that produce frame artifacts reviewable through the standard `ta draft view` / `ta draft apply` pipeline. Rendered frames land in TA staging — not the project workspace — until the reviewer explicitly approves them.

#### Step 1 — Discover sequences and lighting presets

Before submitting a render, use the query tools to find what's available in the level:

```python
# List all Level Sequences in the level.
sequences = mcp.call("ue5_sequencer_query", {
    "level_path": "/Game/Maps/ProductionLevel",
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "sequences": [{ "name": "TurntableShot", "path": "...", "frame_start": 0, "frame_end": 239 }] }

# List available lighting presets.
presets = mcp.call("ue5_lighting_preset_list", {
    "level_path": "/Game/Maps/ProductionLevel",
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "presets": [{ "name": "GoldenHour", "type": "time_of_day" }, ...] }
```

#### Step 2 — Submit the MRQ job

Specify which passes to render and an optional time-of-day preset:

```python
job = mcp.call("ue5_mrq_submit", {
    "sequence_path": "/Game/Sequences/TurntableShot",
    "output_dir": "/tmp/render_output/turntable",
    "passes": ["png", "depth_exr"],
    "tod_preset": "GoldenHour",
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "job_id": "mrq-abc123", "estimated_frames": 480 }
```

Supported passes:

| Pass | Format | Description |
|---|---|---|
| `png` | PNG | Standard RGB colour frames |
| `depth_exr` | EXR | Linear 32-bit depth buffer |
| `normal_exr` | EXR | Linear 32-bit surface normals |

#### Step 3 — Poll for completion

```python
import time
while True:
    status = mcp.call("ue5_mrq_status", {
        "job_id": job["job_id"],
        "goal_run_id": "<goal-run-id>"
    })
    if status["state"] in ("complete", "failed"):
        break
    time.sleep(5)
```

#### Step 4 — Frames arrive in staging

As MRQ writes frames, the TA connector ingests them into the staging directory:

```
.ta/staging/<goal-id>/render_output/<preset_name>/<pass>/frame_0000.png
.ta/staging/<goal-id>/render_output/<preset_name>/<pass>/frame_0001.png
...
```

Each frame is tracked as an `ArtifactKind::Image` artifact in the draft package.

#### Step 5 — Review and approve

```bash
# View the draft — shows frame count, sizes, and format for each pass.
ta draft view

# Approve to promote all frames to the workspace.
ta draft apply

# Or deny to discard the render outputs.
ta draft deny
```

The `ta draft view` output shows a human-readable image summary instead of a binary diff:

```
render_output/GoldenHour/png/frame_0000.png   PNG image  (1.2 MB)
render_output/GoldenHour/png/frame_0001.png   PNG image  (1.2 MB)
render_output/GoldenHour/depth_exr/frame_0000.exr  EXR image  (4.1 MB)
...
480 frames total across 2 passes
```

---

## ComfyUI Integration

TA wraps [ComfyUI](https://github.com/comfyanonymous/ComfyUI)'s REST API as a connector so agents can submit inference workflows (e.g., Wan2.1 video-to-video), poll job status, and land output video/image files in TA staging — flowing through the draft/review/apply pipeline.

### Installation

**Step 1 — Install ComfyUI** (if not already running):

```bash
git clone https://github.com/comfyanonymous/ComfyUI
cd ComfyUI && pip install -r requirements.txt
```

**Step 2 — Download model weights** (Wan2.1 example):

```bash
huggingface-cli download Wan-AI/Wan2.1-T2V-14B \
  --local-dir ~/.comfyui/models/checkpoints/
```

**Step 3 — Start ComfyUI**:

```bash
cd /path/to/ComfyUI && python main.py --listen
```

**Step 4 — Get TA setup instructions**:

```bash
ta connector install comfyui --url http://localhost:8188
```

**Step 5 — Verify connectivity**:

```bash
ta connector status comfyui
# comfyui connector:
#   status:  running
#   url:     http://localhost:8188
```

### Configuration

Add a `[connectors.comfyui]` block to `.ta/workflow.toml`:

```toml
[connectors.comfyui]
enabled = true
url = "http://localhost:8188"
output_dir = "/path/to/ComfyUI/output"   # where ComfyUI writes generated files
```

### Submitting a Wan2.1 Workflow

Once ComfyUI is running, agents can submit a workflow JSON via the `comfyui_workflow_submit` MCP tool:

```python
# Load a saved ComfyUI workflow (exported as JSON from the ComfyUI web UI).
with open("wan2_video_workflow.json") as f:
    workflow_json = f.read()

# Submit the workflow.
result = mcp.call("comfyui_workflow_submit", {
    "workflow_json": workflow_json,
    "inputs": {
        "6": {"inputs": {"text": "A cinematic drone shot over a mountain lake at sunrise"}}
    },
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "job_id": "3f7a2c1d-..." }
```

### Polling Job Status

```python
import time

while True:
    status = mcp.call("comfyui_job_status", {
        "job_id": result["job_id"],
        "goal_run_id": "<goal-run-id>"
    })
    # status["state"]: "queued" | "running" | "complete" | "failed" | "cancelled"
    if status["state"] in ("complete", "failed"):
        break
    time.sleep(3)

print("Output files:", status["output_files"])
# e.g. ["ComfyUI_00001_.mp4", "ComfyUI_00001_.png"]
```

### Cancelling a Job

```python
mcp.call("comfyui_job_cancel", {
    "job_id": result["job_id"],
    "goal_run_id": "<goal-run-id>"
})
```

### Listing Available Models

```python
models = mcp.call("comfyui_model_list", {
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "models": [{ "name": "wan2.1_t2v_14B.safetensors", "model_type": "checkpoints" }, ...] }
```

### Output Staging

After a job completes, the `ComfyUiOutputWatcher` copies media files from ComfyUI's output directory into TA staging:

```
.ta/staging/<goal-id>/comfyui_output/ComfyUI_00001_.mp4
.ta/staging/<goal-id>/comfyui_output/ComfyUI_00001_.png
```

| Extension | ArtifactKind | Display |
|---|---|---|
| `.mp4` | `Video { format: "MP4" }` | `MP4 video` |
| `.mov` | `Video { format: "MOV" }` | `MOV video` |
| `.webm` | `Video { format: "WebM" }` | `WebM video` |
| `.png` | `Image { format: "PNG" }` | `PNG image` |
| `.jpg`/`.jpeg` | `Image { format: "JPEG" }` | `JPEG image` |
| `.exr` | `Image { format: "EXR" }` | `EXR image` |

### Reviewing Video Artifacts

```bash
# View the draft — shows file type and size for each output.
ta draft view
# comfyui_output/ComfyUI_00001_.mp4   MP4 video  (48.3 MB)
# comfyui_output/ComfyUI_00001_.png   PNG image  (2.1 MB)

# Approve to promote output files to the workspace.
ta draft apply

# Or deny to discard.
ta draft deny
```

Video artifacts suppress the text diff and show a metadata label instead (no binary content is shown to the reviewer).

### Policy Capabilities

Two capability URIs control access:

- **`comfyui://workflow/**`** — gates workflow submission (`comfyui_workflow_submit`), status polling (`comfyui_job_status`), and cancellation (`comfyui_job_cancel`).
- **`comfyui://model/**`** — gates model listing (`comfyui_model_list`).

Example `policy.yaml` grant:

```yaml
capabilities:
  - agent_id: claude-code
    grants:
      - resource: "comfyui://workflow/**"
        verbs: [submit, read, cancel]
      - resource: "comfyui://model/**"
        verbs: [read]
```

### Available Tools

| Tool | Description |
|---|---|
| `comfyui_workflow_submit` | Submit a workflow JSON for inference. Returns `job_id`. Gated behind `comfyui://workflow/**`. |
| `comfyui_job_status` | Poll job state and output file paths. |
| `comfyui_job_cancel` | Cancel a queued or running job. |
| `comfyui_model_list` | List available checkpoints, LoRAs, and VAEs. Gated behind `comfyui://model/**`. |

---

## Unity Integration

TA wraps Unity's official `com.unity.mcp-server` UPM package as a connector so agents can trigger builds, query scenes, run PlayMode tests, export Addressables bundles, and capture renders — all mediated through TA's policy, audit, and draft review flow.

### Installation

**Step 1 — Add `com.unity.mcp-server` to your Unity project:**

Open **Window → Package Manager → + → Add package by name** and enter:

```
com.unity.mcp-server
```

Or add it manually to `Packages/manifest.json`:

```json
{
  "dependencies": {
    "com.unity.mcp-server": "1.0.0"
  }
}
```

**Step 2 — Open your Unity project in the Editor.**

The MCP server starts automatically and listens on `localhost:30200` by default.

**Step 3 — Get TA setup instructions:**

```bash
ta connector install unity
```

**Step 4 — Verify connectivity:**

```bash
ta connector status unity
# unity connector:
#   status:  running
#   backend: official
#   socket:  localhost:30200
```

### Configuration

Add a `[connectors.unity]` block to `.ta/workflow.toml`:

```toml
[connectors.unity]
enabled = true
backend = "official"
project_path = "/path/to/YourProject"   # folder containing Assets/
socket = "localhost:30200"              # where com.unity.mcp-server listens
```

**Backends:**

| Backend | Description |
|---|---|
| `official` | `com.unity.mcp-server` UPM package — maintained by Unity Technologies (default) |
| `community` | Stub for third-party servers (CoderGamester/unity-mcp, etc.) — configure `socket` manually |

### Querying a Scene

```python
result = mcp.call("unity_scene_query", {
    "scene_path": "Assets/Scenes/Main.unity",
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "scene_path": "...", "root_objects": [...], "total_objects": 42 }
```

Pass an empty `scene_path` to query the currently-open scene.

### Triggering a Build

```python
result = mcp.call("unity_build_trigger", {
    "target": "StandaloneOSX",   # or "StandaloneWindows64", "WebGL", "AssetBundle"
    "config": "Release",
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "success": true, "output_path": "Builds/Release/StandaloneOSX", "log_summary": "..." }
```

### Running Tests

```python
result = mcp.call("unity_test_run", {
    "filter": "MyFeature",    # optional substring filter; omit to run all tests
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "passed": 42, "failed": 0, "skipped": 1, "failures": [], "duration_secs": 1.42 }
```

### Building Addressables

```python
result = mcp.call("unity_addressables_build", {
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "success": true, "output_path": "ServerData/StandaloneOSX", "log_summary": "..." }
```

### Capturing a Render

```python
result = mcp.call("unity_render_capture", {
    "camera_path": "/Main Camera",
    "output_path": "Captures/preview_001.png",
    "goal_run_id": "<goal-run-id>"
})
# Returns: { "output_path": "Captures/preview_001.png", "width": 1920, "height": 1080 }
```

### Policy Capabilities

Four capability URI namespaces control access:

- **`unity://build/**`** — gates build triggers (`unity_build_trigger`, `unity_addressables_build`).
- **`unity://test/**`** — gates test runs (`unity_test_run`).
- **`unity://scene/**`** — gates scene queries (`unity_scene_query`).
- **`unity://render/**`** — gates render captures (`unity_render_capture`).

Example `policy.yaml` grant:

```yaml
capabilities:
  - agent_id: claude-code
    grants:
      - resource: "unity://build/**"
        verbs: [trigger]
      - resource: "unity://test/**"
        verbs: [run]
      - resource: "unity://scene/**"
        verbs: [read]
      - resource: "unity://render/**"
        verbs: [capture]
```

### Available Tools

| Tool | Description |
|---|---|
| `unity_build_trigger` | Trigger a Player or AssetBundle build. Gated behind `unity://build/**`. |
| `unity_scene_query` | Query GameObject hierarchy and component summary. Gated behind `unity://scene/**`. |
| `unity_test_run` | Run EditMode or PlayMode tests, return pass/fail counts. Gated behind `unity://test/**`. |
| `unity_addressables_build` | Trigger an Addressables content build. Gated behind `unity://build/**`. |
| `unity_render_capture` | Capture a screenshot from a scene camera as PNG. Gated behind `unity://render/**`. |

---

## Generic Binary and Text Assets

TA supports two catch-all artifact kinds for assets that don't have a more specific type: `Binary` for opaque binary files and `Text` for raw text files. Any connector or agent can produce these artifacts and they flow through the standard draft/review/apply pipeline.

### Binary artifacts

Use `ArtifactKind::Binary` for compiled outputs, archives, model weights, or any file whose content cannot be meaningfully diffed as text.

```json
{
  "type": "binary",
  "mime_type": "application/zip",
  "byte_size": 13107200
}
```

In `ta draft view`, binary artifacts show a size summary instead of a diff:

```
output/model.bin   binary (application/octet-stream)   [Binary file, 12.5 MB — text diff suppressed]
```

The summary line at the end of the view shows the total size of all binary files:
```
3 binary files (37.2 MB total)
```

### Text artifacts

Use `ArtifactKind::Text` for generated scripts, config files, data files, or any text output that should render a full unified diff.

```json
{
  "type": "text",
  "encoding": "utf-8",
  "line_count": 84
}
```

In `ta draft view`, text artifacts show their encoding and line count, then render the full diff normally:

```
scripts/setup.sh   text (utf-8)   84 lines
+#!/bin/bash
+echo "setting up..."
```

The summary line at the end shows the count:
```
2 text files
```

---

## Connector Supervision

TA's **ConnectorSupervisor** keeps user-defined connector processes running as long as the daemon is alive. A crashed or hung connector cannot starve the daemon's HTTP handlers or accumulate unbounded event backlogs.

### Defining supervised connectors

Declare connectors in `[[connectors.managed]]` inside `.ta/workflow.toml`:

```toml
[[connectors.managed]]
name = "discord"
command = "ta-channel-discord"
args = ["--listen"]
enabled = true

[[connectors.managed]]
name = "slack"
command = "ta-channel-slack"
args = ["--listen"]
enabled = true
```

The daemon starts each enabled connector at startup and restarts it if it exits.

### Backoff and suspension

Restarts use **exponential backoff**: 1 s → 2 s → 4 s → … → 60 s cap. After **5 failures within 5 minutes** the connector is **suspended** — no further restarts occur until you intervene:

```bash
ta connector restart discord   # clears Suspended state; daemon resumes within 5 s
```

### Heartbeat protocol (for connector authors)

Connectors signal liveness by touching `.ta/connectors/<name>/heartbeat` at least every 30 seconds. If the file's mtime is older than 90 seconds, the supervisor treats the connector as unhealthy and restarts it (even if the process has not exited).

```bash
# Minimal heartbeat loop (shell):
while sleep 30; do touch .ta/connectors/my-connector/heartbeat; done
```

On clean exit, write `{"status":"stopped","reason":"..."}` to `.ta/connectors/<name>/status.json`. On error, write `{"status":"error","reason":"..."}` before exiting — this lets `ta connector status` show a human-readable reason.

### CLI commands

```bash
# List all supervised connectors (name, status, PID, last heartbeat, restart count).
ta connector list

# Show detailed status for a specific connector.
ta connector status discord

# Restart a suspended connector (clears the Suspended state).
ta connector restart discord
```

Example output:

```
Supervised connectors (daemon-managed):

  NAME               STATUS       PID      LAST HEARTBEAT   RESTARTS
  -------------------------------------------------------------------
  discord            running      42137    12s ago          0
  slack              suspended    —        —                7
    ⚠ Suspended: run `ta connector restart slack` to resume
```

### Event queue

The supervisor maintains an in-memory event queue per connector (capacity: 1000 events, TTL: 10 minutes). Events record lifecycle transitions (started, stopped, crashed, suspended, heartbeat\_missed). The queue is bounded — when full, new events are dropped with a log warning rather than growing without limit.

---

## Persistent Team Sessions

A persistent team session gives a team of roles (e.g. analyst, strategist, trader) an
ongoing execution context that survives across many goal-runs, instead of every
trigger starting from zero. It binds a workflow YAML's declared roles/stages to your
`.ta/team.toml` agent assignments, then runs continuously: each role's goal-run
completes, its findings are carried forward as context for the next role, and the
cycle repeats through the workflow's stages indefinitely.

Start one:

```bash
ta team-session start trading-desk \
  --workflow templates/workflows/trading-desk.yaml \
  --objective "Generate income > 2x within 6 months after fees"
```

This resolves the workflow's stage order once and persists it to
`.ta/team-sessions/trading-desk/state.json`. The daemon's supervisor picks up any
non-stopped session on startup (or on its next poll) and begins firing one `ta run`
goal per role in sequence.

Check status:

```bash
ta team-session status trading-desk
# trading-desk: active (stage=Some("decide") role=Some("strategist") restarts=0 last_cycle=...)

ta team-session status   # all sessions
```

Pause and resume without losing state:

```bash
ta team-session pause trading-desk
ta team-session resume trading-desk
```

Stop permanently (state.json history is kept, not deleted):

```bash
ta team-session stop trading-desk
```

**Crash recovery**: if a role's goal-run keeps failing, the supervisor retries with
the same backoff as connector supervision — 1s, 2s, 4s, ... up to a 60s cap. After 5
failures within 5 minutes, the session is marked `suspended` and the supervisor stops
attempting new goal-runs until you clear it:

```bash
ta team-session restart trading-desk
```

`restart` and `resume` clear different statuses and are not interchangeable:
`resume` only clears `paused` (a human-initiated pause); it has no effect on a
`suspended` session (reached via the backoff/crash-recovery path above) since the
supervisor checks a distinct signal for each status. Use `restart` for `suspended`,
`resume` for `paused`.

### Wake-on-demand only sessions (no rotation)

A session does not have to rotate. A team that only reacts to messages (the Chief-of-Staff is the usual example) needs no stages: register its role with `--wake-on-demand`, add `--no-rotation`, and the daemon launches the role only when a message arrives on one of its keys. `--workflow` is optional in this shape.

First enable the message transport in `.ta/workflow.toml`, since wake-on-demand listens on it:

```toml
[whiteboard]
enabled = true
```

Then start the session:

```bash
ta team-session start cos \
  --no-rotation \
  --wake-on-demand chief-of-staff:external-intake \
  --objective "Triage everything that arrives and answer the owner"
```

The command prints `no rotation (wake-on-demand only)` when it succeeds, and `ta team-session status cos` reports the same. No round-robin cycle ever runs, so no agent is launched until a message arrives. Pause, resume and stop work as they do for any session.

Rules:

- `--no-rotation` needs at least one `--wake-on-demand` role. Without one the session would have nothing to run, and the command refuses to start it.
- Pass `--workflow <path>` as well if you want the roles' prompts and the business budget from a workflow YAML. With `--no-rotation` its stages are ignored.
- A workflow whose `stages:` list is empty is also accepted when `--wake-on-demand` is given, without `--no-rotation`.
- A session with no `--wake-on-demand` role still needs a workflow with at least one stage. The error names both fixes.
- If `[whiteboard] enabled = true` is missing, the command warns that nothing will ever wake the role.

### Slowing down rotation

Rotation runs at most one cycle per session every `rotation_min_delay_secs` seconds after a successful cycle. The default is 30. This guards against a one-stage workflow launching an agent run back to back. Change it in `.ta/workflow.toml`:

```toml
[team_session]
rotation_min_delay_secs = 120   # accepted range: 1 to 86400
```

The daemon logs the effective value for each session when its supervisor starts (`rotation_min_delay_secs=... source=...`) and again if you edit the file. The setting is re-read every cycle, so no daemon restart is needed. A value outside the range, or a file that does not parse, is logged as an error and the default is used. The setting only paces rotation: wake-on-demand launches, their retries and their duplicate protection are not delayed by it. A failed cycle keeps its own retry backoff described above.

**Context carry-forward**: each completed role's stdout summary is appended to the
session's findings list and rendered as markdown context
(`.ta/team-sessions/<name>/context-<stage>.md`) passed to the next role's `ta run
--objective-file`, so a "strategist" role can see what the "analyst" role before it
found, and so on across the whole session's lifetime — not just within one goal-run.

### Budget Guardrails: Two Distinct Budgets

TA tracks two independent budget concepts. A team session can be within one and over
the other at the same time — they are never folded into a single number.

| | **Token budget** | **Business-metric budget** |
|---|---|---|
| Tracks | LLM token consumption per goal | An arbitrary business metric (dollars, trade count, anything domain-specific) |
| Configured in | `.ta/policy.yaml` → `budget.max_tokens_per_goal` | The workflow YAML's `budget:` section |
| Enforcement | Warns at `warn_at_percent`, denies over the cap | Hard per-action cap rejects outright; soft threshold forces escalation |
| Applies to | Every goal-run | Only workflows that declare a `budget:` section (e.g. a persistent team session) |

**Declaring a business-metric budget** — add a `budget:` section to a workflow YAML:

```yaml
name: trading-desk
budget:
  metric: usd                # arbitrary label — "usd", "trade_count", anything
  total: 1000.0               # total budget for the session's lifetime
  per_action_max_pct: 10.0    # hard limit: no single action may exceed 10% of total
  soft_threshold_pct: 80.0    # soft limit: crossing 80% forces every subsequent
                               # action to escalate, regardless of confidence
  objective: "generate income > 2x within 6 months after fees"
  amount_field: /notional_usd # optional: JSON pointer to the cost in a ta_external_action
                               # payload; makes the payload value authoritative
roles:
  trader:
    agent: claude-code
    prompt: "Execute trades within budget."
stages:
  - name: trade
    roles: ["trader"]
```

`ta team-session start` resolves this once at start time and persists it into the
session's `state.json` — the daemon never re-parses the workflow YAML for it, the same
pattern already used for the resolved stage order.

**Hard vs soft limits**:
- **Hard limit** (`per_action_max_pct`, and the total itself): a deterministic
  pre-gate check. A violating action is rejected *before* any opinion/validator pass
  or human escalation runs — no confidence score ever overrides it.
- **Soft limit** (`soft_threshold_pct`): once cumulative spend crosses this
  percentage of the total, every subsequent action is forced to escalate to a real
  human, even if the Decision gate's own verdict would otherwise auto-approve it —
  the same "proximity-to-limit downgrades autonomy" pattern used elsewhere for
  low-confidence workload routing.

**Where the budget comes from** — the budget is operator state; an agent cannot supply,
change or relocate it. The gateway resolves it on every `ta_human_verify` and
`ta_external_action` call:

1. It identifies the calling goal from the goal's own staging directory (or the
   `TA_GOAL_ID` TA set for the agent process), never from a parameter the agent passes.
2. It reads that goal's record in the real project (`.ta/goals/`, never the staging
   copy) for the team session the goal was started under (`ta run --team-session-id`,
   which the daemon passes to every role it spawns).
3. It reads the session's resolved `budget` from `.ta/team-sessions/<id>/state.json`
   and computes the ledger itself: `.ta/team-sessions/<id>/budget-ledger.jsonl`.

If the session declares a budget, enforcement is mandatory. The call is refused when
the amount is missing, not a number or negative, and also when the budget cannot be
resolved (for example the session's `state.json` is missing or unreadable, or the
goal cannot be identified while a session with a budget is running); the error says
what was looked up and what to check. If no budget is declared, the call behaves as it
did before and the response carries `"budget": "not_configured"`. Responses for a
budgeted call carry `"budget": {"status": "enforced", "session", "metric",
"amount", "amount_source", ...}`. `ta_external_action` responses that never reached
the budget (dry-run, blocked, captured for review before the auto path) say
`"budget": "not_consulted"`.

**Spending against the budget** — the role declares only what the action costs:

```json
{
  "question": "Buy 10 shares of AAPL at $180?",
  "budget": {
    "action_amount": 80.0,
    "action_label": "buy 10 AAPL @ 180"
  }
}
```

`guardrails`, `ledger_path` and `total` are not parameters any more; a call that
includes them is rejected. The session's rendered context (`context-<stage>.md`) tells
the role the limits and the running total so it can plan, but the gateway does not
read anything back from the role.

**Making the payload authoritative** — by default `action_amount` is the agent's own
word: TA enforces the limits against whatever number the role declares. If the
action's cost is a field of the `ta_external_action` payload, name it with a JSON
pointer in the workflow's `budget:` section:

```yaml
budget:
  metric: usd
  total: 1000.0
  amount_field: /notional_usd   # RFC 6901 pointer into the action payload
```

The gateway then charges the value found in the payload. The role may omit
`action_amount`; if it declares one that differs from the payload, the call is refused.
A payload with no number at that pointer is refused. `ta_human_verify` has no payload,
so its declared amount is always used.

**What an agent can still influence.** With `amount_field` unset, the amount charged
is the agent's declaration, so an agent that understates it spends more of the real
metric than TA records. With `amount_field` set, that is closed only as far as the
payload is what the downstream adapter acts on (TA does not check that the plugin's
real effect matches the payload). The `action_label` is untrusted text (cleaned and
capped at 200 characters) that appears in the ledger. Budgets for `ta_external_action`
apply to `auto`-policy actions; other outcomes are not charged. The budget files live
in the real project's `.ta/`, outside the staging copy the agent works in; an agent
whose sandbox lets it write there directly is outside what this check can stop.

**The ledger** — budgeted actions are recorded in
`.ta/team-sessions/<name>/budget-ledger.jsonl`, an append-only JSONL log (amount,
running total, timestamp) in the same format as `.ta/human-verify-audit.jsonl`.

A budgeted action reserves its amount before it runs. TA locks the ledger, re-reads it,
checks the hard and soft limits against what it just read and appends a `reserve` line,
all in one step, so two actions arriving at the same time (even from different
processes) cannot both spend the same remaining budget. When the action has run, a
`commit` line replaces the reserved amount with the amount actually spent. An action
that is rejected, escalated to a human, or fails gets its amount back with a `release`
line (for an escalation, once the human has answered), so it never counts as spend. If
the ledger cannot be created, locked or read, the action does not run and the error
names the ledger file. Lines written before reservations existed (no `kind` field) are
read as plain spends and keep counting.

If the process stops between the reserve and the commit/release, the `reserve` line
stays without a matching `commit` or `release` line and keeps counting against the
budget, because the action may have run: the budget errs towards refusing spend. TA
logs a warning on later reservations while such a line is over an hour old. Once you
have checked that the action did not run, hand its amount back by appending one line,
where `running_total` is the last line's `running_total` minus the reserved amount:

```json
{"action":"buy 10 AAPL @ 180","amount":80.0,"running_total":570.0,"timestamp":"2026-07-10T12:00:00Z","kind":"release","reservation_id":"<id of the reserve line>"}
```

If the action did run, append a `"kind":"commit"` line instead, with the amount that
was actually spent as `amount` and `running_total` set to the last `running_total`
minus the reserved amount plus the actual amount.

**Checking both budgets side by side**:

```bash
ta team-session status trading-desk
# trading-desk: active (stage=Some("trade") role=Some("trader") restarts=0 ...)
#   business budget (usd): 650.00 / 1000.00 spent (65.0%)
#   token budget: max_tokens_per_goal=50000 (from .ta/policy.yaml)
```

### Agent Coordination Whiteboard

When a persistent team session runs multiple roles concurrently, each role's agent
is a separate process with no shared memory. The daemon-hosted whiteboard gives
those processes a place to see each other, hand off work, and claim tasks without
double-doing them — coordination state lives in the daemon, not in any one agent's
process.

**Enabling it** — add a `[whiteboard]` section to `.ta/workflow.toml`:

```toml
# .ta/workflow.toml
[whiteboard]
enabled = true
transport = "nats"          # "nats" (default, real cross-process coordination)
                             # or "memory" (single daemon process only)
# nats_url = "localhost:4222"  # only used when transport = "nats"
```

Whiteboard participation is disabled by default. Enabling it requires a **daemon
restart** to take effect — the transport is initialized once at daemon startup, so
`ta daemon restart` after editing `.ta/workflow.toml` is required before any
`ta_whiteboard_*` tool call will succeed.

**NATS credentials**: TA refuses to talk to an unauthenticated NATS server that is not on the local machine, because anyone who can reach it could read and forge coordination messages. A NATS url whose host is `localhost`, `127.0.0.0/8` or `::1` works with no credentials. Any other host needs credentials, found in this order:

1. The environment variable named by `nats_credentials_env` in `[whiteboard]` (default `TA_NATS_CREDENTIALS`). Its value is a path to an existing NATS `.creds` file, or `user:password`, or a bare token.
2. The TA credential vault entry named `nats-credentials` (same value formats), used when the variable is unset. It honors `TA_NO_KEYCHAIN` like every other vault entry.

```bash
export TA_NATS_CREDENTIALS=/etc/ta/whiteboard.creds   # or user:password, or a token
ta daemon restart
# or store it once instead of exporting it:
ta credentials add nats-credentials
```

With no credentials and a non-loopback `nats_url`, `ta daemon start` logs the refusal (what url, why, how to fix) and runs with coordination disabled, and a direct connect fails with the same message. The secret is never printed or logged; only the source (variable or vault entry name) is. To keep a local NATS safe without credentials, bind it to loopback: `nats-server -a 127.0.0.1`. On Windows the same rules apply: `nats-server.exe -a 127.0.0.1` with `nats_url = "127.0.0.1:4222"` or `"localhost:4222"` needs no credentials, and a `.creds` path may be written as `C:\nats\user.creds`.

**Role-bound outcomes**: the Chief-of-Staff reports back to the poller with `ta_whiteboard_outcome_send`. Only a launch whose role is listed in `outcome_roles` (default `["chief-of-staff"]`) holds the `whiteboard:outcome:send` right; every other role gets a 403 that names its role and what to change. The daemon mints one token per role launch (session, role, and the outcome right where granted) and hands it to the launched process in its environment, never in a file. To let another role post outcomes:

```toml
# .ta/workflow.toml
[whiteboard]
outcome_roles = ["chief-of-staff", "triager"]
```

**Stamped and signed outcomes**: the daemon validates each outcome (strict fields and size limits), stamps the authenticated `role`, `goal_id`, `target` (where it ran, `local` unless a remote runner), `msg_id` and `issued_at`, and signs it with an Ed25519 key that only the daemon holds. Everything is added to the message alongside the original fields, so a poller that ignores the new fields keeps working. See where the verification key lives and rotate it:

```bash
ta show outcome-key           # public registry path (what the poller reads) and key fingerprints
ta outcome-key rotate         # publish a new key id; the old one keeps signing
ta outcome-key promote        # after pollers reloaded: new key signs, old one retires
ta outcome-key revoke <kid>   # suspected leak: envelopes it signed stop verifying
```

To make the daemon refuse unstamped (legacy or directly published) outcomes, set the following. It defaults to off, and to on under the `strict` posture:

```toml
[whiteboard]
require_stamped_outcomes = true
outcome_max_age_secs = 300    # older envelopes are refused as stale
```

Migration: upgrade TA first (every outcome is stamped from then on and an unmodified poller keeps working), update the poller to verify, then turn the setting on. Poller authors: the exact JSON, signing input, key distribution, rotation rules and a Rust example are in `docs/superpowers/specs/2026-10-11-outcome-envelope-contract.md`. A poller can also ask the daemon to verify a payload with `POST /api/whiteboard/outcome/check`.

**Sessions are isolated**: presence, tasks and handoffs are scoped to the team session in the caller's token. Two sessions on one daemon never see each other's agents, even with the same agent id, and a client cannot name another session in a request body. `ta_whiteboard_presence_list` therefore lists only your session. The advisory pre-launch conflict check (before a goal starts) deliberately looks across sessions in the same checkout.

**Available tools** — once enabled, an agent running inside a team-session goal
(launched via `ta run --team-session-id <id>`, see below) gets six MCP tools:

| Tool | Purpose |
|---|---|
| `ta_whiteboard_presence_register` | Advertise this agent's id, goal run, phase, and resources being touched |
| `ta_whiteboard_presence_list` | List other agents currently registered on the whiteboard |
| `ta_whiteboard_handoff_send` | Send a payload to another role or specific agent |
| `ta_whiteboard_handoff_receive` | Check for and consume a handoff addressed to this agent |
| `ta_whiteboard_task_claim` | Atomically claim a task by id so only one agent works on it |
| `ta_whiteboard_task_complete` | Mark a claimed task done |

These tools are only available inside a goal launched as part of a team session
with whiteboard coordination enabled — any other goal gets a clear error rather
than a silent no-op if it tries to call them.

**`ta run --team-session-id <id>`** — an internal plumbing flag the team-session
supervisor passes when launching each role's goal, so that goal's agent receives
the whiteboard credentials for that session. This is not a flag you normally pass
by hand.

---

## Context Compression

TA supports a generic prompt-optimizer plugin system. By default the built-in plugin is [headroom](https://github.com/chopratejas/headroom) — an OpenAI-compatible HTTP proxy that compresses LLM context payloads 60–95% before forwarding them to Anthropic's API. When enabled, the daemon spawns the configured optimizer as a supervised subprocess and sets `ANTHROPIC_BASE_URL` in the agent's environment so all API calls flow through it transparently.

Context compression is **enabled by default** and requires the optimizer binary to be installed separately (see below). If the binary is not found, TA logs a warning and continues without compression — it never hard-fails.

Switching optimizers is a config change — no code change required. See [Custom Optimizer Plugins](#custom-optimizer-plugins) below.

### Installing headroom

```bash
pip install headroom-ai[all]
```

### Checking compression status

```bash
ta compression status
```

Example output:

```
Context Compression
  Enabled:        yes
  Plugin:         headroom
  Proxy URL:      http://127.0.0.1:8787
  Cache aligner:  active
  headroom_learn: false (always disabled in TA-managed runs)
  Process:        running (PID 54321)
  Restarts:       0
  Binary:         /usr/local/bin/headroom
  Version:        headroom 0.3.1

  Performance (current session):
    Tokens saved:    14,230 (68%)
    Compression:     6.8x
    Cache hits:      42
```

### Enabling and disabling compression

```bash
ta compression enable    # sets enabled = true in .ta/daemon.toml
ta compression disable   # sets enabled = false in .ta/daemon.toml
```

Changes take effect on the next daemon startup (`ta daemon restart`). If the daemon is already running and compression was previously suspended, `ta compression enable` also sends a restart signal to the headroom supervisor so it resumes without a full daemon restart.

### Daemon configuration

```toml
# .ta/daemon.toml
[compression]
enabled = true
port = 8787
algorithms = ["smart-crusher", "code-compressor", "kompress"]
cache_aligner = true
headroom_learn = false   # always false — TA owns CLAUDE.md

[compression.per_agent]
"claude-code" = true
"codex" = false
```

**`headroom_learn`** is always forced to `false` in TA-managed runs. TA injects, backs up, and restores `CLAUDE.md` as part of the staging lifecycle; allowing headroom to modify it would corrupt that process.

### Fault isolation

The headroom supervisor uses the same exponential-backoff and suspension model as connector supervision:

- **Health check**: `GET http://127.0.0.1:<port>/health` every 10 seconds
- **Backoff**: 1 s → 2 s → … → 60 s cap on each failure
- **Suspension**: after 5 failures in 5 minutes, the supervisor stops restarting

To resume after suspension:

```bash
ta compression enable   # clears suspended state; supervisor retries within 5 s
```

**The default optimizer is optional and quiet.** When you have not written a `[compression.plugin]` block, headroom is only the built-in default, and it is not part of every install. If its binary is not on `PATH`, the daemon does not start it: it logs one info line, writes a `disabled` status with a notice (`ta compression status` shows it), prints no warning and never restarts anything. If the default is installed but fails before it ever passed a health check, it is turned off after that first failure with one info line instead of crash-looping five times. An optimizer you configured yourself in `[compression.plugin]` keeps the loud behaviour: a missing binary prints a warning, and repeated crashes follow the five-in-five-minutes rule above.

### Custom Optimizer Plugins

Any HTTP proxy that accepts OpenAI-compatible requests can replace headroom. Add a `[compression.plugin]` block to `.ta/daemon.toml`:

```toml
[compression.plugin]
name            = "my-proxy"           # display name (ta compression status / plugin show)
command         = "my-proxy-bin"       # executable on PATH
args            = ["--listen", "9090"] # CLI args passed to the process
proxy_base_url  = "http://127.0.0.1:9090"
health_endpoint = "http://127.0.0.1:9090/healthz"

[compression.plugin.env]              # optional extra env vars
MY_PROXY_LOG = "warn"
```

When no `[compression.plugin]` block is present, TA uses the headroom defaults derived from `[compression].port`.

**Inspect the active plugin:**

```bash
ta compression plugin show
```

Example output (no explicit config — headroom default):

```
Active Prompt-Optimizer Plugin  (built-in headroom default)
  Name:             headroom
  Command:          headroom
  Args:             proxy --port 8787
  Proxy base URL:   http://127.0.0.1:8787
  Health endpoint:  http://127.0.0.1:8787/health
  Env:
    HEADROOM_LEARN=false

  To customise, add to .ta/daemon.toml:
    [compression.plugin]
    name            = "headroom"
    command         = "headroom"
    args            = ["proxy", "--port", "8787"]
    proxy_base_url  = "http://127.0.0.1:8787"
    health_endpoint = "http://127.0.0.1:8787/health"
```

### Choosing and swapping optimizers

Optimizers sit in three slots, each with the same contract: a name, a kind, a licence, a cheap availability check, and a metrics record for every reduction. `none` is always valid and is the baseline for comparisons.

| Slot | Acts on | Choices |
|---|---|---|
| `input` | command output, files and logs before they enter context | `none`, `headroom`, `proxy`, `rtk` (a hook; usable only once `rtk-oss` is installed, see below), `cargo`, `git`, `ta`, `first-party` (built-in minimizers, see below) |
| `context` | the accumulated conversation | `none`, `agent-native` |
| `output` | what the model writes | `none` |

`headroom` and `proxy` are the proxy kind: they run the process from `[compression.plugin]` (headroom by default). `rtk` is the hook kind: TA installs a hook into the goal's own working copy for the length of the goal. It is selectable only when `rtk-oss` is installed on your machine (see "Using rtk-oss" below). If it is selected but cannot be used, `ta golden replay --set optimizers.input.use=rtk` fails before anything launches, and a goal whose config names it runs with no input optimization and says so. Refusing is deliberate: a silent no-op would report the same numbers as `none` and make an A/B comparison conclude it saves nothing.

`cargo`, `git` and `ta` are built-in minimizers that need nothing installed. They reduce the output of the commands TA itself feeds back to an agent: when `[verify] on_failure = "agent"` re-launches the agent with the failing commands' output, each command's output goes through the selected minimizer first. `first-party` picks `cargo`, `git` or `ta` per command (and falls back to recognising the text); a single-kind minimizer leaves other commands' output untouched.

- `cargo`: progress lines (`Compiling ...`) and passing-test lines become one count each; a warning that repeats keeps its headline and `-->` location only. Errors, failing tests, panics and `test result:` lines stay as they were.
- `git`: removes `(use "git ...")` hints and `index` lines, and shortens full commit hashes to 12 characters. Paths, hunks and messages stay.
- `ta`: strips colour codes, keeps only the last redraw of a progress line, and collapses repeated lines.

Nothing is thrown away: the full original is stored under `.ta/compression/originals/` first, each use is appended to `.ta/compression/input-metrics.jsonl` (goal, command, bytes and estimated tokens in and out, a reference to the original), and `ta compression status` totals them. The minimized text may use twice the usual line cap, since the same budget now carries more signal. If a minimizer fails, the unminimized output is used and the reason is printed. Try it against the baseline with `ta golden replay <goal> --set optimizers.input.use=first-party --tag first-party`.

Pick one per slot in `.ta/daemon.toml`:

```toml
[optimizers.input]
use = "headroom"
```

When the input slot is not chosen, `[compression] enabled` decides as before. `ta compression status` shows each slot with its kind and licence.

To compare optimizers on identical work, override the slot for one golden replay:

```bash
ta golden replay fix-the-thing-98a823ac --set optimizers.input.use=none --tag no-optimizer
ta golden replay fix-the-thing-98a823ac --set optimizers.input.use=headroom --tag headroom
ta golden report fix-the-thing-98a823ac
```

A name TA does not know is refused before the replay starts, with the list of valid names.

Licences recorded per optimizer: `none` Apache-2.0; `rtk` Apache-2.0 for the open-source core (the full `rtk` and `rtk-proxy` add BUSL-1.1 parts: free for production use, not for resale as a service); `headroom` Apache-2.0; `proxy` is whatever you configure.

Any reduction is reversible. The full original is kept under `.ta/compression/originals/<sha256>`, and the metrics record's `original_ref` is that name.

### Using rtk-oss

`rtk-oss` shortens the output of shell commands the agent runs, so the model reads fewer tokens. TA only detects and configures it; it never downloads or installs RTK.

```bash
brew install rtk-ai/tap/rtk-oss        # install it yourself (Apache-2.0 edition)
rtk --version                          # needs 0.23.0 or newer
```

Select it in `.ta/daemon.toml` (or for one replay with `--set optimizers.input.use=rtk`):

```toml
[optimizers.input]
use = "rtk"
```

Check it is ready:

```bash
ta compression status      # the input slot shows "ready" or "NOT READY: <what is missing>"
```

What TA does for each goal that selects it: writes the one documented RTK hook entry (a `PreToolUse` hook on the `Bash` tool that runs `rtk hook claude`) into that goal's staging copy at `.claude/settings.json`, keeping any hooks you already have there; checks it with `rtk hook check "git status"`; runs the agent; then restores the staging copy exactly, even when the goal fails or is killed. TA never runs `rtk init`: with a project scope it does not install the hook, and `rtk init -g` writes into your own `~/.claude`. If TA itself dies mid-goal, the next goal start removes the leftover install. Your own agent config is not touched. The outcome for each goal is written to `.ta/compression/hook-<goal-id>.json` (version, edition, licence, whether it was active).

If the hook cannot be installed or verified, the goal runs with no optimizer and the goal output says `optimizer: none (rtk hook not verified: <reason>)`. No RTK numbers are reported for that goal.

Licence guard: TA accepts only the `rtk-oss` edition (Apache-2.0). The full `rtk` edition (Apache-2.0 plus BUSL-1.1) is refused with the install command. For a local experiment only, set `allow_busl = true` under `[optimizers.input.rtk]`; the record notes the opt-in. If TA cannot tell which edition a binary is, it refuses.

To change what TA does, override any field under `[optimizers.input.rtk]`; fields you leave out keep their defaults. These are the defaults:

```toml
[optimizers.input.rtk]
binary      = "rtk"
min_version = "0.23.0"
edition     = "oss"
verify      = ["hook", "check", "git status"]   # must exit 0 for the hook to count as active
touches     = [".claude"]                       # staging paths the install may change; restored afterwards
agents      = ["claude-code"]                   # other agents run unoptimised

[optimizers.input.rtk.settings_hook]
file    = ".claude/settings.json"
event   = "PreToolUse"
matcher = "Bash"
command = "rtk hook claude"
```

On the Claude Code agent RTK's own name for it is `claude` (`claude-code` is rejected by RTK); TA's `agents` list uses TA's agent names, and the hook command above already says `claude`.

To turn it off, remove `use = "rtk"` (or set `use = "none"`). Any other hook optimizer can be configured the same way with its own `[optimizers.input.<name>]` table once it is registered.

### When an optimizer keeps failing

On Windows the optimizer process is started with no console window, so a failing optimizer never flashes shell windows. After 5 failures in 5 minutes it is disabled for the session with a single message, and agents run without it. `ta compression status` shows the restart count and the last failure:

```
  Process:        suspended
  Restarts:       5
  Last failure:   health check failed at http://127.0.0.1:8787/health (2026-10-15T09:12:44Z)
```

Fix the cause, then run `ta compression enable` to resume.

The last failure is kept across a daemon restart, so a restart does not hide why the optimizer was disabled. After a restart it is shown as "from before the last daemon restart", with its original notice, and it clears when the optimizer passes a health check. A failure in the new run replaces it.

### Windows installer

The Windows `.msi` installer includes an optional "Enable context compression (headroom)" checkbox that runs `pip install headroom-ai[all]` during setup. The checkbox is checked by default.

---

## Trigger Layer (`ta-intake`)

Every goal has historically started from an explicit call — `ta run` or the MCP `ta_goal_start` tool. The trigger layer adds a first-class way for goal creation to be *fed* instead: a clock tick, an inbound email, or (in the future) a webhook can fire a goal without a human typing `ta run`.

Trigger types are **data, not code** — the same pattern already used for personas and plugins. Each type is one TOML file at `.ta/triggers/<type>.toml`; a community member can add a new trigger type by writing a config (and, for a genuinely new kind of source, a small Rust `TriggerSource` implementation), without touching `ta-intake` itself.

### Configuring a trigger

```toml
# .ta/triggers/schedule.toml
type = "schedule"
enabled = true
dispatch = "direct"
description = "Fires a goal on a recurring interval."

[settings]
interval_secs = 3600
goal_title = "Nightly health check"
```

```toml
# .ta/triggers/inbound-email.toml
type = "inbound-email"
enabled = true
dispatch = "queue"
description = "Polls the configured messaging plugin for new inbound emails."

[settings]
provider = "gmail"            # matches a discovered messaging plugin's name
account = "intake@example.com"
max_messages_per_poll = 25
```

```toml
# .ta/triggers/webhook.toml — build-milestone automation (v0.17.0.12.31)
type = "webhook"
enabled = true
dispatch = "direct"
description = "Continue the phase chain when a build-milestone PR merges."

[settings]
repo = "org/repo"                                  # required — GitHub "org/repo"
base_branch = "main"                                # default: "main"
head_branch_prefix = "feature/"                     # default: "feature/"
require_label = "ta-automation"                     # default: "ta-automation"; "" disables the check
build_command = "./dev cargo build --release -p ta-cli -p ta-daemon && bash install_local.sh && ta daemon restart"
```

Fields common to every trigger type:

| Field | Meaning |
|---|---|
| `type` | Trigger type identifier — must match the config filename (`<type>.toml`). |
| `enabled` | Whether `ta intake fire` will act on this trigger (default `true`). |
| `dispatch` | `"direct"` or `"queue"` — see below. |
| `description` | Free-text, shown by `ta intake list`. |
| `[settings]` | Trigger-type-specific keys (interpreted by that type's `TriggerSource`, not by `ta-intake` itself). |

### The 3 shipped trigger types

- **`schedule`** — fires once at least `settings.interval_secs` has elapsed since the last fire (a plain recurring interval; not a full cron-expression parser). `settings.goal_title` sets the created goal's title.
- **`inbound-email`** — polls the messaging plugin named by `settings.provider` (the same plugin discovery `ta workflow run email-manager` uses) for messages since the last watermark, and normalizes each into one event. `settings.account` and `settings.max_messages_per_poll` are optional.
- **`webhook`** — polls the event store (`.ta/events/`, populated by `ta-daemon`'s existing `/api/webhooks/github` and `/api/webhooks/vcs` endpoints) for merged pull requests matching `settings.repo`/`base_branch`/`head_branch_prefix` and carrying `settings.require_label`, then extracts the plan phase the PR's title closes (a `vX.Y.Z...` prefix). See "Build-Milestone Automation" below for what happens when it fires.

All three are real, working implementations — not stubs — in `crates/ta-intake` (`schedule.rs`, `email.rs`, `webhook.rs`), each with unit tests covering firing behavior.

### `dispatch`: direct goal vs. queue — a data-defined choice

Whether a fired event should turn into a goal *right away*, or be appended to a queue for later batch/regular processing, is configured per trigger type, not hardcoded in Rust. The two shipped defaults illustrate both:

- `schedule` → `dispatch = "direct"`: one event per interval tick maps naturally onto "create one goal now".
- `inbound-email` → `dispatch = "queue"`: mirrors the existing `ta workflow run email-manager` batch-fetch-then-process model.

A community-authored trigger type can pick either value regardless of its type — `ta-intake` never special-cases the two built-ins.

### Firing a trigger

```bash
# See what's configured.
ta intake list

# Poll a trigger once. Direct-dispatch events create a goal immediately
# (via `ta run --headless`, the same mechanism email-manager uses for reply
# goals); queued events are appended to .ta/intake-queue.jsonl.
ta intake fire schedule
ta intake fire inbound-email

# Preview without side effects (no goal, no queue write, no watermark advance).
ta intake fire schedule --dry-run

# See what's waiting in the queue.
ta intake queue
```

Each trigger type tracks its own watermark (last-fired timestamp) at `.ta/triggers/.state/<type>.watermark`, so repeated `ta intake fire` calls only act on genuinely new events.

`ta-intake` itself is a library crate with no CLI or daemon glue — `ta intake fire`'s dispatch behavior (shell out to `ta run`, or append to the queue file) is a thin, swappable consumer of `TriggerEvent`s. The routing brain (`ta-brain`, see below) is the primary consumer: every fired event is routed through `ta_brain::route()` before a goal is created, deriving team/persona/agent/security-tier/priority from the same normalized event. The one exception is the `webhook` trigger type (below) — its events drive a specific pull → build → next-phase sequence instead of the generic routed-goal path.

### Build-Milestone Automation

Automates the loop of launching a plan phase, waiting for its PR to merge, rebuilding/installing, and launching the next phase — the manual sequence a long chain of phases otherwise requires by hand.

**Set it up** with the `ta workflow build-milestone` preset — a thin composition of the `serial-phases` workflow's `--on-gate-failure=auto-fix` mode (see "Serial Phase Chains" above) and the `webhook` trigger type, not a new engine:

```bash
ta workflow build-milestone \
  --phases v0.17.0.13,v0.17.1 \
  --on-gate-failure auto-fix \
  --gate-failure-retry-cap 1 \
  --repo org/repo
```

This runs the given phases serially and, unless `--skip-trigger-setup` is passed, writes `.ta/triggers/webhook.toml` (shown above) so a later `ta intake fire webhook` picks the chain back up once the current phase's PR merges.

**Opt-in requirements (both required — this never fires by default):**

1. **The trigger config must exist.** `.ta/triggers/webhook.toml` is only created by an explicit `ta workflow build-milestone` run (or by hand) — there is no default-on webhook listener.
2. **The merged PR must carry the required label** (`require_label`, default `"ta-automation"`). A human's unrelated merged PR on the same repo/branch is never labeled, so it can never accidentally launch the next plan phase. TA applies this label automatically to PRs it opens when `.ta/workflow.toml`'s `[submit.git] build_milestone_label` is set to match:

   ```toml
   # .ta/workflow.toml
   [submit.git]
   build_milestone_label = "ta-automation"
   ```

   `ta workflow build-milestone` prints a reminder if this isn't set yet. Setting `require_label = ""` in the trigger config disables the label check entirely (reduced protection — still gated by the trigger file's existence).

**Continuing the chain** once a labeled PR merges:

```bash
ta intake fire webhook
```

This pulls the merged branch, runs the trigger's `build_command` (defaults to this repo's own build+install+restart sequence — override per project), resolves the next pending PLAN.md phase (via the same dependency-graph-aware logic `ta plan status` uses, never document position), and launches it with `ta run "<next-phase-id>" --accept-terms`. Wire this to fire automatically from a CI post-merge step, or a cron entry running `ta intake fire webhook` on an interval. When there is no next pending phase, this is a no-op — the milestone is complete, not an error.

**Tuning the auto-fix retry cap:** `--gate-failure-retry-cap` (default 1) bounds how many follow-up fix goals `serial-phases` launches per gate failure before escalating to a human — see "Serial Phase Chains" above for the full behavior. Raise it for gates prone to flaky/incremental fixes; a second consecutive failure always escalates regardless of the cap's value once exhausted.

---

## Routing Brain (`ta-brain`)

Every goal request — whether an explicit `ta run` invocation or a fired trigger event (`ta-intake`, above) — is resolved through one shared function: `ta_brain::route()`. It answers five questions the same way regardless of how the request arrived:

- **team** — which team role (`.ta/team.toml`) owns this work
- **persona** — which persona (`.ta/personas/<name>.toml`), if any
- **agent** — which agent/model framework runs it
- **security_tier** — how autonomously it can proceed (`read_only` / `suggest` / `auto`)
- **priority** — how urgent it is relative to other pending requests (`low` / `normal` / `high` / `urgent`)

Each is resolved through the same shape of tiered lookup already used for `agent` since the `Switch` action landed (most-specific override wins):

1. An explicit flag (`--team`, `--persona`, `--agent`, `--security`, `--priority` on `ta run`)
2. A per-workload-type binding in `.ta/workflow.toml`
3. A workflow-level default (`.ta/team.toml`'s per-role binding for `security`/`persona`; `.ta/workflow.toml`'s `[team]`/`[security]`/`[priority]` defaults otherwise)
4. A built-in heuristic or fallback

### Workload classification

Before resolving the tiers above, `ta-brain` classifies the request's **workload type** — `bugfix`, `docs`, `feature`, `refactor`, `test`, `release`, `security`, `chore`, or `other` — from the goal title (and, for triggers, the event payload), unless `--workload` (or a trigger's `settings.workload`) gives it explicitly. This is the same `--workload` flag introduced for the agent tier; it now also drives team/persona/security/priority resolution.

Workload classification is a simple, auditable keyword heuristic (not a model) — every classification includes a confidence score, and low-confidence classifications are treated conservatively: **`security_tier = "auto"` is automatically downgraded to `"suggest"`** whenever workload-classification confidence is below 65%, so an uncertain guess never hands full autonomy to the advisor. The downgrade (and its reason) is always included in the routing decision's rationale.

### Config surface

`.ta/workflow.toml` gains three new top-level defaults and one new per-workload-type table, all additive — the existing `[agent]`/`[workload_agents]` tables from the `Switch` action are untouched:

```toml
[team]
default = "implementer"

[security]
default = "suggest"

[priority]
default = "normal"

# Per-workload-type overrides — sibling to [workload_agents], one table
# per classified (or explicit) workload type.
[workload_types.bugfix]
team = "implementer"
persona = "careful-reviewer"
security = "suggest"
priority = "high"

[workload_types.security]
team = "reviewer"
security = "read_only"
priority = "urgent"
```

A triggered event can supply the same hints via its `.ta/triggers/<type>.toml`'s `[settings]` table (`team`, `persona`, `security`, `priority`, `workload`) — read the same untyped way other per-type settings already are, so a community trigger type needs no `ta-brain` code change to participate.

### `ta run` flags

```bash
ta run "Fix the login bug" --team implementer --security suggest --priority high
```

`--team`, `--security`, and `--priority` are new alongside the existing `--agent`, `--persona`, and `--workload`. Every `ta run` invocation logs its full routing decision (team/persona/agent/security/priority/workload + rationale) to `.ta/routing-decisions.jsonl` and prints a `[routing]` summary line — view the history with:

```bash
ta intake routing --limit 10
```

Once the goal exists, `ta run` records its goal id on that log entry. Gateway tools that gate on the security tier (`ta_human_verify`, `ta_external_action`) look up the decision for the calling goal's own id, so concurrent goals never share a tier. A goal with no matching entry (including entries written before the id was recorded) is treated as `general` / `suggest`, never `auto`.

### Team coordinator

The "team coordinator" — something that watches pending/queued work and recommends who should handle it next — is a **capability of the existing Advisor**, not a new persistent role (see `PLAN.md`'s v0.17.0.12.20 entry for the full rationale: it reuses the Advisor's existing `AdvisorSecurity` trust tri-state rather than inventing a second one).

```bash
# Read-only: priority-ordered recommendations for everything in
# .ta/intake-queue.jsonl, with full rationale.
ta intake coordinate

# Also act: dispatch (create a goal for, then dequeue) every recommendation
# whose resolved security_tier is "auto"; recommendations with low workload-
# classification confidence get one clarifying question first (see below);
# everything else stays queued for `ta intake fire` or manual review.
ta intake coordinate --dispatch
```

Each recommendation carries one of three outcomes, not just an auto/review binary:

- **auto-eligible** — confidently classified and resolved to `security_tier = "auto"`; dispatched immediately with `--dispatch`.
- **needs review** — confidently classified, but not at `auto` security; stays queued for a human.
- **needs clarification** — workload-classification confidence is too low to trust either an autonomous dispatch or a silent "review later" — see below.

### Advisor-Driven Goal Creation: "just tell TA what you want"

Rather than filling in `--team`/`--persona`/`--agent`/`--security`/`--priority` yourself, hand the advisor a plain sentence and let `ta-brain::route()` resolve everything:

```bash
ta advisor create "also clean up the flaky login test"
```

This is the single natural-language front door for goal creation — it routes the raw prompt through the exact same `route()` function every other entry point uses (explicit `ta run` flags, triggered events), so a free-text request and a fully-flagged one are never resolved by two different systems:

- **High confidence** (workload-classification confidence ≥ 65%): the goal is routed immediately — zero clarification. At `security_tier = "auto"` it's fired directly; at `suggest` you're shown the exact `ta run ...` command and asked to confirm; at `read_only` the command is printed (and copied to your clipboard on macOS) for you to run yourself.
- **Low confidence**: the advisor asks exactly **one** clarifying question — reusing the same `ta_ask_human`-backed headless-agent mechanism already built for draft-review conversations, not a new conversational loop — folds your answer into the objective, and re-routes once. It never asks a second question; if the re-routed decision is still low-confidence, you'll see why in the `[routing]` rationale.

```bash
# Force a security tier regardless of what route() would otherwise resolve —
# same "explicit beats everything" semantics as `ta run --security`.
ta advisor create "fix the auth bypass" --security auto

# Non-interactive: skip the clarifying question and any run confirmation,
# and emit the full routing result (including any clarification) as JSON.
ta advisor create "improve onboarding" --no-input --json
```

`ta advisor create` also folds in workflow-template matching: if your prompt closely matches a known workflow template (e.g. "implement remaining v0.15" matching the built-in `plan-build-phases` template), the `[routing]` output names the matched template — one signal `route()` consults, not a second, separate template-matching step you'd need to run yourself.

The team coordinator (`ta intake coordinate --dispatch`, above) uses the identical clarifying-question mechanism for `needs_clarification` trigger-queue events — one clarification pattern for both the interactive and the automated entry points.

---

## Developer Notes

### Tests never reach a paid agent

`cargo test` must never spend money. Several code paths shell out to a paid agent: `ta draft apply` derives a goal title through `meridian summarize-title` (which spawns a real `claude --print`), `ta_goal_start` launches `ta run --headless --agent claude-code`, and the constitution, style, release-notes, `ta dev`, and follow-up commands run `claude --print`. All of them check one guard, `TA_TEST_NO_EXTERNAL_AGENTS`:

- `.cargo/config.toml` `[env]` sets `TA_TEST_NO_EXTERNAL_AGENTS=1` for every `cargo test`, `cargo run` and `cargo build` in the workspace, and child processes (for example the `ta` binary a test spawns) inherit it.
- Code compiled with `cfg(test)` is blocked even if the variable is missing.
- When blocked, the meridian resolver returns "not found" (so no derived title is written), agent launches report `launched: false`, and `claude --print` commands refuse with a message that names the guard.
- An installed `ta`/`ta-daemon` never sees the variable, so real `ta draft apply` still derives titles and real goals still launch.
- To run a real agent from a cargo run on purpose (the `just shell` and `just daemon` recipes do this), set `TA_TEST_NO_EXTERNAL_AGENTS=0` in the shell; the config entry does not override your value. Never do this for `cargo test`.

New code that can spawn `claude`, `codex`, `ollama`, `meridian` or `ta run` must check `ta_goal::external_agents_blocked!()` before spawning. `apps/ta-cli/tests/no_external_agents.rs` fails if the guard is no longer exported to tests.

To confirm a test run spent nothing, run `ta cost report --detail --group-by session_family --since <time>` after `cargo test -p ta-cli` and check that no new title-extraction sessions appear.

### Validating changes locally (ci-local)

GitHub Actions minutes are limited (macOS runners bill 10x, Windows 2x), so changes are proven on your machine first and CI is only the final, cheap confirmation. `scripts/ci-local.sh` is the one command that runs every CI check with CI's own commands:

```bash
scripts/ci-local.sh                 # everything below; ends with the evidence line
scripts/ci-local.sh --quick         # checks + host fmt/clippy only (inner loop)
scripts/ci-local.sh --only windows  # one group: checks, host, windows, linux
scripts/ci-local.sh --skip-docker   # no Linux container (Docker not running)
scripts/ci-local.sh -v -x           # stream output, stop at the first failure
scripts/ci-local.sh --clean         # delete the caches and Docker volumes it made
```

| Group | What runs | CI job it mirrors |
|-------|-----------|-------------------|
| `checks` | version consistency (Cargo.toml, CLAUDE.md, manifests), no-ip-docs, secret scan, script self-tests, `actionlint` (if installed) | `Version consistency` |
| `host` | fmt, `clippy -D warnings`, `cargo test --workspace`, the three standalone channel plugins, `ta --version`, leftover-process guard (as a before/after delta, because your own `ta-daemon` may be running), and on macOS the Seatbelt conformance suite with skips treated as failures | `Lint and Test (macos-latest)`, the fmt/clippy/test part of `Lint and Test (ubuntu-latest)` |
| `windows` | `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` on the rustup toolchain pinned by `rust-toolchain.toml` | the compile gate of `Windows Build` |
| `linux` | clippy, `cargo test --workspace` and the sandbox-conformance container cases inside a Docker container on the Docker VM's native architecture (aarch64 on Apple silicon), as a non-root user like a CI runner | `Lint and Test (ubuntu-latest)`, `Linux Sandbox Conformance` |

The run prints a PASS/FAIL table, then what it did **not** cover, then one line. When every selected step passed and the working tree is committed, that line is `ci-local: all green at <sha> <date>`; paste it into the pull request body. A partial run prints `ci-local: green at <sha> <date> (NOT covered: ...)`, and a run with uncommitted changes prints no evidence line (the sha would not describe what was tested) unless you pass `--allow-dirty`. Failed steps print their last 40 lines and a log path under the cache directory.

What a local run cannot show, and the script says so every time: Windows tests are type-checked and linted but never executed (the C dependencies `ring` and `aws-lc-sys` are replaced by empty stand-ins for that one target, which is sound only because `clippy` never links), AppContainer and Credential Manager behaviour, the x86_64 Linux architecture, the Linux sandbox host suite on a bare runner kernel, the real macOS Keychain (never touched), and release packaging.

Safety: the script runs every cargo command under `env -i` with a throwaway `HOME`, sets `TA_NO_KEYCHAIN=1` and `TA_TEST_NO_EXTERNAL_AGENTS=1`, and replaces the macOS codesigning cargo runner with `/usr/bin/env`, so it never reads the Keychain or your `~/.ta` and never reaches a paid agent.

Caching makes re-runs incremental. Host and Windows build directories live under `~/.cache/ci-local/ta` (override with `CI_LOCAL_CACHE`); the Linux group uses Docker volumes `ta-ci-local-src`, `ta-ci-local-target`, `ta-ci-local-cargo` and `ta-ci-local-sandbox-target`. Expect roughly 8-12 GB for the host build, 4-6 GB for Windows and 8-12 GB for the Linux volume once warm. `scripts/ci-local.sh --clean` removes all of it, including the `ta-ci-local:<rust version>` Docker image. The script refuses to start with less than 10 GB free.

What CI itself runs, so you know what is left after a green `ci-local`:

- **Pull request:** `Version consistency` (seconds) and one ubuntu job (`Lint and Test (ubuntu-latest)`: fmt, clippy, test). Docs-only pull requests stop after the cheap checks. A newer push cancels the stale run.
- **Push to `main`** (the merge of a composite pull request), **`workflow_dispatch`** (`gh workflow run ci.yml --ref <branch>`), or a pull request labelled **`full-ci`** (add the label before pushing; it is read when the pull request is opened or pushed to): the macOS, Windows and Linux Sandbox Conformance jobs run too. On an ordinary pull request those jobs are skipped, and a skipped job reports success so the required check names still resolve. Linux Sandbox Conformance also runs on a pull request that touches `crates/ta-runtime` or `crates/ta-sandbox`.
- **Nightly:** builds the five release targets only when code (not just docs) changed since the last nightly; it does not repeat the tests CI already ran on `main`.

Never push again just to trigger CI: fix locally, re-run `scripts/ci-local.sh`, push once. Re-run a red CI job from the Actions page instead of pushing an empty commit.

---

## Getting Help

- **Source and documentation**: [github.com/trustedautonomy/ta](https://github.com/trustedautonomy/ta)
- **Report bugs**: [GitHub Issues](https://github.com/trustedautonomy/ta/issues)
- **Development roadmap**: [PLAN.md](../PLAN.md)
- **Architecture overview**: [docs/architecture/ta-architecture-reference.md](architecture/ta-architecture-reference.md)
