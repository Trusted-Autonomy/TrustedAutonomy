# TA Architecture Reference (Current State)

**Status**: stable maintainer reference. First published 2026-07-16; the runtime and security architecture (§5–§9) and the review checklist (§10) were added and re-verified against the code in 2026-11.
**Audience**: maintainers, contributors and security reviewers who need "how is this actually set up," not the plain-language product description.
**Purpose**: the current-state architecture — what's built, where the trust boundaries are, which module enforces each protection, and why the repo is organized the way it is. It formalizes the working notes in [`docs/design/ta-concepts-and-architecture.md`](../design/ta-concepts-and-architecture.md), which remains the historical record of *how* these decisions were reached.
**How to read it**: §1–§4 explain the request model and the crate boundaries. §5 is the runtime picture (containers, goal lifecycle, state on disk). §6 is the security resource-access map, the per-OS sandbox matrix, the secrets data flow and the policy stack. §7–§9 cover audit, plugins and VCS adapters. §10 is a checklist for starting a security review. Every file reference is relative to the repo root; every claim names the module that enforces it. If a claim stops matching the code, that is a bug in this document: fix the document.
**Plain-language companion**: [`docs/guides/what-is-ta.md`](../guides/what-is-ta.md).
**Short version**: [`where-trust-ends.md`](where-trust-ends.md) is a one-page map of how the pieces fit and where TA's protection stops.
**Companion references**: [`ta-action-reference.md`](../design/ta-action-reference.md) (the Write/Review/Decision/Commit/Reject action vocabulary), [`ta-data-format-spec.md`](../design/ta-data-format-spec.md) (the schemas behind §3), [`ta-cli-verb-reference.md`](../design/ta-cli-verb-reference.md) and [`ta-user-personas.md`](../design/ta-user-personas.md) (the CLI surface), [`docs/TA-CONSTITUTION.md`](../TA-CONSTITUTION.md), [`docs/security/KEY-CUSTODY.md`](../security/KEY-CUSTODY.md), and [`docs/USAGE.md`](../USAGE.md) (operator-facing configuration for everything below).

**Diagram conventions.** All diagrams are Mermaid and render on GitHub. Solid arrows are permitted access paths, dotted arrows are paths that are denied by design. Edge labels carry a short id (for example `A7`); the table under each diagram maps the id to the protection applied and the module that enforces it.

---

## 1. The Three-Tier Request Model, As Built

Every unit of work TA does — however it originates — flows through the same three tiers:

```
Tier 1: Triggers (ta-intake)   — how work gets fed in
        │
        ▼
Tier 2: Routing Brain (ta-brain) — who does it, how autonomously, how urgently
        │
        ▼
Tier 3: Back Office (staged review) — Write → Review → Decision → Commit/Reject/Escalate
```

A fourth, orthogonal concern — **Tier 0, substrate maintenance** (`ta doctor`, `ta gc`) — keeps the tiers above healthy but isn't part of any one goal's flow. See §1.4.

### 1.1 Tier 1 — Triggers (`ta-intake`)

`ta-intake` is a **library crate with no CLI or daemon glue** — its only job is "normalize an external event into one `TriggerEvent` shape." Everything downstream (dispatch to a goal, append to a queue, route through `ta-brain`) is a thin, swappable consumer.

Trigger types are **data, not code** — the same pattern used for personas and plugins. Each type is one TOML file at `.ta/triggers/<type>.toml`:

```toml
type = "schedule"
enabled = true
dispatch = "direct"       # or "queue"
[settings]
interval_secs = 3600
goal_title = "Nightly health check"
```

Two shipped, real (not stub) `TriggerSource` implementations: `schedule` (fires on an elapsed interval) and `inbound-email` (polls a messaging plugin for new messages since a watermark). A community-authored trigger type needs only a config file plus, for a genuinely new kind of source, a small `TriggerSource` implementation — no `ta-intake` code change.

`dispatch` is per-type, not hardcoded: `"direct"` creates a goal immediately (`ta run --headless`); `"queue"` appends to `.ta/intake-queue.jsonl` for batch/coordinator processing. Each trigger type tracks its own watermark independently, so repeated fires only act on genuinely new events.

### 1.2 Tier 2 — Routing Brain (`ta-brain`)

Every goal request — an explicit `ta run` invocation, a fired trigger event, or a free-text `ta advisor create` prompt — resolves through **one shared pure function**, `ta_brain::route()`. This is the load-bearing design discipline of this tier: one decision function, called identically regardless of how the request arrived, so an explicit CLI call and an automated trigger can never be resolved by two different systems that quietly disagree.

`route()` answers five questions:

| Question | Values |
|---|---|
| **team** | which team role (`.ta/team.toml`) owns the work |
| **persona** | which persona (`.ta/personas/<name>.toml`), if any |
| **agent** | which agent/model/framework runs it |
| **security_tier** | `read_only` / `suggest` / `auto` — how autonomously it may proceed |
| **priority** | `low` / `normal` / `high` / `urgent` |

Each is resolved through the same tiered lookup (most-specific wins):
1. Explicit flag (`--team`/`--persona`/`--agent`/`--security`/`--priority` on `ta run`)
2. Per-workload-type binding (`.ta/workflow.toml`'s `[workload_types.<type>]`)
3. Workflow-level default (`.ta/team.toml` per-role binding, or `.ta/workflow.toml`'s top-level `[team]`/`[security]`/`[priority]`)
4. Built-in heuristic fallback

Before resolving those tiers, `route()` classifies the request's **workload type** (`bugfix`, `docs`, `feature`, `refactor`, `test`, `release`, `security`, `chore`, `other`) from the title/payload — a simple, auditable keyword heuristic, not a model, always carrying a confidence score. Low-confidence classification is handled conservatively: `security_tier = "auto"` automatically downgrades to `"suggest"` below 65% confidence, so an uncertain guess never grants full autonomy on its own. Every routing decision (including the downgrade and its reason) is logged to `.ta/routing-decisions.jsonl`.

**Two entry points sit in front of `route()`, not beside it:**
- **`ta intake coordinate [--dispatch]`** — the "team coordinator" is a capability of the existing Advisor (its `AdvisorSecurity` trust tri-state extended, not a new persistent role), triaging `.ta/intake-queue.jsonl` into `auto-eligible` / `needs review` / `needs clarification`.
- **`ta advisor create "<free text>"`** — parses a raw sentence into title/objective/hints via the same advisor-agent headless-conversation mechanism used for draft-review dialogue, then feeds the result into `route()` exactly as a structured request. High confidence routes immediately; low confidence asks exactly one clarifying question (via the same `ta_ask_human`-backed mechanism, see §1.3) and re-routes once. This folds `ta-workflow::intent::resolve_intent`'s workflow-template matching in as one signal `route()` consults, not a second parallel intent system.

### 1.3 Tier 3 — Back Office (Staged Review)

The most mature tier, and the one that doesn't change shape as part of this overhaul: an agent works inside a staged overlay (`.ta/staging/<goal-id>/`); the result becomes a reviewable `DraftPackage` (diff + AI summary + supervisor verdict); a human or a trusted policy approves; `apply` materializes it. See [`ta-action-reference.md`](../design/ta-action-reference.md) for the full Write/Review/Decision/Commit/Reject/Escalate vocabulary this tier implements, and [`ta-data-format-spec.md`](../design/ta-data-format-spec.md) for the wire shapes (`Goal`, `Draft`/`Artifact`).

**What's new in this tier as of 12.26/12.27 — confidence-gated verification, closing the loop it opens:**

`ta_human_verify` replaces `ta_ask_human`'s unconditional block-and-wait (kept registered as a deprecated alias) with a two-stage synthetic pre-check before ever escalating to a real human:
1. **Opinion pass** — a headless-agent call answers the question the way a careful human reviewer would, with explicit reasoning and self-reported confidence.
2. **Validator pass** — an independent second headless-agent call, sharing no prompt/context with the opinion pass, critiquing the opinion's reasoning rather than trusting its confidence, producing a `DecisionInput` (verdict/risk/confidence).

The pair is scored through the same generic `ta_decision::gate::decide()` used elsewhere in the graph. `Commit` auto-confirms (writing the full opinion + validator reasoning to `.ta/human-verify-audit.jsonl`, gitignored); `Reject`/`Rework`/`Escalate` fall through to a real blocking human question, with the synthetic reasoning attached as context. A `security_tier != "auto"` workload always escalates straight through, skipping the synthetic stage entirely — per-`workload_type` thresholds live in `.ta/workflow.toml`'s `[human_verify.<type>]`.

**Red-team autoreward (12.27) closes the remaining gap**: the validator only checks whether the opinion's reasoning is internally *sound* — it can't catch a mistake both LLM passes are blind to in the same way. `ta audit human-verify sample` runs a distinctly-framed adversarial pass ("assume this is wrong; find the failure the opinion+validator pair missed," never a second soundness check) over a sample of already-auto-confirmed entries. Confirmed misses are appended to `.ta/verify-failures.jsonl` — **committed, not gitignored**, a durable calibration dataset — and feed back into the system two ways: (a) folded into future opinion/validator prompts for that `workload_type` as few-shot context, and (b) if misses cluster above a configurable rate, a threshold-tightening *proposal* is appended to `.ta/verify-threshold-proposals.jsonl` for a human to approve — never applied automatically, since thresholds are a trust boundary. `ta audit human-verify metrics` surfaces auto-confirm rate, catch rate, and false-confirm rate per `workload_type` over time, so drift is visible instead of discovered after an incident.

### 1.4 Tier 0 — Substrate Maintenance (`ta doctor`, `ta gc`)

Not a Trigger, not the Brain, not part of the Write/Review/Decision/Commit/Reject graph. `ta doctor`'s checks (daemon health, disk pressure, stale goals/staging dirs/drafts, version/plan drift, log size) are the health of the substrate the three tiers above run on — orthogonal to any specific goal or routing decision, the same way office facility maintenance has nothing to do with any one contractor's job. `ta gc` is the same Tier-0 backend, exposed as the non-interactive alias (`doctor --fix --yes`) for cron/unattended use.

---

## 2. Crate Map and Library-Crate Boundaries

The Cargo workspace lists 49 members in the root `Cargo.toml`; `ta-data-spec` is a path dependency of `ta-daemon` that Cargo includes automatically, so `cargo metadata` reports 50 packages. The binaries are `ta` (`apps/ta-cli`) and `ta-daemon`; `ta-sandbox-exec` is a helper binary inside `ta-runtime` (`crates/ta-runtime/src/bin/ta-sandbox-exec.rs`) and `gh_shim` a helper inside `ta-cli`. `apps/ta-studio-mac` is a macOS launcher outside the Cargo workspace. Plugins under `plugins/` are separate Cargo projects excluded from the workspace (see §8).

The layers below group crates by responsibility, not by strict dependency direction (dev-dependencies and some mutual references exist; use `cargo metadata` for exact edges).

| Layer | Crate | Owns |
|---|---|---|
| **Domain model and state** | `ta-goal` | `GoalRun` and its state machine, `SecurityLevel`/`SecurityProfile`, goal origin stamping (`origin.rs`), token/USD spend ceilings (`spend.rs`), chat-mode tool surface (`chat_mode.rs`, `tool_surface.rs`) |
| | `ta-changeset` | `DraftPackage`/`Artifact`, supervisor review, `secret_scan`, tool classification |
| | `ta-workspace` | Staging overlay (`overlay.rs`, `lazy_cow.rs`), `path_safety.rs`, conflict detection, change store |
| | `ta-events`, `ta-lifecycle`, `ta-memory`, `ta-session`, `ta-plan`, `ta-plan-wayfinder`, `ta-task-intake`, `ta-governed-paths`, `ta-init`, `ta-extension`, `ta-output-schema`, `ta-build`, `ta-data-spec` | Event bus; daemon self-update; project memory; human-control-plane sessions; `PLAN.md` model and Wayfinder-backed plan store; task intake queue (flock-protected); managed-path journal; `ta init` templates; daemon extension traits; agent output parsing; build adapters; versioned JSON Schemas |
| **Security and trust** | `ta-policy` | `CapabilityManifest`/`PolicyEngine`, `PolicyDocument` (`.ta/policy.yaml`), auto-approve conditions, constitutions (v1 per-goal, v2 rules), read policy and chat grants, business budgets |
| | `ta-runtime` | Agent process launch, OS sandbox providers (Seatbelt, bubblewrap/Landlock/seccomp, AppContainer/Job Object), egress proxy, env scrubbing, verification sandbox, runtime plugins |
| | `ta-credentials` | Per-user state dir and state root, custody (keychain or file), age-encrypted vault, human credential, daemon tokens, connector registry |
| | `ta-credential-broker` | Biscuit-token grants: mint, attenuate, verify offline, revoke; git/`gh` credential shims |
| | `ta-audit` | Hash-chained audit log, goal audit ledger, signed checkpoints, Ed25519 attestation |
| | `ta-sandbox` | Application-level allowlisted command execution (not an OS sandbox) |
| | `ta-mediation` | `ResourceMediator` trait and `FsMediator`/`ApiMediator` staging abstractions |
| **Orchestration** | `ta-intake` (Tier 1), `ta-brain` (Tier 2), `ta-advisor`, `ta-workflow`, `ta-actions`, `ta-context-opt`, `ta-cleanup`, `ta-release`, `ta-agent-whiteboard` | Triggers and routing (§1); workflow engine and consensus graph; external-action governance (capture, rate limits, plugin dispatch); optimizer slots; one cleanup engine for `ta doctor`/`ta gc`; release adapters; live multi-agent coordination |
| **Integration** | `ta-submit` | `SourceAdapter` (git, svn, perforce, none), adapter registry, release-branch routing (§9) |
| | `ta-plugin` | Shared JSON-over-stdio plugin transport, manifest schema and discovery (§8) |
| | `ta-connector-fs` (+ `web`, `mock-drive`, `mock-gmail`, `slack`, `discord`, `email`, `unreal`, `unity`, `comfyui`), `ta-db-proxy`, `ta-db-overlay`, `ta-agent-ollama` | Connectors, channel delivery adapters, database-proxy plugin trait and draft overlay, local-model agent |
| **Surfaces** | `ta-mcp-gateway` | MCP server: the tool surface agents call back into, policy checks, draft submit and auto-approve, constitution gate |
| | `ta-daemon` | HTTP API (axum, SSE, `/ui`) and MCP stdio mode; auth, human gate, watchdog, channel listeners |
| | `apps/ta-cli` | `ta` command line: `run`, `draft`, `goal`, `audit`, `credentials`, `sandbox`, `policy`, `constitution`, the out-of-sandbox gateway launcher and in-sandbox bridge |

Dependency facts worth knowing (from `cargo metadata`): `ta-credentials` and `ta-goal` have no `ta-*` dependencies; `ta-audit` and `ta-credential-broker` depend only on `ta-credentials`; `ta-policy` depends on `ta-goal` and `ta-workspace`; `ta-runtime` depends on `ta-credentials`, `ta-goal`, `ta-plugin` and `ta-policy`; `ta-mcp-gateway` depends on 24 `ta-*` crates; `ta-daemon` and `ta-cli` sit on top.

**Boundary table for the three-tier model (§1):**

| Crate | Owns | Consumed by |
|---|---|---|
| `ta-intake` | `TriggerEvent` normalization, per-type `TriggerSource` trait, watermarking | `ta intake fire`/`list`/`queue`/`coordinate` (thin CLI glue), `ta-brain` |
| `ta-brain` | `route()` — the pure decision function; workload classification | `ta run`, `ta advisor create`, `ta intake coordinate --dispatch`, any future trigger-fired entry point |
| Back office (`ta-changeset`, `ta-policy`, `ta-goal`, `ta-submit`) | Staging, `DraftPackage`, `ApprovalRule`/`AccessConstitution`, per-application `commit()`, supervisor review | `ta draft`/`ta run`/`ta apply` command paths |
| `ta-mcp-gateway` | `ta_human_verify` (+ deprecated `ta_ask_human` alias), other MCP tool surfaces | Agents calling back into TA mid-goal; the human-verify audit/red-team loop (§1.3) |
| `ta-data-spec` | The five versioned JSON Schema wire types (§3) | `ta-daemon`'s API layer, Studio, community trigger-configs/plugins |

---

## 3. Data-Format Specs — The Real Interface Boundary

TA stays a **single Cargo workspace**, not a split of per-tier repos — a split would add cross-repo schema drift and version-pinning friction without a real payoff for a project with a single release train. Instead, the boundary between TA's core and everything that needs to interoperate with it (Studio, community trigger-configs, community plugins) is enforced at the **data** level.

`ta-data-spec` (published v0.17.0.12.21) generates versioned JSON Schema directly from the real, already-`serde`-annotated Rust types via [`schemars`](https://docs.rs/schemars) — not a hand-maintained mirror that can drift from what's actually serialized on the wire:

| Spec | Rust type | Crate |
|---|---|---|
| `Goal` | `GoalRun` | `ta-goal` |
| `Draft` / `Artifact` | `DraftPackage` / `Artifact` | `ta-changeset` |
| `TriggerEvent` | `TriggerEvent` | `ta-intake` |
| `RoutingDecision` | `RoutingDecision` | `ta-brain` |
| `Persona` | `PersonaConfig` | `ta-goal` |

Each schema carries a stable `$id` and an explicit `x-ta-schema-version`, independent of the workspace semver. A schema-sync test fails CI if a checked-in schema drifts from what the current Rust types would generate; a round-trip test fails CI if a type change breaks deserialization of a frozen example — the concrete guarantee behind "a schema change that breaks an existing serialized example fails CI."

**The Studio boundary rule, and how it's enforced**: Studio is a separately-deployable add-on against the daemon's HTTP/SSE API — it may never special-case internal Rust types, only the versioned spec above. Since Studio is JS, the rule is enforced one layer down, at `ta-daemon`'s own API response types: prefer a purpose-built response DTO over serializing an internal type directly; a response may embed a spec type directly only alongside an explicit `schema_version` field. `ta-data-spec`'s `studio_boundary.rs` test statically scans `ta-daemon`'s API response definitions for a spec type embedded without that sibling field and fails CI if it finds one.

Full detail: [`ta-data-format-spec.md`](../design/ta-data-format-spec.md).

## 4. Why This Stays One Monorepo

Multi-repo only pays off when pieces need independent release cadence or separate team ownership — neither applies here (single release train). A split would *add* the exact friction it would be trying to solve: cross-repo schema drift, version-pinning overhead, more install/setup steps. TA is already workspace-organized (~30 crates); the fix for coupling concerns is tighter internal boundaries — the library-crate split in §2 and the data-format contract in §3 — not repo boundaries. Studio remains what it already is: a separately-deployable add-on against the daemon's API, governed by the boundary rule in §3, living in the same workspace for now because nothing about it requires an independent release cycle.

---

## 5. Runtime Architecture

### 5.1 System context and containers

```mermaid
flowchart LR
  user["User / operator"]
  studio["Studio, shell, channel clients"]
  subgraph tabin["TA binaries (user privilege)"]
    cli["ta CLI"]
    dmn["ta-daemon: HTTP API, SSE"]
    gw["MCP gateway: ta serve --socket"]
    prx["Egress proxy"]
    brk["Credential broker"]
  end
  subgraph box["OS sandbox"]
    agent["Agent process"]
    brg["ta mcp-bridge"]
  end
  subgraph data["Data"]
    stg["Staging copy"]
    proj["Real project tree"]
    pta[".ta/ in project"]
    sroot["Per-user state root"]
    kc["OS keychain"]
  end
  subgraph ext["Outside the machine"]
    llm["Model API and allowlisted hosts"]
    plug["Plugins and external services"]
    vcs["VCS remote"]
  end
  user -->|commands| cli
  studio -->|HTTP and SSE| dmn
  dmn -->|spawns ta| cli
  cli -->|launches| agent
  cli -->|starts per goal| gw
  cli --> prx
  agent --> brg
  brg -->|"unix socket or named pipe"| gw
  agent -->|"CONNECT via proxy only"| prx
  prx --> llm
  agent -->|writes| stg
  gw --> stg
  gw --> brk
  cli -->|apply| proj
  cli --> pta
  gw --> pta
  cli --> sroot
  brk --> sroot
  sroot -.-> kc
  cli -->|JSON over stdio| plug
  dmn -->|JSON over stdio| plug
  cli -->|adapter| vcs
```

Legend: the CLI is the orchestrator for a goal (`ta run`); the daemon is a long-lived HTTP/SSE front end that spawns `ta` for most mutating work; the gateway is a per-goal MCP server that runs **outside** the sandbox and is reached by the agent through a bridge. The agent only ever writes to its staging copy; the real tree changes only at `ta draft apply`. The broker and the state root are reachable by TA processes, not by the sandboxed agent (§6).

### 5.2 Roles: CLI, daemon, gateway

| Process | Entry | Role | Notes |
|---|---|---|---|
| `ta` CLI | `apps/ta-cli/src/main.rs` | Runs most commands in-process (`ta run`, `ta draft apply`, `ta audit`, `ta credentials`). Orchestrates a goal end to end. | `ta run` is `commands/run.rs::execute`; apply is `commands/draft.rs::apply_package`. |
| `ta-daemon` | `crates/ta-daemon/src/main.rs` | `--api`: HTTP API (axum), SSE, `/ui` dashboard, watchdog, channel listeners, apply-journal recovery. Without `--api`: MCP over stdio on the same gateway server. | Binds `127.0.0.1` by default (`config.rs`); startup refuses a non-loopback bind with `require_token = false` unless explicitly allowed (`validate_auth_posture`). Spawns the `ta` binary for `/api/cmd` and agent subprocesses. |
| MCP gateway | `ta serve` (hidden command, `commands/serve.rs`), library `crates/ta-mcp-gateway` | The tool surface an agent calls back into: `ta_fs_*`, `ta_pr_build`/`ta_draft`, `ta_goal_*`, `ta_plan`, `ta_context`, `ta_human_verify`, `ta_external_action`, whiteboard, wayfinder, wiki and connector tools (71 tools; `tool_count_matches_expected` pins the count). | For sandboxed agents `ta run` starts `ta serve --socket <path>` outside the box (`commands/mediation.rs`); a fresh server instance is built per connection. A non-sandboxed Claude Code launch can instead spawn `ta serve` over stdio from `.ta/mcp-agent.json`. |
| `ta mcp-bridge` | `commands/mediation.rs` | In-sandbox stdio-to-socket relay. | Sends `Bearer <token>` handshake, reads the per-goal token from `TA_MCP_CONNECTION_TOKEN`. |

Chat mode (`ta run` with a chat launch) uses a separate gateway configuration: `TaGatewayServer::new_chat_mode` removes every tool not in `ta_goal::chat_mode::CHAT_MODE_MCP_TOOLS`, and the session carries a read-only manifest plus a biscuit read grant (§6.5).

### 5.3 Goal lifecycle

```mermaid
sequenceDiagram
  autonumber
  actor U as User
  participant CLI as ta run
  participant WS as Staging overlay
  participant SB as OS sandbox
  participant AG as Agent
  participant GW as MCP gateway
  participant DR as Draft build
  participant RV as Review
  participant AP as Apply
  participant VC as VCS adapter
  U->>CLI: ta run with title, optional max-tokens and max-usd
  CLI->>CLI: route via ta-brain, resolve agent, security level
  CLI->>WS: create overlay copy without .ta, .git and excludes
  Note over CLI,WS: goal Created, Configured, Running
  CLI->>GW: start gateway outside the sandbox, mint per-goal token and grants
  CLI->>SB: decide posture, scrub env, wrap spawn
  SB->>AG: exec agent with cwd set to staging
  AG->>GW: MCP calls through bridge with bearer token
  GW->>WS: fs tools via policy grants and path safety
  AG-->>CLI: exit, or stopped at a token ceiling
  Note over CLI: goal Finalizing
  CLI->>DR: diff staging against source, build DraftPackage, supervisor review
  Note over DR: draft PendingReview, goal PrReady
  alt gateway auto-approve path
    GW->>SB: run test and lint commands in sandbox
    SB-->>GW: pass, fail or unavailable
  else human review
    U->>RV: ta draft view, approve or deny
  end
  RV->>AP: apply the approved draft
  AP->>AP: lock, refuse infra artifacts, secret scan, conflict check, guard targets
  AP->>VC: prepare, commit, push, open review
  AP-->>U: Applied, audit ledger entry written
```

Legend and hop-by-hop references:

| Step | Code |
|---|---|
| Route and agent resolution | `ta_brain::route()` (§1.2); `run.rs::resolve_effective_agent_full` |
| Overlay creation | `goal.rs::start_goal` → `ta_workspace::OverlayWorkspace::create_with_prepare` (`overlay.rs`); excludes from `.taignore`, defaults (`target/`, `node_modules/`, …) and adapter excludes; infrastructure dirs `.ta`, `.claude-flow`, `.hive-mind`, `.swarm`, `.projfs-scratch` and VCS dirs `.git`/`.svn`/`.hg` never ride along (`path_safety::is_infrastructure_component`). Staging modes: `Full` (default), `Lazy` (clone-on-write), `Smart`, `RefsCow`, `ProjFs`. |
| Gateway and token | `commands/mediation.rs` (socket in a 0700 temp dir, socket 0600; Windows named pipe with a protected DACL); per-goal broker grant minted in `run.rs`. |
| Sandbox decision and spawn | `commands/sandbox_launch.rs` (`plan`, `apply_env`) → `ta_runtime::sandbox_launch::decide` → `SandboxPolicy::try_apply`. A refused decision aborts the launch ("Launch refused by the sandbox policy"). |
| Token/USD ceiling | `run.rs::pump_agent_output` calls `ta_goal::spend::BudgetLimits::check` between turns in headless launches (§6.6). |
| Draft build | `draft.rs::build_package`: strips the TA header from `CLAUDE.md`, `overlay.diff_all()`, plan validation, `DraftStatus::PendingReview`, goal → `PrReady`; constitution gate runs in observe-only mode at build time (`record_built_draft`). |
| Auto-approve | `ta-mcp-gateway/src/tools/draft.rs::handle_draft_submit` (§6.7) and, for `ta draft apply`, `draft.rs::apply_package` with `auto_approve_refusal_for_draft` and `ta_decision::decide`. |
| Apply | `draft.rs::apply_package`: `ApplyLock` (`.ta/apply.lock`), `refuse_infrastructure_artifacts`, approval gate, secret scan (`secret_scan_mode`), 3-way merge of shared files (`apply-base.json`), `overlay.apply_with_conflict_check`, `guard_apply_targets` (re-checks every destination including symlink resolution before the first write; writes `.ta/apply.journal`), adapter flow, plan update, goal audit ledger entry, `GoalRunState::Applied`. |

State machines:

- `GoalRunState` (`ta-goal/src/goal_run.rs`, non-exhaustive): `Created`, `Configured`, `Running`, `Finalizing`, `DraftPending`, `PrReady`, `UnderReview`, `Approved`, `Applied`, `Merged`, `Completed`, `Closed`, `AwaitingInput`, `Failed`, `Custom`.
- `DraftStatus` (`ta-changeset/src/draft_package.rs`): `Draft`, `PendingReview`, `Approved`, `Denied`, `Applied` (with `ApplyProvenance`: `Manual`, `BackgroundTask`, `AutoMerge`), `Superseded`, `Closed`.
- `SecurityLevel` exists twice with different meanings: `ta_goal::SecurityLevel` (`Low`/`Mid`/`High`) selects a `SecurityProfile` (sandbox, approval, audit mode, constitution block mode, secret-scan mode); `ta_policy::SecurityLevel` (`Open`/`Checkpoint`/`Supervised`/`Strict`) is the `.ta/policy.yaml` posture consumed by the auto-approve functions.

### 5.4 State on disk

Project state lives in `<project>/.ta/`. Secrets and key material live **outside** the project, in the per-user state locations below, so that the project tree (which the agent's staging copy is cut from) never carries them.

**Project `.ta/` (code-created paths; owning crate in parentheses):**

| Path | Contents |
|---|---|
| `staging/<goal-id>/` | Overlay copy the agent works in (`ta-workspace`) |
| `goals/`, `store/`, `pr_packages/`, `interactive_sessions/` | Goal records, change store, draft packages (`ta-goal`, `ta-changeset`, gateway `config.rs::for_project`) |
| `audit.jsonl`, `goal-audit.jsonl` | Hash-chained event log and per-goal outcome ledger (`ta-audit`) |
| `policy.yaml`, `workflow.toml`, `constitution.toml`, `constitution-org.toml`, `constitutions/` | Policy document, workflow and security config, rule constitutions (`ta-policy`, `ta-init`) |
| `connectors.toml`, `credentials.json`, `broker_revocations.json`, `project-id` | Broker-mediation registry; age-encrypted vault ciphertext; biscuit revocation list; stable project id (`ta-credentials`, `ta-credential-broker`) |
| `routing-decisions.jsonl`, `human-verify-audit.jsonl`, `audit/constitution-decisions.jsonl`, `audit/auto-approve-shadow.jsonl`, `constitution-reviews/` | Routing, human-verify and constitution decision logs (`ta-brain`, gateway) |
| `team-sessions/<id>/budget-ledger.jsonl` | Business-budget ledger (`ta-policy::business_budget`, `ta-daemon/src/team_session.rs`) |
| `mcp-agent.json`, `mcp-agent-chat.json` | Stable agent MCP configs (no token inside) |
| `daemon.toml`, `daemon.pid`, `daemon.sock`, `office.yaml`, `heartbeats/`, `personas/`, `triggers/`, `task-intake/` | Daemon and intake config/state |
| `apply.lock`, `apply.journal`, `release-set.lock`, `release-set.json`, `consent.json`, `links.toml`, `staging-baselines/`, `keys/` | Apply coordination, release-set state, link cache, attestation key directory (default) |
| `plugins/<kind>/<name>/plugin.toml`, `plugins/channels/` | Project-local plugin manifests (§8) |

The staging copy never contains `.ta/` from the real project; TA-owned files inside staging (`<staging>/.ta/apply-base.json`, `plan_base.md`) are excluded from the diff.

**Per-user state** — two different directories:

| Location | Resolution | Contents |
|---|---|---|
| **User dir** (`ta_credentials::user_state_dir`, `human.rs`) | `$TA_USER_STATE_DIR` (must be absolute), else `~/.config/ta/human` on every OS. Never falls back to the current directory; a missing or relative home is an error. | `credential` (human credential) and `credential.sha256`, `assertion-keys.json`, `custody` (`file` or `keychain`), `state-dir` (relocation pointer) |
| **State root** (`state_dir.rs::resolve`) | `$TA_STATE_DIR` (absolute), else the `state-dir` pointer written by `ta state relocate`, else (cargo test binaries) a per-process temp dir, else the OS default: macOS `~/Library/Application Support/TrustedAutonomy`, Linux `$XDG_STATE_HOME/trusted-autonomy` (default `~/.local/state/trusted-autonomy`), Windows `%LOCALAPPDATA%\TrustedAutonomy`. Migration is verified-copy-then-rename; the daemon refuses to start if it fails. | `projects/<project-id>/` with `secrets/{broker-root-key,audit-key,vault-key}` (+ `rules-owner-key`), `daemon-tokens.json`, `tokens/`, `audit-checkpoints.jsonl`, `config-hashes.json`; `sandbox/policy.toml` (trusted sandbox policy), `sandbox/egress/<goal>.jsonl` (egress audit), `posture` |

**Custody.** Each secret is held either in the OS keychain or in an owner-only (0600) file in the state root. Precedence (`ta-credentials/src/custody.rs`): `TA_NO_KEYCHAIN` set → file; cargo test binary → file (`encryption::keychain_guard_active`); `<user dir>/custody` → as written; default → keychain. Keychain services: `trusted-autonomy-control-plane`, `trusted-autonomy-vault`, `trusted-autonomy-human`, `trusted-autonomy-agent-login`. Posture (`TA_POSTURE` or `<state root>/posture`): `default` reads legacy in-project key copies with a warning; `strict` refuses them. An unreadable or unrecognised posture value resolves to `strict`. See [`docs/security/KEY-CUSTODY.md`](../security/KEY-CUSTODY.md).

## 6. Security Architecture

### 6.1 Zones and trust boundaries

| Zone | Trusted? | Holds | Reached by |
|---|---|---|---|
| User / operator | Yes (the principal) | Human credential, keychain access | CLI, daemon API |
| TA control plane (CLI, daemon, gateway, broker, egress proxy) | Yes, runs as the user, **outside** the sandbox | All orchestration logic and every secret TA manages | Local processes started by the user |
| Agent process | **No** (model-driven, may be steered by hostile content) | Its staging copy, a private agent home, model API credentials | Runs inside the OS sandbox |
| Staging copy | Untrusted content | The agent's working tree | Written by the agent; read by TA to build the draft |
| Real project tree | Trusted | Source of truth | Changed only by `ta draft apply` |
| Project `.ta/` | Trusted configuration and logs | Policy, workflow, goal records, audit log, ledgers | TA processes; denied to the sandbox |
| Per-user state (state root, user dir, keychain) | Trusted | Keys, tokens, vault key, human credential, checkpoints | TA processes; denied to the sandbox |
| Network | Untrusted | Model API, allowlisted hosts | Agent only through the egress proxy |
| Plugins and external services | Operator-installed, trusted as the user | Channel, VCS, DB, messaging integrations | Over JSON-over-stdio from CLI/daemon |

### 6.2 Resource access map (main diagram)

```mermaid
flowchart TB
  subgraph UZ["User zone"]
    human["User / operator"]
  end
  subgraph CP["TA control plane: user privilege, outside the sandbox"]
    cli["ta CLI"]
    dmn["ta-daemon API"]
    gw["MCP gateway"]
    brk["Credential broker"]
    prx["Egress proxy"]
  end
  subgraph SBX["OS sandbox"]
    agent["Agent process"]
    brg["ta mcp-bridge"]
    ver["Verification command"]
  end
  subgraph PD["Project data"]
    stg["Staging copy"]
    real["Real project tree"]
    pta[".ta/ in project: policy, goals, audit log, ledgers"]
  end
  subgraph UD["Per-user state"]
    sroot["State root: keys, tokens, checkpoints, egress audit"]
    udir["User dir: human credential, custody"]
    kc["OS keychain"]
    hp["HOME protected stores: ssh, cloud, browser, history"]
  end
  subgraph NET["Network and external"]
    allow["Model API and allowlisted hosts"]
    other["Any other host"]
    plug["Plugins and external services"]
    vcs["VCS remote"]
  end
  human -->|"A1 commands plus human credential"| cli
  human -->|"A2 token scopes, human gate"| dmn
  agent -->|"A3 write allowlist"| stg
  agent -.->|"A4 denied"| real
  agent -.->|"A5 denied"| pta
  agent -.->|"A6 denied"| sroot
  agent -.->|"A6 denied"| udir
  agent -.->|"A7 denied"| hp
  agent -.->|"A8 denied: exec of security"| kc
  agent -->|"A9 bearer token, 0600 socket"| brg
  brg --> gw
  gw -->|"A10 manifest grants, path safety"| stg
  gw -->|"A11 audit chain, redaction, budget lock, constitution log"| pta
  gw -->|"A12 verify scoped grant"| brk
  brk -->|"A13 root key custody"| sroot
  agent -->|"A14 only the proxy port"| prx
  prx -->|"A15 allowlist, resolve once, audit"| allow
  agent -.->|"A16 denied: no direct network"| other
  gw -->|"A17 test and lint, timeout, no network"| ver
  ver -->|"write allowlist"| stg
  cli -->|"A18 build draft, infra dirs excluded"| stg
  cli -->|"A19 apply gate: approval, secret scan, conflict check, target guard"| real
  cli -->|"A20 signed checkpoints"| sroot
  cli -->|"A21 keychain or 0600 files"| udir
  cli -.->|"A21"| kc
  cli -->|"A22 JSON stdio, handshake, per-call env"| plug
  dmn -->|"A22"| plug
  gw -->|"A22 secret resolved server side"| plug
  cli -->|"A23 adapter, release routing, human only cut"| vcs
```

Legend: nodes are zones from §6.1; solid arrows are permitted paths and dotted arrows are paths the sandbox denies by design. The id on each edge is explained here.

| Id | Access path | Protection applied | Enforced in |
|---|---|---|---|
| A1 | Human → CLI | `ta login` mints the human credential (`tahc_…`; secret in keychain or a 0600 file, SHA-256 digest beside it so the daemon verifies without the keychain). Release-set `start`/`cut` refuse agent contexts. | `ta-credentials/src/human.rs`; `ta-goal/src/release_set.rs` (`human_auth::require_human_for`) |
| A2 | Human/Studio → daemon API | Token scopes Read/Relay/Write/Admin (digests, constant-time compare); mutating routes classified and gated by default (loopback bypass ignored there unless `local_bypass_mutating`); Host-header allowlist; non-loopback bind refused without tokens | `ta-daemon/src/api/auth.rs`, `human_gate.rs`, `config.rs::validate_auth_posture`; `ta-credentials/src/daemon_tokens.rs` |
| A3 | Agent → staging | Seatbelt/bwrap/Landlock/AppContainer write allowlist = staging + `allow_write` + per-goal agent home | `ta-runtime/src/seatbelt.rs::generate`, `linux_bwrap.rs::bwrap_args`, `linux_confine.rs`, `sandbox_windows.rs`; profile from `sandbox_launch.rs::SandboxProfile::compile` |
| A4 | Agent → real project tree | Not in the write allowlist (writes denied); `<project>/.git` and `<project>/.ta` read+write denied; chat sessions read the real tree only through the read policy (A10) | `sandbox_launch.rs::protected_paths`; Seatbelt `deny default` writes |
| A5 | Agent → project `.ta/` | Denied inside the sandbox (`FsDenyTaTree`); staging never contains the real `.ta/` | `sandbox_launch.rs::protected_paths`; `ta-workspace/src/overlay.rs` (`is_infrastructure_component`) |
| A6 | Agent → state root / user dir | State dir denied; only `agent-homes/<goal-id>/` is writable; human-credential dir always protected | `protected_paths`; test `the_human_credential_directory_is_always_a_protected_path` |
| A7 | Agent → HOME credential stores | `HOME_PROTECTED` deny list (ssh, gnupg, aws, azure, gcloud, gh, docker, kube, netrc/npmrc/pypirc, cargo credentials, keyrings, password stores, browser profiles, mail, shell history, TA human dir); `HOME`/`TMPDIR` repointed at a private agent home; env scrubbed (`SSH_AUTH_SOCK`, `GITHUB_TOKEN`, `AWS_*`, every `TA_*` except an allowlist removed) | `ta-policy/src/read_policy.rs::HOME_PROTECTED`; `sandbox_launch.rs::scrub_env`, `is_denied_env` |
| A8 | Agent → keychain | Exec of `/usr/bin/security` and `ta-daemon` denied; Apple-event, launch-services and mach lookups are an allowlist | `seatbelt.rs` (`DENIED_EXEC_LITERALS`, `ALLOWED_MACH_SERVICES`) |
| A9 | Agent → gateway | Long random per-goal token (two concatenated UUIDs) in the environment only (never in a file); handshake `Bearer <token>`; socket in a 0700 dir with mode 0600 (Windows: named pipe with DACL for launching user + container SID, first-instance flag, nonce in name) | `apps/ta-cli/src/commands/mediation.rs` (`parse_handshake`, constant-time compare) |
| A10 | Gateway → staging | `PolicyEngine::evaluate` order: path traversal, secrets backstop (`.env`, keys, credential files, not overridable by any grant), manifest/expiry, commit verbs require approval, grant glob match, else deny. Paths must be workspace-relative (`validate_relative_path`); writes go through `resolve_for_write` (deepest-existing-ancestor canonicalisation, symlink and infra-dir refusal, case/8.3/NTFS-stream folding). Chat sessions: `ReadPolicy` (hard deny → deny list → allow list, canonicalised) plus biscuit grant; no write tool is routable. | `ta-policy/src/engine.rs`, `read_policy.rs`, `chat_manifest.rs`; `ta-mcp-gateway/src/server.rs::check_policy`, `tools/fs.rs`; `ta-workspace/src/path_safety.rs` |
| A11 | Gateway → `.ta/` logs | Hash-chained audit log, secret redaction of recorded artifacts, business-budget reservation under an exclusive file lock, constitution decision log; `ta_goal_start` refused when the gateway is flagged as staging (`TA_IS_STAGING`); goal origin stamped once and immutable | `ta-audit`; `ta-mcp-gateway/src/secret_redact.rs`; `ta-policy/src/business_budget.rs`; `tools/goal.rs`; `ta-goal/src/origin.rs` |
| A12 | Gateway → broker | Session grant is a biscuit token verified offline (signature, expiry, revocation list, scope); `attenuate` can only narrow | `ta-credential-broker/src/broker.rs` |
| A13 | Broker → root key | Root key in the state root (keychain or 0600 file); legacy in-project copy read only in `default` posture | `ta-credentials/src/state.rs`; `broker.rs::open_for_project` |
| A14 | Agent → network | Sandbox permits only the proxy's loopback port (macOS), a relay socket into a netns with no route (bwrap), a TCP-port rule (Landlock ABI ≥ 4) or a SID-locked pipe (AppContainer) | `seatbelt.rs`, `linux_bwrap.rs`, `linux_relay.rs`, `windows_relay.rs` |
| A15 | Proxy → internet | CONNECT only; exact host or `*.suffix` allowlist (default port 443); name resolved once and every address vetted (loopback, link-local, multicast, private ranges refused unless that IP literal is allowlisted); connection and timeout limits; JSON audit per connect/deny; proxy refuses to start if its audit file is unwritable | `ta-runtime/src/egress_proxy.rs` |
| A16 | Agent → arbitrary host | Loopback denied; no direct route | as A14 |
| A17 | Auto-approve verification | Test/lint commands run in the OS sandbox: write only staging + scratch home, real project/state/`HOME_PROTECTED` denied, env allowlist then scrub, process group and every tracked descendant killed at timeout, ceiling and completion (a command that exits 0 leaving a process behind fails), no network beyond the `verify_allow_hosts` egress allowlist (`*` rejected); no sandbox ⇒ run nothing and decline auto-approve unless `verify_unsandboxed` | `ta-runtime/src/verify_sandbox.rs`, `verify_procs.rs`; `ta-mcp-gateway/src/tools/draft.rs::run_verification` |
| A18 | CLI → staging (draft build) | Infra dirs and VCS dirs excluded from diff; TA header stripped from `CLAUDE.md`; context-channel writes use `contained_join` (no `..`, absolute or symlinked components) | `draft.rs::build_package`; `ta-runtime/src/channels/guard.rs` |
| A19 | CLI → real tree (apply) | Approval gate (human or policy), cos/chat-origin drafts never auto-approved, `refuse_infrastructure_artifacts`, secret scan, 3-way merge of shared files, conflict detection, `guard_apply_targets` re-resolves every destination (symlinks) before the first write, apply lock + journal | `draft.rs::apply_package`; `ta-workspace/src/overlay.rs` |
| A20 | CLI/gateway → audit checkpoints | Every 10 ledger entries an HMAC-signed checkpoint (chained signatures; truncation and in-place rewrite are detected); optional Ed25519 attestation of every event | `ta-audit/src/checkpoint.rs`, `attestation.rs` |
| A21 | TA → secrets at rest | Vault is an age-encrypted file; identity in the keychain or a 0600 file; atomic save (tmp + `sync_all` + rename); existing ciphertext with no key fails and never mints a replacement | `ta-credentials/src/file_vault.rs`, `custody.rs`, `encryption.rs` |
| A22 | TA → plugins | JSON over stdio, one process per call (VCS) or long-lived session (runtime); mandatory handshake with protocol version; broker-resolved secret attached to one subprocess call as extra env, never in the JSON; plugin timeouts bounded for call-per-process plugins | `ta-plugin/src/transport.rs`, `envelope.rs`; `ta-actions/src/plugin_action.rs` |
| A23 | CLI → VCS remote | `SourceAdapter` flow with saved/restored state; routing: hotfix (with reason) → open release branch → configured target; non-git adapter with an open release is refused; protected-target guard `verify_not_on_protected_target` after `prepare()` at apply time (`enforce_section15` only logs) | `ta-submit/src/registry.rs`, `routing.rs`, `adapter.rs` |

### 6.3 OS sandbox matrix

The provider is auto-detected per platform (`SandboxPolicy::detect_provider`, `ta-runtime/src/sandbox.rs`; enum `SandboxProvider`). Each provider reports the capabilities it really enforces (`provider_capabilities`, `sandbox_launch.rs`), and `decide()` compares them with what the role requires. Nothing is inferred from a provider merely existing. The `provider` key under `[sandbox]` in `workflow.toml` is parsed but not consulted.

| | macOS | Linux (full) | Linux (Landlock-only) | Windows (AppContainer) | Windows (Job Object only) |
|---|---|---|---|---|---|
| **Mechanism** | `sandbox-exec` Seatbelt profile (`seatbelt.rs`) | bubblewrap namespaces + Landlock + seccomp, applied by the `ta-sandbox-exec` helper (`linux_bwrap.rs`, `linux_confine.rs`, `linux_probe.rs`) | Landlock + seccomp via the same helper, no namespaces | AppContainer with per-goal SID and ACL grants (`sandbox_windows.rs`, `windows_policy.rs`) | Job Object limits (`windows_policy.rs::JobLimits`) |
| **FS write** | Default-deny; staging, `allow_write`, agent home only | Empty tmpfs root; read-only system + allow list; staging and agent home read-write | Landlock access mask (ABI-derived) | ACL grants: staging writable, rest of machine not | None |
| **FS read** | Allow-all with targeted denies (`HOME_PROTECTED`, `.ta`, `.git`, state dir); opt-in read confinement used by chat sessions | Only mounted paths are visible | Landlock allow list; denied paths **inside** an allowed workspace remain reachable | Container sees only granted paths (read+execute for toolchains) | None |
| **TA state / credential stores** | Denied by profile | Covered by tmpfs, files by `/dev/null` | Carved out of allowed trees where possible | Not granted | Not confined |
| **Network** | Loopback denied, then only the egress-proxy port and mediation socket re-allowed; `"*"` grant opens network but keeps loopback denied | `--unshare-net` unless `"*"`; traffic reaches the proxy through an in-namespace TCP-to-unix relay | No netns; TCP connect limited to the proxy port only at Landlock ABI ≥ 4 | No `internetClient` capability when the proxy is used; no loopback exemption; SID-locked named pipe relay | None |
| **Process isolation** | `signal` and `process-info` to other processes denied | pid/ipc/uts/cgroup namespaces; `--cap-drop ALL`; seccomp deny list (ptrace, `process_vm_*`, `pidfd_getfd`, bpf, keyctl, io_uring, mount family, module loading, new user namespaces, `TIOCSTI`); wrong-arch/x32 syscalls kill | seccomp deny list; no pid namespace, no private `/tmp` or `/proc` | Container isolation | Process-count and memory caps by role, UI restrictions, kill-on-close, no breakaway |
| **Daemon/gateway socket** | Only the mediation socket reachable | Only the bound-in socket dir | Pathname unix sockets not controlled by Landlock | Pipe DACL (launching user + container SID) | n/a |
| **Reported capabilities** | `FsDenyTaTree`, `FsWriteConfined`, `NetLoopbackBlocked`, plus `NetEgressAllowlist` with the proxy and no `"*"` grant | `FsDenyTaTree`, `FsWriteConfined`, `ProcNoPtraceOut`, `ProcNoUnsandboxedSpawn`; without a `"*"` grant also `NetLoopbackBlocked`, `IpcNoDaemonSocket` and (with the proxy) `NetEgressAllowlist` | FS and `ProcNoPtraceOut`; network capabilities only at ABI ≥ 4 | All of the first six plus `NetEgressAllowlist` with the proxy | Empty set |
| **Verification sandbox (§6.7)** | Supported (Seatbelt) | Supported (needs `ta-sandbox-exec`) | Supported via the helper | Supported when the container can be set up (`sandbox_windows.rs::VerifyContainer`, `verify_sandbox.rs`); otherwise auto-approve verification declines unless `verify_unsandboxed`. **Not yet run on a real Windows host**: `tests/windows_conformance.rs` (`verify_*`) must pass there first | Unavailable: auto-approve verification declines unless `verify_unsandboxed` (a Job Object cannot confine files or the network) |
| **Conformance tests** | `ta-runtime/tests/seatbelt_conformance.rs` | `tests/linux_conformance.rs` | `landlock_only_limits_tcp_to_the_proxy_port_when_the_kernel_can` | `tests/windows_conformance.rs` | `job_object_only_enforces_no_filesystem_capability` |

**What the matrix means in practice.** The launch decision (`sandbox_launch.rs::decide`) maps posture × role × missing capability to one of `Enforced`, `Degraded`, `Unsandboxed`, `Refused`; it is never silent (banner, `sandbox_decision` event, and a "built without sandbox capability X" label on the draft). Postures are `Open < Balanced < Strict`. `Strict` refuses when a required capability is missing; `Balanced` refuses for untrusted-origin roles (chat, reviewer) and otherwise degrades loudly; `Open` degrades. Required capabilities: chat/reviewer `FsDenyTaTree`, `FsWriteConfined`, `NetLoopbackBlocked`, `EnvScrubbed`, `GatewayOutside`; worker the same without the loopback requirement; plugin `FsDenyTaTree`, `FsWriteConfined`, `EnvScrubbed`. Posture floor comes from the owner's trusted policy (`<state root>/projects/<id>/sandbox/policy.toml`, outside the project and every staging copy); project config (`[sandbox]`, `[security] level`) can only tighten it. Chat and team-role launches are sandboxed by default. If a Linux provider cannot apply its policy, the spawn is replaced by a command that exits 126 rather than running the agent unwrapped (`sandbox.rs::try_apply_linux`). The `ta-sandbox` crate is an application-level command allowlist, not an OS sandbox. Operator documentation: `docs/USAGE.md` ("Sandbox" and platform sections); `ta sandbox explain`/`test` show the effective profile.

### 6.4 Secrets and credential flow

```mermaid
flowchart LR
  subgraph STORE["Where each secret lives"]
    vault["Vendor credentials: .ta/credentials.json, age ciphertext"]
    vkey["Vault age identity: keychain, else state root secrets/vault-key 0600"]
    rkey["Broker root key: state root secrets/broker-root-key"]
    akey["Audit key: state root secrets/audit-key"]
    atkey["Attestation Ed25519 key: keys dir, default .ta/keys"]
    hcred["Human credential: keychain or user dir file, plus SHA-256 digest"]
    dtok["Daemon and approval tokens: state root, digests only"]
    login["Agent vendor login: keychain service trusted-autonomy-agent-login"]
    mkeys["Model API keys: launcher environment"]
  end
  subgraph TA["TA processes outside the sandbox"]
    cli["ta run"]
    gw["MCP gateway"]
    brk["Broker"]
    dmn["ta-daemon"]
  end
  subgraph BOX["Sandbox"]
    agent["Agent"]
    shim["git credential helper and gh shim"]
  end
  svc["External service or plugin"]
  vkey -->|decrypts| vault
  vault --> cli
  cli -->|"B1 mediated: mint biscuit grant"| brk
  rkey --> brk
  brk -->|"B2 TA_SESSION_TOKEN only, no secret"| agent
  cli -->|"B3 non-mediated and scope-matched: raw env"| agent
  mkeys -->|"B4 allowlisted env"| agent
  login -->|"B5 injected at launch"| agent
  agent -->|"B6 ta_external_action with token"| gw
  gw -->|"B7 verify, resolve secret server side"| brk
  gw -->|"B8 extra env for one call"| svc
  shim -->|"B9 credential handshake, per-goal token"| gw
  hcred -->|"B10 gated routes"| dmn
  dtok -->|"B11 scope check"| dmn
  akey -->|"B12 sign checkpoints"| cli
  atkey -->|"B13 sign events"| gw
```

Legend and handling rules:

| Id | Rule | Enforced in |
|---|---|---|
| B1/B2 | A connector declared `broker_mediated` in `.ta/connectors.toml` is **withheld** from the agent's environment: only `TA_SESSION_TOKEN_<name>` (a biscuit verifiable offline) is injected. If the registry file exists but cannot be parsed, every credential is treated as mediated (fail closed). | `ta-credentials/src/connector_registry.rs`; `ta-runtime/src/bare_process.rs::apply_credentials_to_env`; `run.rs::load_vault_credentials` |
| B3 | Credentials not declared mediated are injected as `NAME=value` only when their declared scopes intersect the goal's required scopes (empty scopes always inject). `ScopedCredential` has a hand-written `Debug` that redacts the value and is neither `Serialize` nor `Deserialize`. | `ta-runtime/src/credential.rs`, `bare_process.rs` |
| B4 | Model provider keys (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, …) are deliberately in the sandbox env allowlist so the agent can reach its model. Everything else is dropped: `GITHUB_TOKEN`, `GH_TOKEN`, `AWS_*`, `SSH_AUTH_SOCK`, `KUBECONFIG`, `DOCKER_HOST`, and every `TA_*` variable except `TA_GOAL_ID`, `TA_IS_STAGING`, `TA_MCP_ENDPOINT`, `TA_MCP_CONNECTION_TOKEN`, `TA_CREDENTIAL_ENDPOINT`. | `sandbox_launch.rs::scrub_env` |
| B5 | Stored vendor logins are injected by `agent_login::inject_stored_login` after the scrub. | `run.rs`, `agent_login` |
| B6–B8 | `ta_external_action` carries a session token, never a secret; the gateway verifies the grant, resolves the secret from the vault server-side, and hands it to the plugin as extra env for that one subprocess call. | `ta-mcp-gateway/src/tools/action.rs`; `ta-actions/src/plugin_action.rs`; test `broker_mediated_connector_never_returns_raw_secret_to_agent` |
| B9 | Inside a sandbox the git credential helper and the `gh` shim resolve hosts via the gateway's credential handshake (`Bearer <token> credential` + `host=<h>`), so the secret is looked up outside the box; unsandboxed they verify `TA_SESSION_TOKEN_<cred>` offline. | `ta-credential-broker/src/shim.rs`; `apps/ta-cli/src/commands/credential_helper.rs`, `src/bin/gh_shim.rs` |
| B10/B11 | Human credential and daemon/approval tokens are compared by digest; admin scope is not mintable from the CLI. | `ta-credentials/src/human.rs`, `daemon_tokens.rs` |
| B12/B13 | Audit checkpoints are signed with the audit key (state root or keychain); attestation, when enabled with `[audit] attestation = true`, signs each event with the Ed25519 key in the keys directory. | `ta-audit` |

Key custody and rotation are described in [`docs/security/KEY-CUSTODY.md`](../security/KEY-CUSTODY.md). Debug output of broker grants, shim resolutions and legacy daemon tokens is redacted. The `SessionToken`/`issue_token` vault primitive is used by the human-verify credential-scope-elevation path only; the broker is the general mechanism.

### 6.5 Policy stack

Controls apply in layers; later layers never relax earlier ones (project and per-agent configuration can only **tighten** the owner's floor).

| Layer | What it decides | Source of truth | Enforced in |
|---|---|---|---|
| **Sandbox profile** | What an agent process can touch | Owner policy in the state root; project `[sandbox]`/`[security] level` may only tighten | `ta-runtime/src/sandbox_launch.rs` (§6.3) |
| **Capability manifest** | Which `tool`/`verb`/URI an agent identity may use through the gateway (`fs://workspace/**` read/write_patch, connector verbs) | Compiled per goal by `PolicyCompiler::compile_with_id` from an `AlignmentProfile`; chat sessions get a read-only manifest under a derived identity `<agent>:chat:<session>` so a later goal cannot overwrite it | `ta-policy/src/capability.rs`, `engine.rs::PolicyEngine::evaluate`; gateway `server.rs::check_policy`, tools `fs.rs`, `unity.rs`, `unreal.rs`, `comfyui.rs` |
| **Secrets backstop** | Paths that no grant can open (`.env`, keys, credential dirs, home secret locations), checked case-insensitively before the manifest | Built-in `SECRET_PATH_PATTERNS` | `engine.rs` |
| **Read policy (chat)** | What a chat/cos session may read: hard deny (`HOME_PROTECTED`, `.ta`, `.git`) → deny list → allow list, canonicalised; symlinks leaving an allowed root refused; no write verb exists | `[chat.read]` in `workflow.toml` plus owner overlay, compiled at launch | `ta-policy/src/read_policy.rs`; gateway `tools/fs.rs::authorize_chat_path` |
| **Biscuit chat grant** | The compiled read policy travels as a signed token (scopes `fs:read:project:`, `fs:read:allow:`, `fs:read:deny:`, `tool:read:`), 8 h validity; the gateway rebuilds the policy from the token alone and checks signature, expiry, revocation and that the token's agent id matches the session | Minted by `ta run` chat launch via the broker | `ta-policy/src/chat_manifest.rs`; `ta-mcp-gateway/src/chat_launch.rs` (`mint_chat_read_grant`, `verify_chat_read_grant`); `server.rs::lock_to_chat_session` |
| **Goal origin** | Drafts from `cos` and `chat` origins are never auto-approved, whatever any rule or flag says; `project-manager` is auto-approvable only when a constitution rule lists the origin; origin is stamped once and immutable; `origin_class` is accounting only | `ta_goal::origin` (`NO_AUTO_APPROVE_ORIGINS`, `origin_blocks_auto_approve`) | `auto_approve.rs`, `constitution_v2.rs`, `constitution_gate.rs`, `ta-workflow/src/graph/engine.rs`, `ta-session/src/workflow_session.rs`, `draft.rs::auto_approve_refusal_for_draft` |
| **Auto-approve conditions** | See §6.7 | `.ta/policy.yaml` → `defaults.auto_approve.drafts.conditions`, per-agent `agents.<id>.auto_approve` (tighten-only merge) | `ta-policy/src/auto_approve.rs`, `document.rs` |
| **Constitution v2 rules** | Rule-based approve/review/block for drafts and pending external actions, `Shadow` or `Enforce` mode; the org file cannot be loosened by the project, a project cannot promote an org shadow rule to enforce; a load error or an uncovered pending action means human review | `.ta/constitution-org.toml`, `.ta/constitution.toml` | `ta-policy/src/constitution_v2.rs`; `ta-mcp-gateway/src/constitution_gate.rs` (`run_gate`, `record_gate`) |
| **Per-goal access constitution** | Declared access vs. observed artifacts; `Warning` or `Error` (aborts the draft build) | `.ta/constitutions/goal-<id>.yaml` (`ta goal constitution`) | `ta-policy/src/constitution.rs`; `draft.rs` build |
| **Supervisor review** | Agent-written review of the draft against the project constitution (`docs/TA-CONSTITUTION.md` or `.ta/constitution.*`) and the plan phase | Supervisor verdict `Pass`/`Warn`/`Block` | `ta-changeset/src/supervisor_review.rs`, attached to the draft before review |
| **Security profile** | Per-goal posture: sandbox enabled, approval required (locked on for `High`), audit mode, constitution block mode, secret-scan mode, forbidden tool patterns | `[security] level` (`Low`/`Mid`/`High`) with overrides | `ta-goal/src/security.rs` |
| **Token/USD ceilings and business budgets** | See §6.6 | | |
| **Human review** | `ta draft view/approve/deny`; per-artifact deny; apply implies approval only when `[draft] approval_required = false` and the decision gate says `Commit` | `workflow.toml` `[draft]` | `draft.rs` |

Policy documents are read from `.ta/policy.yaml` (`ta-policy/src/document.rs`). An unparsable document is treated as "no policy", which means human review.

### 6.6 Budgets

Two unrelated mechanisms share the word "budget":

| | Per-goal token/USD ceiling | Business-metric budget |
|---|---|---|
| **Purpose** | Cap an agent's LLM spend on one goal | Cap a real-world quantity an external action consumes (money, messages, trades) per ledger |
| **Set by** | `ta run --max-tokens N --max-usd X`, default `[budget] max_tokens`/`max_usd` in `workflow.toml` (CLI wins) | Guardrails (`total`, `per_action_max_pct`, soft threshold) and an action amount passed with the action; the daemon's team session tells the agent which ledger to use |
| **Mechanism** | `ta_goal::spend::BudgetLimits::check` after each stream-json line; stops the agent **between turns**; `--max-usd` needs a price (`.ta/pricing.toml` over the built-in table) | `reserve → commit(actual) / release` against an append-only JSONL ledger: `reserve` does the check and appends a `reserve` entry atomically under an exclusive advisory file lock (`File::lock`, shared lock for readers); a dropped reservation is not released (a crash errs toward refusing spend) |
| **Outcome** | Abort recorded in `GoalRun.budget_abort`; draft marked incomplete | Hard limit ⇒ action blocked (gateway fails closed on ledger errors); soft limit ⇒ forced escalation; non-finite or negative amounts hard-rejected; ledger path must be a relative path without `..` |
| **Code** | `ta-goal/src/spend.rs`; `apps/ta-cli/src/commands/spend.rs::resolve_limits`; `run.rs::pump_agent_output` (headless launches; interactive launches print a warning that the ceiling will not stop the agent) | `ta-policy/src/business_budget.rs`; gateway `tools/action.rs::dispatch_auto_action_with_pipeline`, `tools/human_verify.rs`, `budget_source.rs` (server-side budget and ledger resolution) |
| **Tests** | `token_ceiling_counts_every_token_kind`, `usd_ceiling_needs_a_price`, `token_ceiling_stops_the_agent_between_turns_and_records_the_abort` | `concurrent_reservations_that_fit_the_budget_once_admit_exactly_one`, `negative_or_non_finite_amount_is_hard_rejected`, `an_unreadable_ledger_is_an_error_not_an_empty_budget` |

### 6.7 Auto-approve decision flow

```mermaid
flowchart TD
  start["Agent calls ta_draft submit"]
  shadow{"Shadow goal?"}
  rev{"require_review set?"}
  gate{"Constitution v2 rules active?"}
  gdec["Rule decision: approve, review or block. Load error, uncovered pending action or ledger error means review"]
  origin{"Origin is cos or chat?"}
  enabled{"auto_approve enabled?"}
  level{"Agent security level below supervised?"}
  files{"max_files respected?"}
  lines{"max_lines_changed respected?"}
  paths{"blocked_paths hit or outside allowed_paths?"}
  phase{"allowed_phases satisfied?"}
  plan["Build verification plan from agent-merged conditions"]
  sbx{"OS sandbox available? (macOS, Linux, Windows AppContainer; not the Job Object alone)"}
  optout{"verify_unsandboxed set?"}
  run["Run test_command then lint_command in sandbox: no lock held, timeout, no network beyond verify_allow_hosts, background processes killed"]
  ok{"Commands pass?"}
  approve["Approved: PrApproved by policy:auto, audit entry, optional auto-apply"]
  human["Human review channel with blockers listed"]
  start --> shadow
  shadow -->|yes| stop["No transition, no dispatch"]
  shadow -->|no| rev
  rev -->|yes| human
  rev -->|no| gate
  gate -->|yes| gdec
  gate -->|no| origin
  gdec -->|approve| plan
  gdec -->|review or block| human
  origin -->|yes| human
  origin -->|no| enabled
  enabled -->|no| human
  enabled -->|yes| level
  level -->|no| human
  level -->|yes| files
  files -->|no| human
  files -->|yes| lines
  lines -->|no| human
  lines -->|yes| paths
  paths -->|yes| human
  paths -->|no| phase
  phase -->|no| human
  phase -->|yes| plan
  plan --> sbx
  sbx -->|yes| run
  sbx -->|no| optout
  optout -->|no| human
  optout -->|yes| run
  run --> ok
  ok -->|yes| approve
  ok -->|"fail, timeout"| human
```

Legend: diamonds are checks that must pass; every failed check ends in human review, never in approval. The origin refusal is also applied inside the rule gate (`constitution_v2.rs`, evaluated before any rule is read) and on the CLI path. Conditions are `AutoApproveConditions` (`ta-policy/src/document.rs`): `max_files`, `max_lines_changed` (measured against the staged diff, `draft.rs::measure_lines_changed`), `allowed_paths`/`blocked_paths` (`AccessFilter`: deny beats allow, patterns case-insensitive for deny/block, an invalid deny pattern denies), `allowed_phases` (a missing phase with a list set means deny), `test_command`/`lint_command`, `verification_timeout_secs` (default 300), `verify_allow_hosts` (default empty = no network; entries use the agent egress grammar, a bare `*` is rejected at parse time; a per-agent block can only narrow it, `document.rs::narrow_verify_hosts`), `verify_unsandboxed` (`false`; a per-agent block can never enable it, and `verification_timeout_secs` takes the smaller value). Per-agent overrides merge tighten-only (`auto_approve.rs::effective_draft_config`). Code: `ta-mcp-gateway/src/tools/draft.rs::handle_draft_submit` → `constitution_gate_for_submit` → `ta_policy::should_auto_approve_draft` → `run_verification`.

**Verification sandbox.** `verify_sandbox.rs::run_sandboxed` confines `test_command`/`lint_command` with the host's provider. On macOS and Linux it wraps `/bin/sh -c` in the agent policy (`SandboxPolicy`). On Windows it runs `cmd.exe /D /S /C "<command>"` (one line; a command with a line break is refused) inside an AppContainer created per run (`sandbox_windows.rs::VerifyContainer`, name `ta-verify-<goal>-<nonce>`) under a Job Object, through the same `CreateProcessW` path as an agent launch. The container gets read-write grants on staging and a private scratch home (HOME, TEMP, TMP, APPDATA inside it), read-only grants on the Rust toolchain (`CARGO_HOME\{bin,registry,git}`, `RUSTUP_HOME`) and per-user tool directories (`windows_policy.rs::plan_verify_container`, which refuses any grant that is or contains the project root, the state directory or a credential store), and never a network capability. The environment block is exactly the scrubbed environment; only the stdout/stderr file and the NUL stdin handle are inherited. Grants are recorded in the ACL ledger before they are applied and revoked by a drop guard on every path; the Job Object kills the whole tree on idle timeout, the ceiling and completion (no descendant tracker runs there). The idle and ceiling logic, the progress sampling and `VerifyOutcome` are the same code as on Unix. Any setup failure is `Unavailable` and the command does not run. Status: type-checked and linted for `x86_64-pc-windows-msvc` and unit-tested for its platform-neutral parts (command line, grant plan, environment, path rules); the container behaviour itself is unverified until the Windows conformance tests have run on a Windows host.

**Verification network.** The default is no network. A non-empty `verify_allow_hosts` starts the same per-goal CONNECT proxy as an agent launch (`egress_proxy.rs`, audit file `<state>/sandbox/egress/verify-<goal>-<run>.jsonl`) and the policy lets the sandbox reach only that proxy (Seatbelt: its loopback port; bubblewrap: a Unix socket relayed into the network namespace; Landlock-only: that one port). The proxy tunnels listed hosts and refuses and logs everything else; the refused `host:port` list is appended to the output of a failed run. On Windows the AppContainer cannot be limited to the proxy, so a non-empty list returns `VerifyOutcome::NetworkUnavailable` and nothing runs. The Rust vendor prefetch runs outside the sandbox and is not governed by this list.

**Processes left behind.** `verify_procs.rs::Tracker` records every descendant of the command (pid + start time) by ancestry, by a per-run `TA_VERIFY_RUN` environment marker, and, for an orphan re-parented to init, by the command's working directory (macOS hides the environment of platform binaries). When the run ends for any reason it kills them and the process group and sweeps again; a command that exits 0 with processes still running, or with one that could not be stopped, is `VerifyOutcome::BackgroundProcesses`. Under bubblewrap `--unshare-pid` and `--die-with-parent` end every process with the command; the tracker is the only mechanism under the Landlock-only fallback and on macOS.

The CLI path (`ta draft apply` on a `PendingReview` draft) applies the origin refusal first (`auto_approve_refusal_for_draft`), then `[draft] approval_required` and `ta_decision::decide(...)` with thresholds from `[draft.auto_approval]` over the supervisor verdict and risk; an elevated risk or a non-`Commit` verdict still needs a human.

### 6.8 Apply-time checks

At `ta draft apply` (`draft.rs::apply_package`), before any write to the real tree: `refuse_infrastructure_artifacts` (every `fs://workspace/` artifact through `path_safety::check_relative_path`), the approval gate, `scan_for_secrets_classified` over the staged artifact text (`ta-changeset/src/secret_scan.rs`: known-service prefixes, PEM blocks, Shannon-entropy scoring, `.ta-secret-ignore`; hits classified `RealCredential`/`Ambiguous`/`DocExample`; `RealCredential` blocks according to `secret_scan_mode` from the security profile), conflict detection against the source snapshot taken at goal start, and `guard_apply_targets`. A second scan of the committed diff runs after the adapter commit. Audit-artifact text is redacted by `ta-mcp-gateway/src/secret_redact.rs` (key-name and token-prefix based).

## 7. Audit, Checkpoints and Attestation

| Mechanism | What it records / protects | Where |
|---|---|---|
| **Event log** (`audit.jsonl`) | Append-only JSON-lines `AuditEvent`s with content hashes of artifacts | `ta-audit/src/log.rs`, `event.rs`, `hasher.rs` |
| **Goal audit ledger** (`goal-audit.jsonl`) | One `AuditEntry` per goal outcome, each carrying the previous entry's hash (`GoalAuditLedger::append`), verified by `verify_chain`; optional per-entry HMAC when the project has an audit key (`chain.rs::verify_hmac_chain`) | `ta-audit/src/ledger.rs`, `chain.rs` |
| **Signed checkpoints** | Every `CHECKPOINT_EVERY` (10) appended entries, the entry count and head hash are signed with the audit key and appended to a file in the **per-user state dir**, outside the project tree. Signatures chain, so deleting or reordering a checkpoint is detected; `ta audit ledger gc` records an epoch-start checkpoint for a legitimate rewrite | `ta-audit/src/checkpoint.rs`; tests `truncation_is_detected`, `rewrite_in_place_is_detected_even_with_the_same_length`, `forged_or_removed_checkpoints_are_detected`, `an_epoch_start_checkpoint_accepts_a_legitimate_rewrite` |
| **Attestation** | With `[audit] attestation = true` (default off) each event is signed with an Ed25519 key (`AttestationBackend`, default key directory `.ta/keys/`) so third parties can verify events without the HMAC key | `ta-audit/src/attestation.rs` (`generate_creates_key_files`, `tampered_payload_fails_verification`, `private_key_file_is_owner_only`) |
| **Sandbox decision record** | Every launch records the profile hash and the decision (enforced/degraded/unsandboxed/refused) | `ta-runtime/src/sandbox_launch.rs`; `ta sandbox explain <goal>` |
| **Egress denials** | Blocked CONNECTs are audited with host and reason | `ta-runtime/src/egress_proxy.rs` |
| **Secret redaction** | Transcripts, audit artifacts and chat history are redacted before storage | `ta-mcp-gateway/src/secret_redact.rs`; `run.rs` transcript recorder |
| **Verification** | `ta audit verify`, `ta audit ledger verify`, `ta doctor` run chain and checkpoint verification and report failures | `apps/ta-cli/src/commands/audit.rs`; gateway `verify_audit.rs` |

The ledger path is `.ta/goal-audit.jsonl`; the audit key and checkpoint file live under the state root (§5.4), so a process confined to the project tree can rewrite the ledger but cannot re-sign the checkpoints.

## 8. Plugin Protocol

Every plugin category (VCS, messaging, social, agent-runtime, tool, db-proxy, release, channel) shares one transport, implemented in `ta-plugin`.

| Aspect | Behaviour | Code |
|---|---|---|
| Discovery | `.ta/plugins/<kind>/<name>/plugin.toml` (project-local) then `<config dir>/ta/plugins/<kind>/<name>/` (user-global; `$XDG_CONFIG_HOME` or `$HOME/.config`) | `ta-plugin/src/discovery.rs` |
| Manifest | `name`, `version`, `kind`, `command`, `args`, `capabilities`, `timeout_secs`, `protocol_version`, `min_daemon_version`, `[staging_env]`; validated against the expected kind | `ta-plugin/src/manifest.rs` |
| Transport | One child process per call; one JSON line on stdin, one JSON line on stdout; a watchdog thread kills the child after the timeout; startup retried on transient spawn errors | `ta-plugin/src/transport.rs` (`call_raw_with_env`, `wait_with_timeout`; test `call_raw_kills_on_timeout`) |
| Envelope | `{"method", "params"}` request, `{"ok", "result", "error"}` response; `handshake` exchanges `ta_version`, `protocol_version`, plugin version and capabilities. The VCS, messaging and social wire types keep their own shapes over the same transport | `ta-plugin/src/envelope.rs`; `ta-submit/src/vcs_plugin_protocol.rs`, `messaging_plugin_protocol.rs`, `social_plugin_protocol.rs` |
| Methods (VCS) | `handshake`, `detect`, `prepare`, `commit`, `push`, `open_review`, `sync_upstream`, `check_review`, `merge_review`, `exclude_patterns`, `protected_targets`, … gated by declared `capabilities` | `ta-submit/src/external_vcs_adapter.rs` |
| Credentials | A plugin gets only the extra environment its call needs; for `ta_external_action` the gateway resolves the vault secret per call (§6.4). Plugin processes are a sandbox role class (`RoleClass::Plugin`) with a required-capability set | `ta-actions/src/plugin_action.rs`; `ta-runtime/src/sandbox_launch.rs` |
| Agent-runtime plugins | Launch adapters implement `RuntimeAdapter`; built-ins are `bare_process` and the framework adapters | `ta-runtime/src/adapter.rs`, `plugin.rs`, `framework.rs` |
| DB proxy plugins | Out-of-process proxies mediate database access; the overlay sits in `ta-db-overlay`/`ta-db-proxy` | `crates/ta-db-proxy`, `plugins/ta-db-proxy-*` |

Plugins in `plugins/` that are workspace members: only those listed in the root `Cargo.toml`; others (`ta-channel-*`, messaging, social, `ta-community-hub`, `ta-db-proxy-*`, `ta-memory-supermemory`, `ta-submit-*`) are excluded from the workspace and build as separate packages.

## 9. VCS and Submit Adapters

`ta-submit` selects an adapter in `registry.rs` (`select_adapter`): explicit `[submit] adapter` first, otherwise auto-detection (`vcs_detect.rs`: git, then svn, then perforce, then none). For svn and perforce a discovered external plugin is preferred and the built-in adapter is the fallback. The `SourceAdapter` trait (`adapter.rs`) covers `prepare`, `commit`, `push`, `open_review`, `sync_upstream`, `check_review`, `merge_review`, `exclude_patterns`, `protected_submit_targets` and `verify_not_on_protected_target`.

| Adapter | Module | Notes |
|---|---|---|
| Git | `git.rs` | Branch per goal, PR through the `gh` CLI; routing target resolved by `routing.rs`; with an open release set, commits land on the release branch and the push is deferred |
| SVN | `svn.rs`, plugin `ta-submit-svn` | Built-in fallback |
| Perforce | `perforce.rs`, plugins `ta-submit-perforce`, `vcs-perforce` | Shelved changelists |
| None | `none.rs` | Copies files, no VCS |
| External | `external_vcs_adapter.rs` | JSON-over-stdio plugin; handshake checks protocol version |

External commands run through `bounded_cmd.rs` (time-bounded). The protected-target guard `verify_not_on_protected_target` runs after `prepare()` at apply time. A plugin that does not declare the `protected_targets` capability is logged as such (`registry.rs::enforce_section15_plugin`).

## 10. Starting a Security Review

Work through the boundaries in this order: each step says what to open first, which invariant must hold, and which tests pin it. Run a test with `./dev cargo test -p <crate> <name>`.

| # | Boundary | Open first | Invariants | Pinning tests |
|---|---|---|---|---|
| 1 | **Agent launch: sandbox decision and profile** | `ta-runtime/src/sandbox_launch.rs` (`decide`, `provider_capabilities`, `scrub_env`), `sandbox.rs` (`SandboxPolicy::apply`, `try_apply_linux`) | An agent never runs with more access than the profile; a missing capability refuses or degrades loudly, never silently; the owner policy lives outside the project; a Linux wrapper that cannot be built does not fall back to running unwrapped | `scrub_drops_secrets_and_control_plane_variables`, `landlock_only_limits_tcp_to_the_proxy_port_when_the_kernel_can`, `job_object_only_enforces_no_filesystem_capability`, `missing_landlock_is_reported_never_silent` |
| 2 | **OS confinement conformance** | `ta-runtime/tests/seatbelt_conformance.rs`, `linux_conformance.rs`, `windows_conformance.rs`; `seatbelt.rs`, `linux_bwrap.rs`, `linux_confine.rs`, `windows_policy.rs` | Credentials and TA state unreadable; writes only in staging and the agent home; network only to the proxy and mediation socket; other processes not signalable | `credential_and_ta_state_reads_and_writes_are_denied`, `writes_are_confined_to_staging_and_the_agent_home`, `network_reaches_only_the_proxy_and_the_mediation_socket`, `star_network_grant_still_cannot_reach_loopback`, `seccomp_denies_the_named_syscalls`, `bwrap_cannot_reach_host_loopback_but_reaches_the_proxy_through_the_relay`, `staging_is_writable_and_the_rest_of_the_machine_is_not` |
| 3 | **Egress proxy** | `ta-runtime/src/egress_proxy.rs` | Host allowlist with exact port rules; wildcards match subdomains only; names resolving to loopback or private ranges are blocked unless the literal IP is listed; every denial audited; bounded connections and header sizes | `unlisted_host_is_denied_403_and_audited`, `allowlisted_name_resolving_to_loopback_is_blocked`, `wildcard_matches_subdomains_not_the_apex_or_lookalikes`, `connection_limit_returns_503` |
| 4 | **Path safety and staging** | `ta-workspace/src/path_safety.rs` (`check_relative_path`, `resolve_for_write`), `overlay.rs` (`guard_apply_targets`, `staged_symlink_stays_inside`) | Every agent-supplied path is relative, free of traversal and infrastructure spellings (`.ta`, `.git` in any case spelling); symlinks cannot lead out of the root or into infrastructure; `.ta/` is never copied into staging | `resolve_for_write_refuses_infra_spellings`, `resolve_for_write_refuses_symlink_into_infra_dir`, `resolve_for_write_refuses_symlink_outside_root`, `create_overlay_excludes_ta_directory`, `symlink_artifacts_are_refused_in_staging_and_in_the_project` |
| 5 | **Gateway connection and tool authorisation** | `apps/ta-cli/src/commands/mediation.rs` (handshake), `ta-mcp-gateway/src/server.rs` (`check_policy`, `lock_to_chat_session`), `tools/fs.rs` | Per-goal token on every connection; gateway runs outside the box; each fs tool consults the manifest; chat sessions are pinned to their own read-only manifest; nested goal start refused inside staging | `handshake_checks_token_and_purpose`, `tokens_are_long_and_unique`, `bridge_with_the_wrong_token_is_refused_with_an_actionable_error`, `bridge_relays_an_mcp_initialize_to_the_out_of_sandbox_gateway`, `tool_count_matches_expected` |
| 6 | **Capability manifest and read policy** | `ta-policy/src/engine.rs` (`evaluate`), `read_policy.rs`, `chat_manifest.rs` | Traversal and secret-path backstop first; deny beats allow; hard deny list cannot be overridden; symlinks out of an allowed root refused; chat has no write grant; token tamper/expiry/revocation/agent mismatch refused | `deny_path_traversal`, `deny_expired_manifest`, `deny_beats_allow_for_the_same_path`, `hard_deny_cannot_be_overridden_and_loud_at_resolution`, `a_symlink_out_of_an_allowed_root_is_refused`, `policy_engine_denies_every_write_verb_everywhere`, `secrets_backstop_still_wins_over_the_read_grant`, `read_policy_is_rebuilt_from_the_token_alone` |
| 7 | **Credential custody and broker** | `ta-credentials/src/state.rs`, `human.rs`, `vault.rs`; `ta-credential-broker/src/broker.rs`, `shim.rs`; `ta-runtime/src/bare_process.rs` | Control secrets live in the state dir or keychain, never the project tree; files 0600/0700; raw secret never reaches the agent for mediated connectors; grants attenuate only and revoke cascades; test binaries never touch the real keychain | `secret_and_digest_files_are_mode_0600`, `keychain_is_never_the_default_under_test`, `apply_credentials_to_env_withholds_raw_secret_for_broker_mediated_credential`, `attenuated_token_authorizes_only_narrowed_scopes`, `revoked_grant_rejected`, `expired_grant_rejected`, `broker_mediated_connector_never_returns_raw_secret_to_agent` |
| 8 | **Daemon API authentication and human gate** | `ta-daemon/src/api/auth.rs`, `human_gate.rs`, `config.rs` (`validate_auth_posture_*`) | Non-loopback bind refused without auth; mutating routes need the human credential unless explicitly listed safe; unlisted routes are gated by default; a forwarded loopback address is not trusted from untrusted peers | `an_unlisted_or_future_mutating_route_is_gated_by_default`, `every_gated_route_classifies_as_gated`, `gated_entries_win_over_allow_entries_and_lists_do_not_overlap`, `untrusted_peers_x_forwarded_for_is_ignored`, `a_same_host_reverse_proxy_no_longer_grants_blanket_local_bypass` |
| 9 | **Draft review and auto-approve** | `ta-policy/src/auto_approve.rs`, `document.rs`, `ta-mcp-gateway/src/tools/draft.rs` (`handle_draft_submit`, `run_verification`), `constitution_gate.rs`, `ta-goal/src/origin.rs` | Failed checks end in human review; cos/chat origins are never auto-approved; per-agent overrides tighten only; verification commands run in the OS sandbox, outside the state lock, with a timeout; no sandbox means decline | `h9_cos_and_chat_origin_never_auto_approved_by_policy_flag`, `max_lines_exceeded_denies`, `blocked_overrides_allowed`, `blocked_paths_entry_that_is_not_a_valid_glob_never_auto_approves`, `draft_over_max_lines_changed_is_not_auto_approved`, `verification_commands_run_without_holding_the_state_lock`, `failing_verification_command_declines_auto_approve`, `cos_and_chat_origins_are_refused_before_any_rule_is_read`, `unknown_kind_fails_closed_with_a_message_naming_it`, `agent_override_cannot_enable_unsandboxed_or_network_verification` |
| 10 | **Apply** | `apps/ta-cli/src/commands/draft.rs` (`apply_package`, `refuse_infrastructure_artifacts`), `ta-changeset/src/secret_scan.rs`, `ta-workspace/src/overlay.rs` (`apply_with_conflict_check`) | Nothing infrastructure-shaped is written to the real tree; secrets in artifacts block; source changes since goal start are detected, not overwritten | `slack_token_is_real_credential`, `anthropic_key_is_real_credential`, `regression_replay_v17_10_2_concurrent_main_advance_during_apply`, `diff_does_not_classify_concurrent_source_addition_as_deleted` |
| 11 | **Budgets** | `ta-goal/src/spend.rs`, `ta-policy/src/business_budget.rs` | Reserve is atomic under the ledger lock; invalid amounts refuse; an unreadable ledger is an error, not an empty budget | `concurrent_reservations_that_fit_the_budget_once_admit_exactly_one`, `negative_or_non_finite_amount_is_hard_rejected`, `an_unreadable_ledger_is_an_error_not_an_empty_budget` |
| 12 | **Audit integrity** | `ta-audit/src/ledger.rs`, `chain.rs`, `checkpoint.rs`, `attestation.rs` | Chain detects edits; checkpoints held outside the project detect truncation and rewrite; attestation key owner-only | `verify_chain_detects_tampered_entry`, `truncation_is_detected`, `rewrite_in_place_is_detected_even_with_the_same_length`, `forged_or_removed_checkpoints_are_detected` |
| 13 | **Plugins and VCS adapters** | `ta-plugin/src/transport.rs`, `manifest.rs`, `ta-submit/src/external_vcs_adapter.rs`, `registry.rs`, `bounded_cmd.rs` | Plugin calls are time-bounded; a plugin runs with the environment its method needs; handshake rejects protocol mismatch; protected targets are checked before submission | `call_raw_kills_on_timeout`, `handshake_protocol_mismatch_returns_error` |

Findings from earlier review passes are tracked outside this repository's public docs; consult the maintainers' private notes before re-reviewing a boundary.

For each boundary, the quickest orientation is the access map (§6.2): find the edge, read its table row, open the named module, then run the pinning tests.

## 11. Where to Go Next

- **The action/graph vocabulary** (Write/Review/Decision/Commit/Reject, Consensus, HumanGate, Invoke/Switch/Parallel, Audit/Meter): [`ta-action-reference.md`](../design/ta-action-reference.md).
- **The wire-format schemas**: [`ta-data-format-spec.md`](../design/ta-data-format-spec.md).
- **The CLI surface** (10-verb human-facing layer vs. full automation surface): [`ta-cli-verb-reference.md`](../design/ta-cli-verb-reference.md) and [`ta-user-personas.md`](../design/ta-user-personas.md).
- **Key custody and rotation**: [`docs/security/KEY-CUSTODY.md`](../security/KEY-CUSTODY.md).
- **The design history** — gap analysis, alternatives considered, sequencing rationale: [`ta-concepts-and-architecture.md`](../design/ta-concepts-and-architecture.md).
- **Operator how-to**: [`docs/USAGE.md`](../USAGE.md) ("Trigger Layer", "Routing Brain", "Confidence-Gated Verification", sandbox and credential sections).

