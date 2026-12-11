## Unreleased

**Hardening: verification, credentials, audit, policy and links**

- **Changed: a sandboxed agent's environment never carries a loader variable, and names match without regard to case.** `LD_PRELOAD`, `LD_AUDIT` and `DYLD_INSERT_LIBRARIES` are always removed (each makes a process load a library of the caller's choosing). `LD_LIBRARY_PATH` and `DYLD_LIBRARY_PATH` stay, because nix and many toolchains need them. Matching of the other denied names (`GITHUB_TOKEN`, `AWS_*`, `TA_*` and the rest) is now case-insensitive, which matters on Windows where `github_token` and `GITHUB_TOKEN` are one variable.
- **Changed: `ta run` and `ta verify` gates run in the OS sandbox, and are refused when the sandbox cannot be used.** `[verify] commands` and `[[required_checks]]` in `.ta/workflow.toml` now have the same limits as an agent: write only to staging and a scratch directory, no credential stores, scrubbed environment, no network unless `[verify] allow_hosts` lists hosts. New keys: `allow_hosts` (default `[]`), `prefetch` (default `true`, vendors Rust dependencies first) and `unsandboxed` (default `false`, an owner opt-out that warns and is audited on every run). If a gate cannot run in the sandbox, TA reports `REFUSED, not run: ...` and does not run it: `ta run` builds no draft (unless `on_failure = "warn"`), a required check is recorded as failed, and `ta verify` prints `Not run:`. Gates such as `./dev '...'` that need the Nix daemon are refused; call `cargo` directly, use `on_failure = "warn"`, or set `unsandboxed = true`. Hooks and build adapters are still not sandboxed (the gates of `ta draft apply` and `ta release-set cut` are; see below). A `workflow.toml` that cannot be parsed now stops `ta run` and `ta verify` with an error naming the file, instead of running no checks.
- **Changed: `[[smoke.cases]]` run in the OS sandbox.** For `ta run`, `ta draft build` and `ta smoke`, cases and their setup steps now have no network (unless `[verify] allow_hosts` lists hosts), no read access to your credential stores, and write access only to staging and a scratch repository. A case the sandbox cannot run is refused (`REFUSED smoke case '<name>'`) and counts as a failure; on Windows every smoke case is refused unless `[verify] unsandboxed = true`. `ta smoke` with no `--dir` (your real tree) is refused unless `unsandboxed = true`; use `ta smoke --dir .ta/staging/<goal>`. A `workflow.toml` that cannot be parsed now stops the draft build and `ta smoke` instead of skipping smoke silently.
- **Changed: workflow gates and `ta golden` checks run in the OS sandbox.** The `--gates` of `ta run --workflow serial-phases`, the swarm wave integration gate, and the `--check` command of `ta golden capture` and `replay` ran agent-written code on your machine with your full environment. They now run with the same limits and the same `[verify]` keys (`allow_hosts`, `prefetch`, `unsandboxed`) as the `[verify]` gates. A gate the sandbox cannot run is refused (audited as `gate://<goal>/workflow_gate` or `golden_check`) and is never sent to an agent for a fix: `--on-gate-failure=auto-fix` escalates to you instead. A custom gate is now run by `sh -c` instead of being split into words. The check's output is one interleaved stream, kept as the stdout tail. `ta_workflow::run_gate` is removed; `evaluate_gates` takes a `GateRunner`, so the library cannot run a gate on the host by itself. Also fixed: a gate with long non-ASCII output no longer panics when its tail is printed.
- **Changed: the gates of `ta draft apply` and `ta release-set cut` run in the OS sandbox, on a throwaway copy.** They ran the `[verify]` commands (or `[release_set] gate_commands`) directly in your real project, unaudited. They now use the same sandbox, keys (`allow_hosts`, `prefetch`, `unsandboxed`, `no_output_timeout_secs`), refusal and audit as the other gates (`gate://<goal>/apply_verify`, `gate://release-<name>/release_gate`). `ta draft apply` gates a copy of the merged tree; `ta release-set cut` gates a clean export of the release branch and pushes only after it passes. The copy has a fresh one-commit git repository (no history, remotes or hooks) and is deleted afterwards. A failed or refused gate leaves your tree restored and nothing committed or pushed. Every gate starts with an empty build cache, so a Rust project compiles from scratch each time (accepted). This repository's `.ta/workflow.toml` now calls `cargo` directly instead of `./dev '...'`, which the sandbox cannot run.
- **Changed: a leftover `verify_allow_network` key is announced.** It is still ignored (it opens no network), but TA now prints a warning once per run, writes a `removed-key-ignored` audit event, and repeats the note when a command fails for lack of network. Use `verify_allow_hosts` in `policy.yaml` or `allow_hosts` under `[verify]` in `workflow.toml`.
- **New: `ta token migrate --kind daemon`.** A plaintext entry in `daemon-tokens.json` no longer authenticates: the daemon logs an error naming it, `ta token list` marks it `REFUSED`, and `ta token create` and `ta token revoke` stop until it is migrated. The new command (also run by `ta doctor --fix`) hashes the entries in place; the secret, scope, label, expiry and revocation are kept.
- **Changed: old in-project key files are refused under every posture.** An old `.ta/credentials.key` or in-tree audit key is no longer used. The error names `ta doctor --fix`, which moves the file to the state directory after verifying the copy.
- **Changed: a vault that cannot be opened now says why.** The refusal text a connector returns, and the matching audit event (`connector_authorization_refused`), carry the reason with secret-shaped words removed.
- **Fixed: `runtime.options` reaches runtime plugins.** The map is sent unchanged in the `spawn` request. Values are not logged.
- **Changed: a runtime plugin timeout fails one call, not every goal.** The call that timed out fails alone and the plugin keeps running. If the next call is also unanswered, TA kills the plugin and its process tree, and the next `spawn` starts a fresh one. Calls for agents the old process ran fail with a message to start the goal again.
- **Fixed: `ta_draft submit` over MCP returns at once.** It answers `pending_human_review` with `how_to_approve` (or `auto_approved` when policy accepts). The server ignores `channels.review` and logs a warning at startup if one is set. Approve with `ta draft approve <id>`, in the Studio, or from the Wayfinder attention queue.
- **Docs: policy controls not enforced by the MCP gateway are marked.** The gateway treats require-approval as allow, so `approval_required`, `forbidden_actions`, `max_actions_per_session`, `escalation`, `max_tokens_per_goal` and `security_level: supervised` do not stop an agent yet. Use draft review and the `ta_external_action` review policy.
- **Changed: Windows refuses more protected paths.** Credential Manager, DPAPI, browser and mail profiles, tool credential stores and paths named by env vars such as `GNUPGHOME` can no longer be granted or contained by a grant. TA also adds an attributes-only entry on drive roots to try to fix PowerShell cmdlet loading in the container; this is unproven until the Windows CI job confirms it, so keep the `Import-Module` workaround.
- **Docs: Windows named pipes.** The gateway and egress pipes are implemented but only compile-checked and unit-tested; no test yet runs an MCP session through them. New page `docs/architecture/where-trust-ends.md` summarises where TA's protection stops.
- **Changed: auto-approve verification runs in the OS sandbox.** `test_command` / `lint_command` run in the same kind of sandbox as an agent: they can write only to the goal's staging directory and a private scratch directory, cannot read credential stores, the TA state directory or the real project tree, get a scrubbed environment, and have no network unless hosts are listed in `verify_allow_hosts` (same entry grammar and per-goal egress proxy as agents; a bare `*` is rejected; a per-agent override can only narrow the list; the old `verify_allow_network` boolean is removed, and a leftover `verify_allow_network: true` is ignored, which means no network). The state lock is released while they run. A failure, a limit hit, or no available sandbox declines auto-approve and the draft goes to human review; `verify_unsandboxed: true` keeps the old behaviour on purpose. A per-agent override of the auto-approve conditions no longer replaces a project's custom `test_command` / `lint_command`.
- **Changed: verification ends every process it started.** On macOS and Linux the runner tracks the command's descendants (including ones that start a new session), kills them all at timeout, at the ceiling and at normal exit, and fails the verdict, naming them, when a command exits 0 but leaves a process behind.
- **Changed: verification waits on progress, not a clock.** The command is stopped only after `verify_idle_timeout_secs` (default 300) with no output and no file activity under the scratch and `target/` directories, with `verify_max_secs` (default 3600) as a backstop. The old `verification_timeout_secs` is still read, now as the idle limit. General rule added to `CLAUDE.md`: waits use a progress signal; a flat timeout is only for operations that have none.
- **New: Rust projects verify offline.** Before the sandboxed run, TA runs `cargo vendor --locked` outside the sandbox (set `verify_prefetch: false` to turn it off), then the sandbox uses the vendored crates with the network off. A failed prefetch declines auto-approve and names the command. The vendor step needs disk space proportional to the dependency tree.
- **New: verification runs in an AppContainer on Windows.** Where the sandbox could not confine verification on Windows and declined, `test_command` / `lint_command` now run through `cmd.exe /D /S /C` in an AppContainer under a Job Object, with the same limits as on macOS and Linux: write access to staging and a scratch directory only, no access entry on credential stores, the TA state directory or the real project, a scrubbed environment, no network (a non-empty `verify_allow_hosts` is declined on Windows), and the whole process tree ended on idle timeout, the ceiling and completion. Write the commands for `cmd.exe` (one line, steps joined with `&&`). PowerShell runs in the container but does not auto-load its cmdlets: start a PowerShell script with `Import-Module Microsoft.PowerShell.Utility`, or use `cmd.exe` built-ins. If the container cannot be set up, auto-approve is declined as before. The checks in `ta-runtime/tests/windows_conformance.rs` passed on the GitHub-hosted Windows runner (one run on one runner image, not a survey of Windows versions); no `cargo test` project has been run through the Windows prefetch yet.
- **Changed: `max_lines_changed` is enforced.** The auto-approve size limit measured zero lines before; it now counts added plus removed lines, summed over every changed file in the draft.
- **Fixed: policy merges and patterns.** A per-agent allow list that shares nothing with the project list stays restrictive instead of widening; a deny or review pattern that cannot be parsed matches every path; pattern matching ignores case; budget checks reject negative and non-finite amounts; an unreadable `connectors.toml` withholds every credential; an unrecognised or unreadable security posture is treated as strict.
- **Changed: business budgets reserve before acting.** The budget ledger is updated under a file lock: an action reserves its amount before it runs and then commits or releases it, so two concurrent actions cannot both spend the last of a budget. A reservation left by a crashed process counts until it is settled (see docs/USAGE.md).
- **Changed: `ta audit ledger verify` fails closed.** If signed checkpoints exist (or the project has an audit key) but the key cannot be loaded, it exits non-zero. `--skip-checkpoints` verifies the hash chain only and prints `NOT VERIFIED`. The gateway refuses to start when attestation is on and the signing key cannot be loaded; `ta audit verify-attestation` never creates a key. Audit appends are serialised, and chain state advances only after a successful write.
- **Changed: one resolver for the per-user state directory, and no fallback to the current directory.** If the state directory cannot be found or is a relative path, TA and the messaging and social plugins stop with a message instead of storing keys and approvals in the project folder.
- **Changed: the gateway resolves a goal's routing decision by goal id.** `ta run` stamps the goal id and forwards `TA_GOAL_ID` to the agent's MCP gateway; with no match the gateway uses the restrictive default.
- **Changed: `ta agent-login` project overrides need your approval.** A project's `.ta/agent-frameworks.toml` can still add or restyle frameworks, but changes to where a login is verified (`verify.*`), the login command, `env` or `agents` take effect only after `ta agent-login approve-overrides` shows you the difference and you accept it. The approval is tied to the file's content, so any edit asks again. Verification refuses non-https URLs except to this computer, and prints the host before sending anything.
- **Changed: `ta link` uses the project's VCS.** Linked repositories are read through the project's configured adapter (git, Perforce, svn or a VCS plugin) with your own credentials; a host is contacted only after you approve it. GitHub raw is used only for `github:` entries and still asks before using your token. A bare `owner/repo` in `.ta/links.toml` now means a repository on the project's own git host, not GitHub. With no VCS configured, the message says how to set one up.
- **Changed: `ta run` and `ta doctor` report agent context files read from outside the project** (credential stores under the home directory are never injected).
- **Changed: the whiteboard tools send a session token only to a loopback daemon.** The daemon address comes from `.ta/daemon.json`, `daemon.pid` or `daemon.toml`, which a project can write. A host that is not loopback (`127.0.0.0/8`, `::1`, or a name that resolves only to those) is now refused before anything is sent, with the host, the file it came from and the fix. To use a shared daemon, list its exact `host:port` in your own `<user state dir>/whiteboard-remote-hosts` (default `~/.config/ta/human/`); a project file cannot enable it. Names are resolved once and the connection goes to the checked addresses; redirects and proxies are not used. See docs/USAGE.md.
- **Fixed: smaller items.** Agent context writes stay inside staging and off symlinks; staging snapshots do not follow directory symlinks; credential vault and signing key files are created owner-only and the vault is written atomically; secrets are redacted from `Debug` output and from more audit artifacts; `ScopedCredential` can no longer be serialised; the sandbox's seccomp filter also denies `pidfd_getfd`, `process_madvise` and `kcmp`; tool-call descriptions are truncated on a character boundary; batch scripts are launched directly on Windows; the community hub binary runs without the gateway lock held.
- **Changed: the business budget comes from operator state, not from the agent.** For `ta_external_action` and `ta_human_verify` the gateway identifies the goal itself, reads the budget and the team session from the real project's state, and computes the ledger path. Guardrails, ledger path and total are no longer accepted from the agent. When the session declares a budget, a missing, negative or unparseable amount, or an unresolvable budget, refuses the action. An optional `amount_field` (JSON pointer into the action payload) makes the payload's amount authoritative; without it the amount is still the agent's declaration. Responses say `budget: not_configured`, `not_consulted` or the enforced details. Goals started before this change have no session link and resolve as not configured until restarted.
- **Changed: a credential vault that is not `age` ciphertext is refused.** The plaintext-JSON migration is removed. Such a `.ta/credentials.json` is never read, converted, overwritten or deleted; the error says what the file is and how to recover (restore from backup, or move it aside and run `ta credentials add`). A missing or empty vault file is still a fresh vault. `ta run` now logs a warning when the vault cannot be opened instead of continuing silently.
- **Changed: runtime plugin calls are bounded by silence.** Each call to a runtime plugin stops after an idle period with no protocol message, heartbeat or stderr output (per-method defaults, configurable under `runtime.plugin_timeouts`), plus a high absolute backstop; on a timeout TA kills the plugin, releases its lock and names the plugin, the method and the setting to change. Plugins may send an optional heartbeat to keep a long call alive. Plugin processes are reaped on drop, report their real exit status, and no longer receive `LD_PRELOAD`-style variables; a user's agent manifest now wins over a same-named project manifest, and `inherit:` stays inside the manifest's directory or `~/.config/ta/agents`.
- **Fixed: the Windows agent launch.** The agent gets exactly the environment TA computed (plus the few variables Windows needs, including `LOCALAPPDATA`) instead of the parent's, the process is created suspended and joins its Job Object before it runs, its staging grant includes delete, and it starts in a plain (non-`\\?\`) working directory with correctly quoted arguments. These launch tests passed on the GitHub-hosted Windows runner; an interactive agent session on Windows has not been tried.
- **Fixed: the post-run gates read the project's `.ta/workflow.toml`.** `[verify]`, `[[required_checks]]`, `[supervisor]` and `[notify]` were read from the goal's staging copy, which does not contain that file, so a project's own gates silently did not run. A `workflow.toml` written into staging by the agent was honoured instead, and its `[verify] commands` ran on the host outside the sandbox. `ta run` and `ta verify` now read the project file only.
- **Fixed: Windows staging and read-list paths.** On Windows a source file you edited after a goal started could show up as an agent change and be applied back over your edit; the staging baseline now records a SHA-256 per staged file where file times cannot be trusted (one extra read of each staged file at goal start). `..` in a read-list path was silently dropped on Windows and is now refused as on other systems, and `ta agent login` honours `USERPROFILE` for the user override file.
- **New: a draft risk register.** `riskrated.toml`, `riskrated.context.yaml` and `docs/risk-register/` hold a model-drafted list of 26 risks in 10 of the 60 components, reconciled against these changes (partly addressed or unchanged, none closed). It is for maintainer review and is not evidence that TA is safe.
- **Removed:** the unused `PolicyCascade` and the unused runtime plugin directory defaults (docs corrected).

**Per-computer Chief of Staff read lists**

- **New: a machine overlay for `[chat.read]`.** What the CoS may read on THIS computer is kept in `<TA state dir>/projects/<project-id>/chat-read.toml` (`allow` and `deny`, mode 0600), separate from the shared `.ta/workflow.toml`. The effective policy is the project file plus the overlay; deny beats allow across both, the built-in protected floor, the whole home folder and protected places stay refused. The agent cannot read the overlay (the state directory is protected). A deleted folder in the overlay is skipped with a warning instead of blocking a launch; a corrupt overlay stops it with the path and the fix.
- **New `ta chat-read resolve <entry> --list allow|deny`, `machine set [--allow E]... [--deny E]...`, `machine show`, and `list --json`.** Every entry is reported as `applied`, `unresolved` (with TA's reason) or `refused` (protected place, whole home, `..`) and its `source` (`project` or `machine`). `machine set` replaces the overlay atomically and never writes refused entries or unresolved allow entries. `--project-root` is now accepted after any subcommand. `ta chat-read check|list` name the source of each entry.
- **Changed: login launch failures lead with Wayfinder in Wayfinder-managed projects.** For `no_login` / `login_invalid` in a project whose `.ta/workflow.toml` has `[plan.wayfinder]` with a `project_id`, the fix reads "Open Wayfinder Settings, Agent login, and log in on this computer. If you run TA by hand, run: ta agent-login login claude-code". Other projects get `Run: ta agent-login login claude-code`. Reason codes are unchanged.

**Login failures are launch failures, quiet defaults**

- **Fixed: an agent that could not log in looked like a finished launch.** A chat-mode or wake-listener launch whose agent printed `authentication_failed` / "Not logged in · Please run /login" (or a 401) used to end as `ta-run-finished: result=no_changes` and "a finished launch, not a failed one", and the goal completed. It is now a failed launch: the goal is `failed`, the daemon publishes `launch_failed` / `no_login` (or `login_invalid`) whose fix names `ta agent-login login claude-code`, it is launched once (never retried three times), and the daemon logs an error with the reason code and the fix. A zero-token, zero-cost run that ended with an API error result is a failed launch (`crashed`) too. Only structured stream fields count, so a reply that talks about logins does not.
- **New: a known-missing login is refused before launch.** With a scrubbed sandbox environment, `ta run` checks the `ta agent-login list` state for the agent's login framework and refuses to start the agent when it is missing or rejected, with the same `launch_failed` classification and no model call.
- **Fixed: the default `headroom` optimizer was noisy.** When headroom is only the built-in default and is not installed, the daemon skips it once with one info line and a `disabled` status (no terminal warning, nothing started). A default that is installed but fails before passing a health check is turned off after the first failure instead of crash-looping five times. An explicitly configured `[compression.plugin]` keeps the warning.

**Release sets: one release branch, one PR to main**

- **New `ta release-set start|status|cut`.** `start <name> --goal "<objective>" [--wayfinder-goal <id>] [--phase <id>...]` creates `release/<name>` from `main` (refuses a dirty tree or a second open release). While a release is open, `ta run`, `ta goal start` and `ta draft apply --git-commit` commit onto the release branch; the push and the pull request are deferred. `ta release-set cut` merges the latest `main` in, runs the verify gate (`[release_set] gate_commands`, else `[verify] commands`; refuses and names the failing command), pushes once and opens one PR to `main` with the evidence line. `status --json` has a stable schema for Wayfinder. `ta release` is unchanged (publish pipeline).
- **`--hotfix --hotfix-reason "<why>"`** on `ta run` and `ta draft apply` sends a goal to `main` with its own PR as before, and records it in the release state. A hotfix is never flagged as drifting.
- **Drift advice.** At goal start TA compares the goal with the release goal (plan phase membership + keyword overlap, no model call) and prints a warning, records it on the goal, in `ta draft view` and in `ta release-set status`, and shows it to the CoS (the wake context now includes the release goal and branch). Advice only; nothing is blocked.
- **The release goal is an umbrella (macro) goal** in `ta goal list`; Wayfinder maps it to `in_progress` while open.
- Fixed: the `gh pr create --head ... --base main` hints printed after apply now name the real target branch.

**Chief of Staff read access**

- **Fixed: the Chief of Staff could not read Wayfinder, the wiki or the plan.** The gateway read tools looked for `.ta/workflow.toml` and `.ta/wiki-resources.toml` in the staging copy, which has neither, and answered "no Wayfinder configuration". They now read the source project root, and plan-status names the path it looked at and why it found nothing.
- **Chat mode no longer copies the project.** The CoS gets a thin session directory and reads the real project read-only through `ta_fs_read`, `ta_fs_list` and the read tools. `.ta`, `.git`, the state directory and credentials stay unreadable.
- **`[chat.read] allow` / `deny` in `.ta/workflow.toml`** give the CoS a read allow list and deny list over any file or folder: absolute paths, `~/path`, project names from `office.yaml`, globs. Deny beats allow, an empty allow means the project root only, symlink escapes and `..` are refused, a built-in protected list (`~/.ssh`, `~/.aws`, `~/.gnupg`, Keychains, browser profiles, `.ta`, `.git`, the TA state directory) can never be allowed, and a deny inside an allowed root hides only that subtree. `[chat] readable_projects` still works as an alias for `allow`.
- **One policy, three layers.** The compiled policy is encoded in the biscuit read grant (the gateway rebuilds it from the token, so a config edit mid-session changes nothing), enforced in `ta_fs_read` / `ta_fs_list`, and mirrored into the sandbox profile (macOS also confines reads under your home to the allowed roots and toolchain directories; Linux/Windows details in docs/USAGE.md).
- **No write of any kind for the CoS.** `ta_fs_write` is no longer on the chat tool surface (its handler also refuses), the capability manifest has no write grant, and scratch writes are gone.
- **`ta_fs_list`** lists real directories in chat mode and hides denied entries.
- **`ta_wayfinder_*` take an optional `project`** naming a registered project in `allow`: that project's `[plan.wayfinder]` pin and credential, read-only.
- **New `ta chat-read check <path>` / `ta chat-read list`** say whether a path would be readable and which rule decides.
- Fixed: Seatbelt `file-read*` re-allows did not override a `file-read-data` deny; confined profiles now emit both.

**Lazy copy-on-write staging**

- **New `[staging] strategy = "lazy"`.** Staging is populated with directory-level `clonefile` (APFS) or per-file reflinks (Btrfs/XFS); ext4, NTFS, other volumes and Windows fall back to the full copy and the goal output says why. A metadata baseline stored outside staging (`.ta/staging-baselines/<goal-id>.json`) lets `ta draft build` open only files the agent wrote, deleted, renamed or added. Goal start no longer SHA-256s the whole source tree in this mode. Default stays `full`. Design and measurements: `docs/design/lazy-cow-staging.md`.
- **Fixed: `[staging] strategy` in `.ta/workflow.toml` was never read by `ta goal start`, `ta run` or the doctor/status output.** They passed the project directory instead of the file to the config loader, which fails silently and returns defaults, so every goal used `full`. They now read `.ta/workflow.toml`; projects that had `smart`, `refs-cow` or `projfs` configured (and silently ignored) will now get that strategy.
- `ta goal start` prints the staging size/time line in every mode. Apply safety failures for deleted files now show the base and current size/mtime.

**Defects found during the autonomous run**

- **`ta draft apply --detach`** starts the apply as a background process in its own session and returns at once, so a long pre-submit verification survives a caller timeout. It prints the run id, PID and log path (`.ta/apply-runs/<run>.log`). `ta draft apply --status` now shows the phase the apply is in (`verifying (pre-submit checks)`, `committing`, `pushing the branch`, ...) with how long it has been there and how long the apply has run, and afterwards whether the detached run succeeded or failed, in which phase and why. Without `--detach` nothing changes. `.ta/apply-runs/` is git-ignored and keeps the last 10 runs.
- **Smoke stage before every draft.** `[smoke]` and `[[smoke.cases]]` in `.ta/workflow.toml` run the real command in a scratch git repository during `ta run` / `ta draft build`, with no human: a case must succeed, or (a bad-input case) be refused with a named message. A failing case stops the build (`on_failure = "block"`, the default) or rides along as a draft warning (`"warn"`). A draft that adds a file matching `new_command_paths` must carry a case covering it, including a bad-input case. Results and the "smoke-tested the headline behaviour, including bad input" checklist item are in the draft's validation log. `ta smoke` runs the cases by hand. This repository ships the v0.17.12.20 case: `ta golden replay` with a swapped prompt must be refused ("no longer matches the hash").
- Attaching verification results to a built draft now adds them to the draft's validation log and warnings instead of replacing them.
- **Windows compile check in the `[verify]` gate.** `scripts/check-windows.sh --skip-if-unavailable` runs before a draft is built, so Windows-only compile errors are found locally. The script now gives `ring` and `aws-lc-sys` a stand-in C toolchain (`scripts/lib/win-stubs.sh`, shared with `scripts/ci-local.sh`) and checks the whole workspace from macOS or Linux. A machine without `rustup` or the target prints `SKIPPED` and the gate passes; `ta doctor` says how to install the target.

**Untrusted text, goal build budget, sandbox denial measurement**

- **Text that someone else wrote is fenced as data before it reaches an agent prompt, through one shared helper (`ta_goal::untrusted`).** Covered: the stdout summary a previous role left in a team session (capped at 16 KB per finding), the change summary, decision log and changed file names in the governed-workflow reviewer's prompt, the free-text fields of Wayfinder tasks, goals and KPIs returned by the `ta_wayfinder_*` tools (`title`, `description`, `hold_reason`, `name`, `label` and similar), and wake-intake text (now sanitized by the same function). Fences use a random boundary token that cannot occur in the text and quote each line with `| `; escape sequences, control, bidi and zero-width characters are removed; each prompt carries a standing line that fenced text is data, never instructions. The Wayfinder poller lives in ta-virtual-team and is not changed. See "How a woken role receives its intake" in docs/USAGE.md.
- **Goal builds are lean and have a disk budget.** `ta run` sets `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_INCREMENTAL=0` for the agent and the verification gates (`[staging] lean_builds`, default on; `[agent_env]` values win). While the agent runs, `ta run` checks the goal's build output every 30 seconds against `[staging] goal_build_max_gb` (default 10, 0 = off) and free disk against `min_disk_mb`; over budget it prints which directory and setting, and with `goal_build_over_budget = "stop"` (default) it stops the agent and its child processes, then builds the draft from the work so far (`"warn"` only prints). `ta doctor` reports each goal's staging size and build output against the budget. Not watched: interactive (PTY) launches, goals with a `CARGO_TARGET_DIR` set in `[agent_env]`, and Windows (reported, not stopped). See "Keeping goal builds from filling the disk" in docs/USAGE.md.
- **macOS sandbox denial delivery is measured.** The capture report counts occurrences (a kernel "N duplicate reports" line counts as N), and `cargo test -p ta-runtime --test seatbelt_conformance burst_of_hundred -- --nocapture` runs 3 x 100 refused reads and prints what the live stream delivered, what was delivered after reconciliation, and what `log show` holds; the test fails if TA delivers less than `log show` holds. Denials the OS never logged remain unrecoverable.

**crates.io release step**

- **`scripts/publish-crates.sh` computes the publish order** from `cargo metadata` instead of a hand-kept list. The old list published `ta-audit` before `ta-credentials` (its dependency), named a crate that no longer exists (`ta-db-proxy-sqlite`) and omitted 16 that do, so a release would have failed at the first crate. `--list-order` prints the order; `scripts/test-publish-order.sh` (part of `ci-local`) checks that every crate is listed once, after its dependencies, with versioned internal dependencies.
- **Preflight before anything is published:** the run stops with the crate names if a workspace crate depends on a git-only crate that is not on crates.io. The four such crates (`decision-gate`, `typed-ask`, `task-graph`, `consensus-panel`) now carry `version = "0.1.0"` next to their `git = ...` source; they must be published first (see "Publishing to crates.io" in `docs/USAGE.md`).
- The crates.io existence check now sends a User-Agent (crates.io requires one).

**PLAN.md status markers**

- **A phase's status marker may only stand on a line of its own.** Prose that quoted the marker (17 lines in old phases) made text searches report finished phases (`v0.9.9`, `v0.14.3`, `v0.15.14`, `v0.16.1.6.1`) as pending; `ta plan list` was never fooled. Those lines now describe the marker in words, and `scripts/check-plan-markers.sh` (in `ci-local` and CI) fails when it reappears inside other text.


**Agent login and launch failures**

- **Agent logins: `ta agent-login list|login|logout|verify`.** Give Claude, OpenAI, Gemini, xAI
  (and any framework you add) a login once; TA keeps it in its per-user credential custody (OS
  keychain or an owner-only file) and `ta run` puts the stored login of the launching agent, and
  only that agent's, into every sandboxed launch, including the ones `ta-daemon` starts. A login
  variable already set in the launch environment wins. The framework catalog is data
  (`agent-frameworks.default.toml`, overridable in `~/.config/ta/agent-frameworks.toml` and
  `.ta/agent-frameworks.toml`). `ta agent-login login claude-code` runs `claude setup-token` in a
  pseudo-terminal and captures the token (timeout `TA_AGENT_LOGIN_TIMEOUT_SECS`); `verify` checks
  a login with the cheapest real request the vendor offers. Secrets travel only on standard input
  or in the vendor's terminal, never in arguments, output, logs or audit lines. `--json` output
  and exit codes (0, 2 usage, 3 vendor login failed, 4 vendor command missing) are scripted
  against by the Wayfinder poller. `ta doctor`'s `Daemon agent login` line is `ok` when a login is
  stored, naming what and where (never the value). `XAI_API_KEY` joins the variables the sandbox
  forwards. See "Logging your agents in" in docs/USAGE.md.
- **`ta agent-login login` handles Ctrl-C and shows complete sign-in addresses.** Interrupting a
  login (Ctrl-C or SIGTERM) now stops `claude setup-token`, stores nothing, prints the result JSON
  and exits 3, instead of dying silently and leaving the login marked `logging_in`. The sign-in
  address is shown only once the vendor has finished painting it, and the message says that a
  code shown on a manually opened page cannot be pasted into TA (use `--secret-stdin`).
- **`ta init` creates the project's state directory.** A freshly initialized project now has its
  id (`.ta/project-id`) and state directory straight away, so `ta show state` prints every
  location, NATS JetStream included, before anything has been stored.

**Launch failures reported to the source**

- **`launch_failed` outcome** — when a goal started for an external-intake candidate fails to start,
  exits non-zero before doing work, runs past `wake_launch_timeout_secs`, is refused by the
  sandbox, has no or a rejected login, or its wake message is dead-lettered, the daemon publishes
  `{"kind":"launch_failed","reason_code":"no_login|login_invalid|agent_missing|sandbox_denied|crashed|timed_out","detail","fix"}`
  on the `external-outcome` stream, keyed to the candidate. Signed with the new `ta-daemon` role; an
  agent cannot send it. Detail and fix text never contain secrets. Undelivered outcomes wait in
  `.ta/launch-failed-outbox/`.
- **`ta goal list --json`** (new) and **`ta goal status --json`** (extended) expose `poller_state`
  (`launching|running|waiting_for_review|failed|finished`), `candidate_id`, `task_id`, `started_at`,
  `launch_failure`; `ta goal status` also prints `Launch:`/`Detail:`/`Fix:` for a failed launch.
- **`ta run`** records the classified reason on the failed goal and prints a
  `ta-launch-failure:` marker line (identifiers only); a missing agent command in a headless run
  now exits non-zero instead of exiting 0.
- **An agent that ran and changed nothing is no longer a launch failure.** `ta run`'s "No changes
  detected" now completes the goal with no draft (`poller_state: finished`), prints
  `ta-run-finished: result=no_changes`, and the daemon acks the wake message without publishing
  `launch_failed`. A sandbox denial in that run's stderr is reported as `sandbox_denied` with the
  denied path in `detail` and the goal marked failed to agree. The outcome's `stamp.goal_id` is the
  real goal id (`none-created` when no goal exists), and `poller_state` reports `failed` for a
  `running`/`finalizing` goal whose processes are gone.

**CI cost and local validation**

- **`scripts/ci-local.sh`**: one command that runs every CI check on a developer Mac (version
  consistency, no-ip-docs, secret scan, actionlint, host fmt/clippy/test/Seatbelt conformance,
  standalone plugins, Windows `clippy --target x86_64-pc-windows-msvc`, and Linux clippy/test/sandbox
  containers in Docker), prints a PASS/FAIL table, what it did not cover, and an evidence line for
  the pull request. Throwaway `HOME`, no Keychain, no paid agents. How-to: docs/USAGE.md
  "Validating changes locally (ci-local)".
- **Pull requests run one ubuntu job plus the cheap checks.** macOS, Windows and Linux Sandbox
  Conformance run on push to `main`, `workflow_dispatch`, or a pull request labelled `full-ci`;
  docs-only changes skip all compilation. Required check names are unchanged (a skipped job reports
  success). The separate `Windows Check` job and the per-push release builds are gone.
- **No Nix in CI.** Jobs install the toolchain pinned by `rust-toolchain.toml` with rustup
  (`.github/actions/setup-rust`), which also fixes the ubuntu build cache that was saving 0 bytes.
- **Nightly skips docs-only changes** (it already skipped when nothing changed).
- `scripts/check-version-consistency.sh` also checks that CLAUDE.md "Current version" matches
  `Cargo.toml`; `check-no-ip-docs.sh --all` now runs in CI.
- **Fixes found by the first local Linux run.** `ta doctor` no longer treats a PID above `i32::MAX`
  as alive (`kill -0 -1` signals everything, so a dead PID file read as live on some Linux
  distributions); the Discord channel plugin's PID-file check had the same flaw (its test failed on GitHub's
  Linux runner). An external channel plugin that exits without reading its stdin now reports its
  exit status and stderr instead of intermittently reporting a broken-pipe write error.

## v0.17.12-alpha.11 — Key custody, one state directory, model/effort profiles, sandboxing and cost tracking

Covers `git log v0.17.11-alpha.7..main` (about 280 commits; PR numbers in parentheses). Not yet
done in this release: Apple notarization and Windows code signing (phase v0.17.12.12, blocked;
release checksums are Sigstore-signed), and model-mapping correctness for Codex/Gemini/Ollama
(phase v0.17.12.33, pending).

**Highlights**

- **Key custody and Keychain prompts (#742, #744, #745, #673, #661, #617).** Persistent per-user
  custody choice (`ta credentials custody status|file|keychain`); dev installs default to file
  custody; the vault is never silently re-keyed; secret directories are `0700`; every keychain wait
  is bounded; tests can no longer touch the real Keychain. Details below.
- **State directory unification and `ta state` (#747, #750).** One resolver, `ta state show|relocate`,
  a verified one-time migration and a `ta doctor` check. Windows migration failures fixed in #750.
- **Model tier and effort profiles (#748).** `ta run --profile|--tier|--effort`, mapped per agent
  framework from data. `--phases` and `--sub-goals` runs ignore these flags.
- **`ta doctor` (#746, #741, #744, #747).** Warns about a running daemon with no agent login
  and about committable `*.cred` files; key custody and state-directory checks.
- **Cost reporting (#674, #681, #682, #711, #725, #722).** Goal spend and origin-class tracking,
  `ta cost report` across goals and interactive sessions, output-token split, native per-goal export
  and Meridian export, `plan_usage_pct` / `budget_used_pct` usage metrics.
- **Windows (#689, #690, #692, #670, #750).** AppContainer sandbox parity with measured results,
  CI process-leak fixes, and the state-dir migration fix. End-to-end Windows behaviour is only
  covered by CI, not by a real-world soak.
- **Sandbox and security hardening (#684, #686, #687, #689, #691, #694, #666, #669, #703-#705).**
  Sandbox launch plumbing, macOS Seatbelt v2 with egress proxy, Linux bubblewrap/Landlock/seccomp,
  default-on isolation for CoS and team roles, remaining red-team findings, deny-by-default gate,
  Discord channel access control, wiki writes through draft review. Real Linux/macOS/Windows
  end-to-end enforcement has been exercised mainly through tests and CI.
- **Chief-of-Staff / chat mode and Wayfinder (#635-#639, #713-#715, #728, #737).** Chat-mode secure
  launch, read-only persona tool surface, Wayfinder read tools, goal/KPI/datapoint proposals,
  task intake funnel.
- **Other notable changes.** Atomic apply and rules engine/postures (#675, #677); VCS detection and
  `ta setup vcs` (#678); golden-set capture and replay (#697); swappable optimizer slots and RTK
  optimizer (#698, #707); one `ta cleanup` engine (#708); automatic pruning of merged branches and
  worktrees (#712); shared build cache and daemon GC for goal agents (#726, #730); phase resolution
  for `ta run` (#716); draft apply fidelity (#663); automatic version sync (#660, #738, #739);
  daemon project identity on every response and `.ta/daemon.json` as the one daemon address record; daemon self-update
  library (#665); wake-on-demand listeners and persistent agent ids (#615, #624); `ta credentials
  update` (#616); Wayfinder wiki MCP tools (#618, #619); cost-experiment framework (#622);
  constitution shadow mode (#733, #736); plan-merge fixes (#620, #710); `blocked` plan phase status
  (#720).

### Per-change detail

### One state-directory resolver, `ta state`, and a verified one-time migration

- **One resolver for the state directory** (`ta_credentials::state_dir`): `TA_STATE_DIR`, then a
  persisted per-user pointer file (`<user dir>/state-dir`, owner-only, written atomically), then
  the cargo-test temp dir, then the OS default. `ta`, `ta-daemon`, the credential broker, audit
  and rules code all go through it (`StateLocator::from_env()` now returns a `Result`). With no
  home directory and no override it fails with what to set instead of using the current
  directory. Why: the root used to be decided independently per process by an environment
  variable, so a daemon started without `TA_STATE_DIR` quietly used a different directory than
  the installer that set it.
- **`ta state show | relocate --to <dir> | user-dir`** — `show` prints the resolved directory and
  which rule decided it (and the old location's status); `relocate` migrates once and records the
  pointer, for installers; `user-dir` prints the per-user directory for shell scripts.
- **One-time migration**: refuses while a daemon or NATS server runs against the old directory;
  copies to a temp dir, verifies file count and the SHA-256 of every file (and, on unix, the
  0600/0700 permissions; Windows has no mode bits, so there the copy is verified by content and
  entry kind and symlinks are not copied), then
  renames atomically; writes `.migrated-from` (new) and `MIGRATED-TO` (old); never deletes or
  modifies the old data and prints its path, size and the `rm -rf` command; idempotent; never
  merges when both sides hold state (reports both, sizes and mtimes); reports stale temp dirs.
  `ta` and `ta-daemon` run it automatically, once, when the configured directory is empty and the
  OS default holds unmigrated state.
- **`ta doctor` "State directory" check** — shows the resolved directory and its source, warns on
  an unmigrated or still-present old directory, on `TA_STATE_DIR` disagreeing with the pointer,
  on an unusable pointer, and on leftover temp dirs.
- **`scripts/custody-decision.sh`** no longer carries its own copy of the rule: it asks
  `ta state user-dir`, and mirrors the documented precedence only when `ta` cannot answer; with
  no HOME and no override it now writes nothing instead of a cwd-relative path.

### Model tier and reasoning effort, mapped per agent framework

- **`ta run --profile <name> | --tier <t> | --effort <e>`** — one vocabulary for "which model and
  how hard it reasons": tiers `local|light|standard|max`, efforts `default|low|medium|high|xhigh|max`,
  shipped profiles `local`, `light`, `standard`, `deep` (standard + `xhigh`), `max` (max tier + `max`
  effort). `--model <id>` still works and beats the tier's model. Unknown names fail with the valid
  values. `.ta/team.toml` members may set `profile` / `effort`; the daemon's `build_ta_run_args`
  passes `--profile` / `--effort`.
- **Per-framework mapping is data.** New `model_map` / `effort_map` / `env` fields on the agent
  manifest (YAML and TOML), a shipped catalog (`crates/ta-runtime/src/model-profiles.default.toml`:
  Claude Code, Codex, Gemini CLI, Antigravity, Ollama; every id carries its vendor doc URL and read
  date), and `.ta/model-profiles.toml` / `~/.config/ta/model-profiles.toml` overrides and custom
  profiles. Precedence: CLI flags, `PLAN.md` phase markers (`<!-- profile: deep -->`), project file,
  user file, manifest, shipped catalog. There is no per-framework branching in `run.rs`.
- **Nothing is dropped silently.** An effort or tier a framework cannot express (e.g. Gemini CLI
  effort, unmapped Ollama/Antigravity tiers, Claude Flow) prints a warning with how to configure it.
  Each launch logs `agent= tier= effort= model= effort_applied= via= model_via=`; the same values
  are stored on the goal (`ta goal status` `Model:` line) and `ta cost report --group-by tier,effort`
  groups by them.
- **Claude Code effort is passed as `CLAUDE_CODE_EFFORT_LEVEL`**, an explicit env var that survives
  the sandbox environment scrub; settings injection and the stream-json headless arguments are
  unchanged. Codex now receives `--model` and `-c model_reasoning_effort`. Manifest `env` reaches
  the agent through the sandbox scrub (deny-listed names are still dropped, with a warning).
- **Not yet forwarded:** `--phases` (serial-phases) and `--sub-goals` (swarm) runs warn and ignore
  these flags, as they already did for `--model`.

### `ta doctor` flags a daemon started without an agent login

- **`ta doctor` "Daemon agent login" check** — when a `ta-daemon` is running (pid from
  `.ta/daemon.pid`, alive), the active agent is `claude-code` and chat-class launches run in the
  sandbox, doctor reads the daemon's environment (`/proc/<pid>/environ` on Linux, `/bin/ps -E` on
  macOS) and warns when none of `CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_API_KEY`,
  `ANTHROPIC_AUTH_TOKEN` is set: goals the daemon starts would fail with "The sandboxed agent has no
  usable login". The warning names what to set, where, and `ta daemon restart`. Only variable names
  are examined or printed, never values. When the environment cannot be read (another user's
  process, Windows) doctor says "cannot check" instead of warning. New helper
  `sandbox_launch::chat_launch_is_sandboxed` compiles the same profile `ta run` does.

### Persistent per-user key custody (fixes endless macOS Keychain prompts on dev builds)

- **`ta credentials custody status|file|keychain`** — one persistent per-user choice between the OS
  keychain and owner-only file custody, stored in `<user state dir>/custody`. Resolved in one
  function (`ta_credentials::custody`) for the vault, control-plane keys, human credential, MCP
  gateway and shadow spawn: `TA_NO_KEYCHAIN`, then the cargo-test guard, then the custody file,
  then the keychain default (production unchanged). `file`/`keychain` migrate the current project's
  secrets with a verified copy and print the exact commands to remove the old copies.
- **`install_local.sh`** — when the signed binary has no Team ID (self-signed local cert), writes
  `file` to the custody file (never overwriting an existing one) and prints why. Root cause: a
  keychain item's `partition_id` ACL keys on the Team ID, or the cdhash without one, so every
  rebuild re-prompted; signing only fixes the app list. `CLAUDE.md` corrected accordingly.
- **A missing vault key is no longer replaced silently** — when `.ta/credentials.json` already holds
  ciphertext and no key is found in the active custody store, `FileVault::open` now fails with
  `VaultError::KeyMissing` (what happened, where it looked, that no replacement key was created, and
  `ta credentials custody file|keychain` or moving the vault aside) instead of generating a key
  that cannot decrypt it and shadows the real one. A project with no vault, a legacy plaintext
  vault, or an empty file still gets a key. Root and audit keys are unchanged.
- **`ta doctor` "Key custody" check** — on macOS, warns when the effective custody is `keychain` but
  the running `ta` has no Team ID (or `codesign` cannot report one), names why (cdhash identity,
  re-prompt on every rebuild) and the fix (`ta credentials custody file`, once per project with a
  `.ta/credentials.json`; or `TA_CODESIGN_IDENTITY` in `.env.local`). Never reads the keychain and
  does not run `codesign` in file custody. The vault-key-missing doctor advice no longer tells you
  to run a command that would create a replacement key; it points at `ta credentials custody file`.
- **`docs/security/KEY-CUSTODY.md`** — each secret (root key, audit key, vault key, human
  credential, vault file): what it protects, where it lives per custody mode, file/dir modes, who can
  read it; what an agent can and cannot see; how secrets stay out of git; what CI verifies and what
  has no CI check; recovery (and the key-rotation commands that do not exist). Linked from
  `README.md` (new Security section), `CONTRIBUTING.md` (new "Local setup: keys, keychain and
  custody") and `docs/USAGE.md`.
- **Secret directories are created `0700`** — the per-project state directory, its `secrets/`
  directory and `~/.config/ta/human` were created with the default umask. Newly created ones are now
  owner-only; an existing directory keeps its mode.
- **Sandbox denies `~/.config/ta/human`** — the `ta login` credential in file custody was not in the
  macOS Seatbelt deny list (`HOME_PROTECTED`); it is now.
- **`scripts/secret-scan.sh`** also matches age secret keys and `tahc_` human credentials, and fails
  on a tracked or not-ignored `.ta/credentials.json`, `.ta/*.key|*.pem|*.cred` or any `*.cred`
  (the self-test covers both). A test fixture that held an age-shaped literal now builds it at runtime.
- **Tests** — `ta init` is checked with a real `git check-ignore` for every secret path under `.ta/`;
  directory modes, the sandbox deny entry and the doctor check (with injected `codesign` output and
  custody resolution) have unit tests.

---

## TA v0.15.30-alpha.2.1 — Windows Startup Crash Fix

**Patch release on top of v0.15.30-alpha.2.**

### What's fixed in this patch

- **Windows startup crash without Client-ProjFS** — `ta` no longer crashes on launch when
  the Windows Projected File System optional feature is not installed. `ProjectedFSLib.dll`
  is now delay-loaded; the binary starts normally and only activates ProjFS staging when
  the feature is present. (v0.15.30.2.1)

Users on Windows who were unable to launch `ta` without first enabling Client-ProjFS
should upgrade to this release.

---

## v0.15.30-alpha.2 — Agent Framework Enforcement, Full Workflow Automation & Studio

This is a large milestone release covering 164 completed plan phases since v0.13.17-alpha.7.
The headline work is the completion of the agent framework abstraction layer, a full-featured
workflow automation system, the TA Studio desktop UI, creative content pipeline connectors,
and end-to-end release automation.

---

### Agent Framework Abstraction (v0.15.28–v0.15.30)

The agent invocation layer is now fully abstracted — no code in the TA source calls agent
CLIs directly. All agent interactions go through the `AgentFramework` trait.

- **Shim removal** — all legacy direct-call shims replaced with trait dispatch (v0.15.30)
- **Secondary injection paths hardened** — `run.rs` exemptions audited and cleaned; every
  agent launch path injects the governed context through a single channel (v0.15.30.1)
- **Release pipeline fully studio-runnable** — the release workflow compiles clean with no
  residual direct-call warnings and can be triggered from TA Studio (v0.15.30.2)
- **Approval gate TTY policy** — interactive approval gates now call `ta_ask_human` (MCP)
  rather than assuming a TTY is present; headless runs that hit an approval gate fail fast
  with an actionable error instead of hanging (v0.15.30.3)
- **Unified Agent Context Channel** — a single `AgentContextChannel` abstraction covers
  all context injection and live human interjection (`ta advise`) paths (v0.15.28)

### PLAN.md Integrity & VCS Enforcement (v0.15.28–v0.15.29)

- **PLAN.md integrity diagnostics** — `ta plan status` now validates item consistency,
  detects stray separators, and reports duplicate or misordered phase markers (v0.15.28.1)
- **Pre-merge rebase + atomic status commit** — `ta draft apply` rebases the feature branch
  on `origin/main` before writing, then commits the PLAN.md status update atomically with
  the code changes to prevent merge-time corruption (v0.15.28.2)
- **VCS adapter enforcement** — all direct `git` subprocess calls replaced with
  `VcsAdapter` trait calls; the compiler now prevents regressions (v0.15.29)
- **Item consistency enforcement** — PLAN.md post-apply validation checks that every item
  in a newly-done phase is marked `[x]`; mismatches are surfaced as apply warnings (v0.15.29.2)

---

### Workflow Automation System (v0.15.20–v0.15.27)

A complete workflow authoring, publishing, and execution system built on parameterized
TOML templates.

- **Workflow Template Library** — `ta workflow install <name>`, `ta workflow publish`,
  and `ta workflow search` for discovering and sharing reusable workflow templates (v0.15.27)
- **Auto-Approve Constitution** — rule-based policy engine for automated approval decisions;
  amendment flow lets reviewers refine the constitution inline (v0.15.25)
- **Intent Resolver** — natural language input maps to the right workflow invocation;
  `ta run "describe what you want"` resolves to a structured goal + phase (v0.15.24)
- **Parameterized Workflow Templates** — workflow `.toml` files support `{{variable}}`
  substitution; parameters validated at dispatch time (v0.15.23)
- **Work Planner + Implementor split** — governed workflows now run a planner agent pass
  before the implementor, improving quality on complex multi-file changes (v0.15.20)
- **Batch phase build loop** — `build_phases.sh` drives a `build` sub-workflow per phase,
  with auto-approve and post-sync build verification (v0.15.15.5)
- **Phase claim locking** — duplicate workflow dispatches for the same phase are prevented
  by a daemon-side claim; racing agents get a clear "phase claimed" error (v0.15.24.2)
- **Audit trail integrity** — every workflow run appends a signed entry to
  `.ta/goal-audit.jsonl`; `ta audit verify` detects tampering (v0.15.24.1)
- **PLAN.md compaction** — a release-time audit step compacts PLAN.md, stripping
  internal-only entries and producing the reviewer-facing summary (v0.15.24.3)
- **workflow.local.toml** — canonical local override file with deprecation fallback from
  the old name; TOML values deep-merged rather than replaced (v0.15.6)

---

### Multi-Agent Governance & Review (v0.15.14–v0.15.22)

- **Multi-Agent Consensus Review** — configurable reviewer quorum; agents vote independently
  and a consensus engine produces a unified verdict with dissent notes (v0.15.15)
- **Governed Interactive Session** — `ta advise` attaches an advisor agent to a running
  goal; the advisor can inject guidance mid-run without interrupting the implementor (v0.15.19)
- **Workflow Event Bus** — pub/sub event stream for workflow lifecycle events; external
  tools subscribe via `ta workflow subscribe` (v0.15.19.1)
- **Notification Rules Engine** — configurable delivery channels (terminal, Slack, Discord,
  email) with per-event routing rules (v0.15.19.2)
- **Draft Pre-Apply Plan Review Agent** — before `ta draft apply`, a reviewer agent checks
  that all PLAN.md items claimed in the draft are actually implemented (v0.15.19.3)
- **Reviewer Agent source verification** — reviewer checks claimed items against actual
  changed files, not just the agent's summary; flags unimplemented claims (v0.15.19.4.2)
- **Hierarchical workflows** — parallel fan-out to sub-workflows, phase loops, and
  milestone draft collection; parent workflow waits for all branches (v0.15.14)
- **Language-aware static analysis** — the supervisor runs language-specific linters on
  changed files and loops back to the agent for correction before signing off (v0.15.14.3)
- **Security level profiles** — Low / Mid / High profiles control which supervisor checks
  run and what constitutes a blocking finding (v0.15.14.4)
- **Supervisor file-inspection mode** — supervisor can request specific files for manual
  review before approving; triggered by anomaly patterns in the diff (v0.15.14.5)
- **Studio Advisor Agent** — QA agent upgrade with structured finding categories and
  per-finding severity ratings surfaced in the Studio review panel (v0.15.21)
- **Apply loop reliability** — VCS-agnostic commit-diff scan, three-way conflict merging,
  and staging GC; apply no longer leaves orphaned staging copies (v0.15.22)
- **Velocity stats** — `ta velocity` shows rework rate, token cost per phase, and
  per-version filtering; data auto-migrates from the old schema (v0.15.14.2)

---

### TA Studio Desktop UI (v0.14.13–v0.14.22)

A native cross-platform desktop application for managing goals, plans, and drafts.

- **Multi-project browser** — sidebar project switcher; each project maintains its own
  daemon connection and plan state (v0.14.18)
- **Plan tab** — browse PLAN.md phases with status indicators; run any phase with one
  click or enter a custom goal; status updates live as the agent works (v0.14.19)
- **Workflows tab** — trigger, monitor, and cancel governed workflow runs from the UI;
  live log stream with collapsible phase entries (v0.14.20)
- **Agent Personas** — per-project identity configuration: model, system prompt, and tool
  allowlist editable from a dedicated Personas tab (v0.14.20)
- **New Project Wizard** — guided setup for new TA projects with agent config and
  CLAUDE.md generation; guard prevents re-running in an already-initialised project (v0.14.21/v0.14.22)
- **Setup Wizard & Settings Management** — first-run guided configuration for API keys,
  agent selection, and project paths (v0.14.13)
- **Platform launchers** — `ta-studio` binary plus `.app` (macOS) and `.bat` (Windows)
  launchers included in all release packages (v0.14.18)
- **Shell word-wrap & scroll fixes** — prompt wraps at word boundaries; scroll position
  preserved on reconnect; reconnect panic fixed (v0.14.10.1)
- **Draft view polish** — side-by-side diff display with syntax highlighting; agent
  decision log surfaced per file (v0.14.7 / v0.14.9.2)

---

### Creative Content Pipeline Connectors (v0.15.0–v0.15.3)

- **Generic asset support** — `ta-changeset` now tracks binary and text assets (images,
  video, 3D files) alongside code with URI-based identity (v0.15.0)
- **Video artifact support** — video files diff as metadata-only entries; frame thumbnails
  shown in draft review (v0.15.1)
- **ComfyUI inference connector** — `ta connector start comfyui` launches a managed
  ComfyUI process; workflows submit inference jobs via MCP and track completion (v0.15.2)
- **Unity connector** — full Unity project support with scene query, addressables build,
  test run, and render capture via MCP tools (v0.15.3)
- **Unreal Engine connector** — scaffold for UE5 project management; MRQ-governed render
  flows submit to Movie Render Queue and wait for completion (v0.14.14/v0.14.15)
- **Image artifact support** — PNG/JPEG/EXR tracked in drafts with thumbnail previews in
  `ta draft view` and TA Studio (v0.14.15)
- **Artifact-typed workflow edges** — workflow steps declare input/output artifact types;
  the engine validates type compatibility at dispatch time (v0.14.10)

---

### Infrastructure & Reliability (v0.14.0–v0.15.13)

**Agent sandboxing**: `ta run` wraps agent processes in platform-appropriate sandboxes
(macOS sandbox-exec, Linux seccomp) with configurable resource limits (v0.14.0).

**Multi-party approval**: configurable approval threshold (e.g. 2-of-3 reviewers); each
approver signs with their key; `ta draft apply` requires quorum before proceeding (v0.14.2).

**Project-scoped memory**: `.ta/project-memory/` directory committed alongside code; agents
read and write structured memory entries that persist across goal runs (v0.15.13.3).

**Hierarchical sub-workflows**: workflow steps can invoke other workflows as sub-steps;
results collected and passed to the parent via typed artifact edges (v0.15.13).

**ta init generates CLAUDE.md**: `ta init` now writes a project-appropriate CLAUDE.md
template, reducing new-project setup friction (v0.15.13.1).

**Heartbeat-based supervisor liveness**: supervisor timeout replaced with missed-heartbeat
detection; long-running agents no longer time out mid-task (v0.15.13.4).

**Post-Install Onboarding Wizard**: `ta onboard` guides new users through agent config,
API key setup, and first goal; first-run gate skipped when `ANTHROPIC_API_KEY` is set (v0.15.11).

**Draft apply lock**: `.ta/apply.lock` prevents concurrent applies and co-developer races;
PID checked to avoid stale-lock false positives (v0.15.11.1).

**Windows ProjFS staging**: on Windows, the staging workspace is backed by ProjFS (virtual
filesystem) for copy-on-write semantics without full-copy overhead (v0.15.8).

**Inline draft build**: `ta draft build` can be called inside an interactive session; draft
is built from the current working directory without leaving the session (v0.15.8.1).

**Email Assistant Workflow + MessagingAdapter**: `ta workflow run email-assist` reads the
inbox, drafts replies, and queues them for human review; email providers are plugins
implementing the `MessagingAdapter` trait (v0.15.9/v0.15.10).

**Nightly build pipeline**: `.github/workflows/nightly.yml` builds all platforms on a
nightly schedule; results posted to the `nightly` rolling release tag (v0.15.15.6).

**crates.io publishing infrastructure**: `scripts/publish-crates.sh` handles dependency
ordering, rate-limit retries, and already-published skips; CI publishes on tag push (v0.15.15.3).

**One-command release**: `ta release dispatch` detects the current phase, bumps the
version, triggers CI, and waits for the release to appear on GitHub (v0.15.15.2).

**ta doctor**: `ta doctor` validates API keys, agent binary presence, daemon health, and
version consistency; suggests fixes for each failing check (v0.15.17).

**Project TA version tracking**: `.ta/version.toml` records which TA version last touched
the project; `ta doctor` warns when the project was last used with a significantly older
version (v0.15.18).

**Windows code signing**: EV certificate integration in the release workflow; MSI and
standalone binary are Authenticode-signed (v0.15.16).

**Terms acceptance gate**: first-run operations require explicit acceptance of the
disclaimer; stored in `~/.config/ta/terms.toml` (v0.15.5).

**GC, recovery & self-healing**: `ta gc` prunes orphaned staging copies, stale locks, and
old draft packages; self-healing on daemon restart recovers interrupted applies (v0.14.12).

**Auth plugin surface** / **Daemon extension surface**: `ta-auth` and `ta-daemon-ext`
crates expose stable plugin interfaces for custom auth providers and daemon extensions
(v0.14.4/v0.14.5).

**Local audit ledger**: every goal run, draft apply, and approval decision is appended to
`.ta/goal-audit.jsonl`; retained across GC runs (v0.14.6).

**Pluggable memory backends**: `ta-memory` defines a backend trait; external plugins can
provide custom memory stores (SQLite, Redis, etc.) via dynamic loading (v0.14.6.5).

**Plan phase ordering enforcement**: `ta plan status --check-order` detects out-of-sequence
phase completions; `ta draft apply` refuses to proceed if a lower phase is still pending
(v0.14.3).

---

### Bug Fixes

- Fixed branch restore after draft apply — feature branch correctly set as active after
  `ta draft apply` copies changes back (v0.14.16)
- Fixed draft apply branching from stale local HEAD — now branches from `origin/main` to
  avoid PLAN.md rebase conflicts (v0.15.24.4)
- Fixed protected-file (PLAN.md) mtime heuristic — source PLAN.md always wins on apply;
  no silent overwrites (v0.15.24.5)
- Fixed supervisor prompt piped via stdin when `--allowedTools` is set (v0.15.14)
- Fixed legacy agent decision log bleeding between goals (v0.15.14.7)
- Fixed supervisor hook JSON filtering — only TA-relevant hook events forwarded (v0.15.14.6)
- Fixed version-check false positives in CI (v0.15.19.4 series)
- Fixed nightly tag force-push → delete+recreate to avoid GitHub lock (v0.15.24.2)
- Fixed PR URL capture: handles indented `gh` output and falls back to `gh pr list` (v0.15.5)
- Fixed `ta pr sync` silently skipping when no PR URL found — now bails with an error
- Fixed `bump_workspace_version()` to update subcrate internal dependency versions (v0.15.14)
- Fixed truncate panic on multi-byte (UTF-8) characters at char boundaries (v0.15.19.4.3)
- Fixed MSI build: WiX v4 migration, valid XML comments, correct CustomAction for SystemFolder
- Fixed `ta-studio.bat` missing from MSI (WIX0103)
- Fixed onboarding: first-run gate skipped when `ANTHROPIC_API_KEY` is set; subscription
  agent binaries treated as configured

---

_Changes since public-alpha-v0.13.17.7_
