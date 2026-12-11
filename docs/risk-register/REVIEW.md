# Review notes for the Trusted Autonomy risk register draft

**Plain version.** `risk_register.yaml` in this folder is a draft list of 27 risks in Trusted
Autonomy (TA), made by a model and then checked claim by claim against the source by a second AI
agent. It has not been confirmed by a maintainer. Nothing in it is evidence that TA is safe or
unsafe, and it is not a compliance, certification or legal statement. It covers about 13 percent of
the code (below). A risk missing from it is not a finding of safety.

**Tooling.** The register is plain YAML and can be read and checked without any tool. The commands named below (`rr ...`) belong to RiskRated, a tool that is not public yet, so an outside reader cannot re-run them. Later review passes that are not in this register are held back until the root cause is fixed; each row is published when its fix has landed, with the commit that fixed it.

Written 2026-12-06 from TA `main` at `81194e8`. Dates and commit are the only facts about the
code state; re-run before relying on a line number.

## Reconciliation with the hardening branch

Reconciled 2026-12-08 against the commits after `81194e8` on this branch (`git log 81194e8..HEAD`;
refreshed the same day for the commits through `7340789288`),
by re-reading each cited function in the current tree. The register's `status` and `mitigations`
fields carry the result; `status: covered` is not used because no row has a mapped test.

**What the hardening commits changed.** Budget checks refuse negative and non-finite amounts and
reserve spend under a ledger lock, and the gateway now takes a goal's budget guardrails and ledger
path from the operator's team-session state instead of from the agent's call. Reviewer prompts
fence agent-written text. The auto-approve size limit is measured, and its test and lint commands
run in an OS sandbox with an idle timeout, tracking of processes they leave behind, and an egress
host allowlist (empty by default). Key and vault files are created owner-only, the vault is
replaced atomically, and a vault file that is not age ciphertext is refused instead of migrated.
Posture, the connectors file and deny globs fail closed. Audit verification fails closed when its
signing key is unusable, and audit appends are serialised. The security tier is looked up per goal.
Project overrides of agent-framework login settings need the user's approval, a user-level agent
manifest wins over a same-named project one, and runtime plugin calls are bounded by an idle
timeout. The Windows agent launch builds an exact environment block and starts suspended inside the
Job Object. Several path, symlink and byte-comparison defects in staging and the mediator were
corrected. The vault, plugin-timeout and Windows launch changes do not map to a register row.

**What remains open.** 14 of the 26 rows are untouched and 12 are partly changed; none is closed.
Still open in the code: the amount charged to a budget is still the agent's declaration unless the
operator's workflow reads it from the action payload, and a goal with no team-session budget has
none enforced; the
gateway still treats a "require approval" result as allowed in its shared policy helper; some
documented policy-document controls have no caller that enforces them; the supervisor prompt, the
marker-line parser, the renderers and the apply-time secret scan are unchanged; the plugin,
workflow and registry install paths and the wiki cache path handling are unchanged; audit tail
truncation after the last checkpoint is still not detected; a same-user agent can still read the
human credential. Open owner decisions that these rows depend on: whether every budgeted action
must carry a gateway-read amount, whether policy-document controls should be enforced or removed
from the documentation, and whether `ta-sandbox` and `ta-mediation` should be wired in or removed.

**What was not verified.** The fixes were checked by per-crate tests on macOS. The Linux sandbox
path, the Windows sandbox and Windows agent launch, Windows file locking, the Windows DLL search
change, and any run with a real agent or a real team session were not run. The process-tracking
residual stated in the code (an orphan that scrubs its environment, leaves the working directory and
starts between two samples) applies on macOS and under Landlock alone.
Rows `SEC-12` and `SEC-23` have their described defect closed in code but carry `partial` for
that reason. Line numbers inside `reviewer_notes` were written against `81194e8` and are not
updated; they are stale for every file changed since (use the function names).

**Update 2026-12-10.** Verification gates (verify commands, required checks, smoke, serial-phase
and wave gates, golden checks) now run in the OS sandbox and are refused when none is available
(`SEC-07`); a malformed `workflow.toml` stops runs (`SEC-10`). A new row `SEC-24` records that text
from outside the owner can act as an instruction on some TA and VT routes; it comes from a code
read only, nothing was run. CI on `release/hardening`: Linux, macOS and ubuntu jobs pass; on the
Windows runner the unit suite passes and 23 of 24 sandbox conformance tests pass (the Credential
Manager test and the PowerShell cmdlet lookup were fixed); the one failing test runs a Rust build
inside the verification container, where the toolchain is still denied, so the Windows
verification container is not proven for Rust projects. Gates on the real tree after
approval, release steps and `draft follow-up` are still outside the sandbox. A separate AI triage
of about 2,000 drafted candidates is held privately and adds no public rows yet.

**Nothing in this reconciliation is evidence that TA is safe.** A row marked `partial` still has
the remaining exposure written in its `mitigations`; an `open` row has no change. The register
still covers 10 of 60 components, and a row missing from it is not a finding of safety.

| Row | Status | Commits | What remains |
|---|---|---|---|
| `SEC-01` | open | none | same-user agent reads the human credential; documented as a speed bump |
| `SEC-02` | partial | 80d176b842 | marker-line parser, supervisor prompt and advisor summary text are unfenced |
| `SEC-03` | partial | f127abd91d, 223a1da742, 16ce4268f5, 740f482231, 029c0bc500, 21ae4cc181, 7a50d80b9c | guardrails and ledger now come from operator state; the amount is still the agent's declaration unless `budget.amount_field` is set; no session budget means none enforced; human-approved escalations record no spend; advisory lock |
| `PROC-01` | open | 8494a1626a, 45bc293882 (component hardening only) | `ta-sandbox` and `FsMediator` still have no production caller; the `AccessFilter::tighten` citation is no longer accurate (it has a caller in `auto_approve.rs`); the governed-path snapshot and rollback functions still have no caller outside their crate |
| `SEC-04` | open | none | first match in a layer still decides |
| `SEC-05` | partial | c8583e1b30, b854e10a60 | proposals attach to any UUID goal id; omitting the goal id skips the rate limit |
| `SEC-06` | open | none | unreadable key or secret file still read as absent (`read_trimmed`) |
| `SEC-07` | partial | 284def9f94, 49f8c69052, 6edd2ab562, bf0f4acf54, 66782a6cc3 | agent authors the checked code; auto-apply copies live staging; risk score reads paths only; constitution approve skips baseline checks; process-tracking residual on macOS and Landlock-only; Linux and Windows not run |
| `SEC-08` | open | none | `WikiCache::page_path` and related joins unchanged |
| `SEC-09` | open | none | install paths unchanged |
| `SEC-10` | partial | 445ce17ed5, 231182241b, 405a5af7fa, f65e4ea8e4, 38b4e83220 | unknown policy keys still ignored; auto-approval with only the on switch still approves any draft |
| `SEC-11` | open | none | renderers unchanged |
| `SEC-12` | partial | f8f916620d, 1e1e4a692f, a8aa17946e | window closed in code on unix, not run on Windows; attestation key still in the project tree |
| `SEC-13` | open | none | staging symlink and excluded-directory behaviour unchanged (80a1dfb18b changes only build-cache alias matching) |
| `SEC-14` | open | none | read-sandbox gaps unchanged |
| `SEC-15` | partial | a9e0543b36 | NUL-byte files are still shown as a byte count |
| `SEC-16` | open | none | wiki URL and token handling unchanged |
| `SEC-17` | partial | c59f56fb01 | apply-time secret scan unchanged |
| `AUD-01` | open | none | external action still runs before its log entry; failed write still a warning |
| `SEC-18` | partial | d36f9e98cc (related: 955120a057, 5117c35d17) | plugin, diff-handler, channel and quorum files unchanged |
| `SEC-19` | open | none | missing snapshot still disables conflict checks (d5e5a42f76 changes only how the snapshot walks symlinks) |
| `SEC-20` | open | none | latent helpers unchanged |
| `SEC-21` | partial | 46cd9611fc (related: 8ab0dbda07, not this row's claim) | no lock on the vault; fixed temp names for outcome keys and daemon tokens |
| `SEC-22` | open | none | supervisor still runs in the staging copy |
| `AUD-02` | partial | 4f5ac4eae8, 7b1b4ab9f4 | tail truncation after the last checkpoint; unsigned default |
| `SEC-23` | partial | f43f1ac82d | defect closed in code; never run on a Windows host |

The citation check was re-run on the current tree: 143 of 143 `file::function` citations still
resolve (name match only). `rr register render` loads and renders the register without error.

## What was done

| Step | Tool | Result |
|---|---|---|
| 1. Draft | `rr draft run --provider claude-cli`, 10 crates, brief `riskrated.context.yaml` (written from TA's mission and constitution documents, not yet confirmed by a maintainer) | 60 requests, 211 proposals kept, 5 rejected by the tool's own checks (a quoted line was not in the file) |
| 2. Mechanical check | built into `rr draft` | every proposal's file, function and quoted lines exist; this proves the quote is real, not that the reading is right |
| 3. Independent read | five AI agents, each reading the code of its proposals and looking for guards in callers | 109 proposals with impact 3 or 4 checked: 33 confirmed, 49 partial (true but narrower or mitigated), 27 not confirmed |
| 4. Consolidation | by the reviewing agent | 76 of the 82 confirmed or partial proposals, plus 11 not-confirmed ones used as evidence in two rows (`PROC-01` and the latent-defect row), became 26 rows; duplicates merged, ratings taken from the independent read. The other 6 are listed below |
| 5. Citation check | script: every `file::function` citation has its file and the function name | 143 of 143 resolve (this is a name match, not a trace run) |

About a quarter of the checked proposals (27 of 109) did not survive the independent read. Most
of those were real code behaviours that no shipped path reaches. A model-drafted list needs that
second read; do not publish step 1 output alone.

## What the register does not cover

* Only 10 of 60 components were read: `ta-policy`, `ta-audit`, `ta-credential-broker`,
  `ta-credentials`, `ta-sandbox`, `ta-mediation`, `ta-mcp-gateway`, `ta-changeset`,
  `ta-governed-paths`, `ta-workspace`. About 63,700 of 482,000 lines.
* Not read at all: the daemon, the CLI, the runtime that holds the real OS sandbox (`ta-runtime`),
  goal handling, the extension and plugin crates, the editor integrations and the shell scripts.
  Several rows point at the edge of this gap (for example the OS read sandbox and the staging
  boundary).
* 102 proposals with impact 1 or 2 were not independently read. They are in the draft file under
  `.riskrated/drafts/` (not committed) and are not in the register.
* No test is mapped to any row, so no row is `covered`. Rust inline tests have no `cargo:` ids
  yet.

## Decisions a maintainer must make

1. Confirm or correct `riskrated.context.yaml` (`confirmed_by` is empty). The draft used it.
2. Re-rate. Impact and likelihood were proposed by the reviewing agents on 1 to 4 scales. The
   tool's own design leaves ratings to a person. Several are conservative because the
   independent read scored the condition needed (for example write access to the audit ledger).
3. Decide which opt-in features (auto-approve, quorum, custom supervisors) are in scope for
   "default behaviour"; many rows apply only when they are turned on.
4. Decide on the row `PROC-01`: some documented controls have no shipped caller.
5. Decide whether to read the other 50 components before publishing.

## Rows that need a particular note

* **`PROC-01` (components with no production caller).** Checked by the reviewer: the crate
  `ta-sandbox` has no dependent crate in the workspace, and `FsMediator` is not instantiated
  outside `ta-mediation` (both by search, on this commit). The real OS sandbox is in `ta-runtime`,
  which was not read. `docs/ADR-product-concept-model.md` lists `ta-sandbox` as done with command
  allowlisting.
* **Rows that depend on project files.** Several risks (`SEC-16`, `SEC-18`) need a cloned
  repository that ships a `.ta/` file. An approved draft cannot write `.ta/`, so the agent is
  not the route there.

## Confirmed or partial items kept out of the rows (lower severity)

* proposal 29, PARTIAL: Journal is plain append-only JSONL with no tamper evidence, locking or fsync. (UriJournal::append writes plain JSON lines with no chain, signature or lock (journal.rs:106-117). The journal drives GC and the apply bookkeeping and is not the main audit ledger. Editing it needs write access to .ta/governed. A t)
* proposal 37, PARTIAL: Startup auto-migration copies the credential vault to whatever directory TA_STATE_DIR or the pointer names. (state_dir.rs:1273-1301 copies legacy state to whatever TA_STATE_DIR or the pointer file resolves to, with no ownership check on the target. Someone who controls a ta process's environment can already read the 0600 legacy state as )
* proposal 89, PARTIAL: Workflow tool starts a workflow from any caller-supplied file path, with no policy check, and the engine is dropped. (workflow.rs:57-71 parses an agent-supplied path with no path restriction, but `YamlWorkflowEngine::start` (yaml_engine.rs:258-278) only inserts in-memory state and executes nothing. The unreviewed stage execution claim is NOT supp)
* proposal 104, PARTIAL: daemon.json host and pid are only checked for being non-empty and alive, so a planted record can point a credentialed client at another host. (daemon_json.rs:127 and 157 only check that the host is non-blank and the pid is alive. There is no loopback check, and `base_url` builds from `host`. Planting needs write access to the real project's `.ta/`, which staging should p)
* proposal 118, PARTIAL: Shell shim releases the secret without checking the grant's scopes or agent identity. (resolve_for_host calls broker.verify and uses only credential_id, never inspecting allowed_scopes (shim.rs:126-155). Scopes decide which credentials get minted in run.rs:7058. The token is bound to one credential and the credentia)
* proposal 184, PARTIAL: Goal origin and metadata save errors are ignored, so a goal can launch without its never-auto-approve origin stamp. (`let _ = goal_store.save(&g)` (goal.rs:116) discards errors, and the origin stamp is applied inside `if let Ok(Some(..)) = get` (goal.rs:69). But `start_goal` just saved the same record (server.rs:~800), so a failure here means th)

## Proposals the independent read did not confirm

These are listed so nobody re-raises them without new evidence. "Latent" means the code is as described but no shipped path reaches it.

* proposal 3: diff_file follows staging symlinks without the containment check used by the baseline diff. (OverlayWorkspace::diff_file (overlay.rs:988) lacks the staged_symlink_stays_inside check, but nothing calls it in production. The callers I found (connectors/fs/src/connector.rs:160,204 and mcp-gateway tools/fs.rs:401) use Staging)
* proposal 8: Unreadable or malformed ProjFS deletion log is treated as 'no deletions', hiding agent deletes from the draft. (load_deletions (projfs_strategy.rs:33-43) swallows read and parse errors, but its only callers are tests (projfs_strategy.rs:501,565). Nothing in overlay.rs reads .ta-deletes.jsonl, so there is no production path where it hides de)
* proposal 15: Diff is suppressed for artifacts by kind label, so a mislabelled artifact shows no content to the reviewer. (`ArtifactKind` (Image/Video/Binary) is never set outside tests and the artifact_kind/asset_diff modules (repo-wide grep). Draft builders in draft.rs and the fs connector do not set it, so the early return at terminal.rs:295-360 is)
* proposal 21: Denied-status check returns false when the draft file is unreadable or has an unrecognised status. (`is_draft_denied` has one production caller, the daemon GC (watchdog.rs:1531). There, a false result only means a goal is not garbage-collected, which is the safe direction. It is not used to gate any action.)
* proposal 28: Advisor direct write joins an unchecked relative path onto the project root. (queue_or_write joins rel_path unchecked (advisor_patch.rs:106), but the only production caller passes the constant "PLAN.md" (daemon api/plan.rs:628). The other callers are tests. It is a latent API hazard with no attacker-influen)
* proposal 75: Traversal and secrets checks work on the raw string, so mixed-case or encoded forms may get past them. (The check list is incomplete for mixed case (engine.rs:671). No code in the workspace percent-decodes fs URIs: the only percent-decode hit is an unrelated credentials helper. An encoded name is therefore treated literally and cann)
* proposal 77: Broker root key file is briefly created with default permissions before being restricted. (The write-then-chmod race is real (broker.rs:500-504). But CredentialBroker::open, the only caller of load_or_create_root_keypair, has no non-test caller outside broker.rs. Production uses open_for_project, which keeps the key in )
* proposal 84: Revocation may not take effect in a long-running process (denylist cached at open, whole-file overwrite). (The denylist is read at open (broker.rs:101,408,519), but every production verifier opens a fresh broker per call (shim.rs:119, whiteboard.rs:66, mediation.rs:129), so it re-reads the file each time. No production caller of `.revo)
* proposal 88: Baseline diff skips files whose metadata looks unchanged and never opens them. (The Fingerprint compared by is_unchanged includes ctime, inode, mode and size (lazy_cow.rs:572-580). ctime cannot be set from user space, racy entries are never trusted (lazy_cow.rs:829), and stat trust is enabled only on unix (la)
* proposal 122: Policy manifests are keyed by caller-supplied agent_id, so a later goal with the same id can overwrite a narrower manifest. (`start_goal` always compiles the same `default_developer` profile with `fs://workspace/**` (server.rs:786-793), so a reused non-chat agent_id swaps in an identical manifest and widens nothing. `start_goal_with_profile` has no non-)
* proposal 132: UE5 Python execution and other side-effecting engine tools run immediately, with only a fixed resource string audited. (`handle_ue5_python_exec` runs `check_unreal_policy` then `enforce_policy` (unreal.rs:132-133), and the Unity build handler does the same (unity.rs:135-136). Both are stubs that return `connector_not_running` and run nothing. Only )
* proposal 140: ChangeStore remove truncates the goal file before rewriting it, so a failure loses all changesets for the goal. (JsonFileStore::remove truncates the live file and rewrites it (store.rs:149-156), but no production code calls ChangeStore::remove on it. The only callers are tests (store.rs:248,261). The non-atomic rewrite is latent.)
* proposal 154: Cache and lockfile names from remote manifests are joined into file paths without sanitising. (`SourceCache::store` and `remove` (sources.rs:260, 291, 322) do join the name unchecked. Production callers pass the local CLI `<name>` argument (workflow.rs:1741, 1781; agent.rs:654, 693), not a remote manifest field. The remote-)
* proposal 158: Risk assessment ignores pending actions and external patch sets. (`assess_risk` does take only artifacts, but production draft builders always leave `patch_sets` and `pending_actions` empty (draft.rs:2692-2694, 3526-3528, connector.rs:305). Pending actions are checked separately by the constitut)
* proposal 161: Session input carries no sender identity, so inline approvals cannot be attributed. (The only `SessionChannel` implementation is `TerminalSessionChannel`, reading stdin (terminal_channel.rs:290). `HumanInput::Approve` and `Reject` are never constructed outside tests, so there is no multi-user approval path today. )
* proposal 163: Id arguments are not checked for path characters, so a tool call may reach routes outside the pinned project. (`validate_id` is permissive (wayfinder_read.rs:380), but `project_url` builds the URL with `path_segments_mut().push()` (ta-plan-wayfinder client.rs:489-495). In url-2.5.x `push` percent-encodes `/` and skips `.` and `..` segments)

## Not wired into CI

The register is not part of any pipeline. `rr ci` can gate on it later, but every row is `open` or `partial`
with no mapped tests, so a gate would fail on every row at or above the threshold in
`riskrated.toml` (9 on these 1 to 4 scales). Map tests first, or accept the rows by name with the
ratchet.

## How to re-run

```
rr draft plan --provider claude-cli --brief riskrated.context.yaml --allow 'crates/ta-policy/**' ... --all
rr draft run  --provider claude-cli --brief riskrated.context.yaml --allow 'crates/ta-policy/**' ... --all
rr register render
```
The exact command used is in `.riskrated/llm-log/` (not committed). `[UNVERIFIED]` for any later commit.
