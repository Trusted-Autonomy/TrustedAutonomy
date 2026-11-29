# Claude Code Project Instructions

## Build Environment

Nix provides the Rust toolchain. **Always prefix cargo/just commands with the nix wrapper:**

```bash
export PATH="/nix/var/nix/profiles/default/bin:$HOME/.nix-profile/bin:$PATH"
nix develop --command bash -c "COMMAND_HERE"
```

Or use the helper script for one-liners:
```bash
./dev cargo test --workspace
./dev cargo clippy --workspace --all-targets -- -D warnings
./dev just verify
```

## Testing the Daemon or Poller Locally

**Never run the daemon/poller via a bare `cargo build` + direct `target/debug/ta` invocation.** `ta daemon restart` resolves `ta-daemon` as the sibling of whichever `ta` binary is currently running. A bare `cargo build` produces a fresh, unsigned binary at `target/debug/ta-daemon` on every build, so macOS treats it as a new identity each time and you get a Keychain prompt on every single iteration (see `install_local.sh`'s own header comment for the full explanation, and the custody paragraphs below).

Always use the installed, signed path instead:
```bash
./install_local.sh --debug   # same cargo build underneath, plus install + codesign
ta daemon restart
```
This is the same script real installs use (just a faster debug profile), so the signing step can't silently drift out of sync with a separate fast-loop path the way a second, parallel codesign mechanism could.

**What signing does and does not fix.** A keychain item has two ACL halves. The *app list* (which binaries may read the item) is keyed to the signing identity, and signing with the "Trusted Autonomy Local Dev" certificate fixes that half. The *partition list* (`partition_id`) is keyed to the Team ID, or to `cdhash:<hash>` when the certificate has no Team ID. A self-signed local certificate has no Team ID, so `ta`, `ta-daemon` and the Wayfinder poller are identified by cdhash, and every rebuild or reinstall is a new identity for every item (`trusted-autonomy-vault`, `trusted-autonomy-control-plane` items, the human credential) and re-prompts. Signing alone does not stop the prompts.

**Dev installs default to file custody.** `./install_local.sh` checks the `TeamIdentifier` of the signed binary. If there is none and no `<user state dir>/custody` file exists (default `~/.config/ta/human/custody`), it writes `file` there, so every TA process (CLI, daemon, poller) keeps secrets in owner-only files and never touches the keychain. An existing custody file is never overwritten. If the login keychain already holds Trusted Autonomy secrets, the installer does not switch on its own (that would make TA create replacement keys); it tells you to run `ta credentials custody file`, which copies them with a verified copy first. Check it with `ta credentials custody status`; migrate an existing project with `ta credentials custody file` (verified copy; the old keychain items are left for you to delete, with the exact `security delete-generic-password` commands printed). Precedence: `TA_NO_KEYCHAIN` set, then the cargo-test guard, then the custody file, then the keychain default (production is unchanged).

**To use the keychain on a dev machine**, create your own Apple Development certificate (every developer makes their own; no Team ID is hardcoded anywhere), put its name in `.env.local` as `TA_CODESIGN_IDENTITY`, re-run `./install_local.sh --debug`, then run `ta credentials custody keychain`. A binary with a Team ID has a stable identity across rebuilds, so the prompts stop.

**Test binaries are signed too, but tests never need the keychain.** `.cargo/config.toml` routes every macOS test and `cargo run` binary through `scripts/codesign-runner.sh`, which signs it with the same local identity (identifier `com.trustedautonomy.ta-test`). That fixes only the app-list half, like the installer. Cargo test binaries never touch the real keychain at all (`encryption::keychain_guard_active` forces file custody), and it is a no-op on Linux, CI, and any Mac without the "Trusted Autonomy Local Dev" certificate. To use a differently named certificate, copy `.env.local.example` to `.env.local` (gitignored) and set `TA_CODESIGN_IDENTITY`; the installer, the test runner and the daemon all read it. Linux and Windows have no equivalent yet.

## Verification Before Every Commit

**Validate locally first. CI is the final, cheap confirmation, not the development loop.** GitHub Actions minutes are limited (macOS runners bill 10x, Windows 2x), so a change is proven on this machine before anything is pushed.

1. **Inner loop** while working (fast, nix toolchain):
   ```bash
   ./dev cargo build --workspace
   ./dev cargo test --workspace
   ./dev cargo clippy --workspace --all-targets -- -D warnings
   ./dev cargo fmt --all -- --check
   ```
2. **Before every push, run the one-command CI mirror:** `scripts/ci-local.sh`. It runs every CI check with CI's own commands: version consistency, no-ip-docs, secret scan, actionlint, host (macOS) fmt/clippy/test/Seatbelt conformance/plugins, Windows `clippy --target x86_64-pc-windows-msvc -- -D warnings`, and Linux clippy/test/sandbox-conformance containers in Docker. It prints a PASS/FAIL table, lists what it did NOT cover, and ends with the evidence line `ci-local: all green at <sha> <date>` (printed only when the tree is committed). Paste that line into the PR body. `--quick` (checks + host fmt/clippy) is for the inner loop only; re-runs are incremental (`--clean` frees the caches and Docker volumes). Details: docs/USAGE.md "Validating changes locally (ci-local)".
3. **Composite PRs.** Work is collected into one composite pull request per repo after it is fully vetted locally across platforms. Do not open a pull request per fix, and do not use CI as a test runner.
4. **Never re-push to trigger CI.** Every push to an open PR re-runs it. Fix locally, re-run `scripts/ci-local.sh`, then push once. To re-run a red CI job use the Actions "Re-run failed jobs" button, not an empty commit.
5. **What CI runs (keep it cheap; do not add jobs).** A pull request runs `Version consistency` (seconds) and ONE ubuntu job (`Lint and Test (ubuntu-latest)`: fmt, clippy, test); docs-only pull requests stop after the cheap checks. macOS (`Lint and Test (macos-latest)`), `Windows Build` and `Linux Sandbox Conformance` run for real only on push to `main` (the composite-PR merge), `workflow_dispatch` (`gh workflow run ci.yml --ref <branch>`), or a pull request carrying the `full-ci` label when it is opened or pushed to; otherwise they are skipped (a skipped job reports success, so required check names still resolve). Linux Sandbox Conformance also runs on a PR that touches `crates/ta-runtime`. The nightly builds only when code (not just docs) changed since the last nightly. See the header of `.github/workflows/ci.yml`.

## Git Workflow — One Release Branch, One Pull Request

Never commit directly to `main`. GitHub Actions minutes are limited, so a goal does **not** get its own pull request: a release gets one.

1. **Open the release once** (a human runs this; it is refused in an agent context):
   ```bash
   ta release-set start <name> --goal "<release objective>" [--wayfinder-goal <id>] [--phase <id>...]
   ```
   This creates `release/<name>` from `main`, records the release goal, and makes the release goal an umbrella goal in `ta goal list`. At most one release is open per project.

2. **Every goal commits onto `release/<name>`.** `ta run`, `ta goal start` and `ta draft apply --git-commit` target the release branch automatically while a release is open. Apply commits locally and defers the push; no per-goal PR is opened. `ta release-set status` shows what landed, which goals look off-track, and how far the branch is ahead/behind `main`. Drift advice is advice only; it never blocks.

3. **Cut the release with one PR:**
   ```bash
   ta release-set cut
   ```
   It merges the latest `main` into the release branch, runs the verify gate (refusing, with the exact failing command, if it fails), pushes once and opens ONE PR to `main` titled from the release goal, with the evidence line in the body. Review and merge that PR.

4. **Hotfix exception.** A fix that cannot wait for the release goes to `main` on its own PR: `ta run "..." --hotfix --hotfix-reason "<why>"` and `ta draft apply <id> --hotfix --hotfix-reason "<why>"` (apply it from `main`, not from the release branch). It is recorded as a hotfix in the release state. Without an open release, goals use the configured `[submit.git] target_branch` as before.

5. **Manual work** (not through TA) follows the same shape: commit on `release/<name>`, no PR per change. Use a `fix/` or `feature/` branch + PR only for a hotfix.

`ta release` is the publish pipeline (version, tag, notes); `ta release-set` is the branch workflow above. See docs/USAGE.md "Release Sets".

## Rules

- Never commit directly to `main` — commit onto the open `release/<name>` branch; `main` changes only through the one release PR (or a recorded hotfix PR)
- **Before any `git checkout`, `git commit`, or `git push`**: check for `.ta/apply.lock`. If it exists and the PID inside is alive, a `ta draft apply` is in progress — wait for it to finish before touching the git repo. Doing git operations mid-apply causes "no changes to commit" rollbacks. (v0.15.11.1 will enforce this at the TA level; until then, enforce manually.)
- **After every commit or set of commits, verify the working tree is clean**: run `git status` and confirm "nothing to commit, working tree clean". If there are uncommitted changes (e.g., Cargo.lock after a version bump, .ta/ files after a draft apply, unstaged modifications), commit or restore them before moving on. Never leave main in a dirty state.
- Never disable or skip tests
- **Wait on progress, not on the clock.** When waiting on a long-running operation (build, test run, download, agent, sync), use a progress or idle signal (output, heartbeat, artifact growth) and kill or fail only on lack of progress. A flat timeout is allowed only when no progress signal exists, with the reason in a code comment; an optional high absolute backstop may sit on top.
- Run tests after every code change, before committing
- Always run `cargo fmt --all -- --check` before every `git push`
- Commit in logical working units
- All work stays within ~/development/TrustedAutonomy/
- Use `tempfile::tempdir()` for all test fixtures that need filesystem access
- **Tests must never reach a paid agent.** No test may spawn (directly or through a child `ta`) a real `claude`, `codex`, `ollama`, the installed `meridian` (`meridian summarize-title` spawns a paid `claude --print`; `ta draft apply` calls it), or a real `ta run`/goal launch. The guard is `TA_TEST_NO_EXTERNAL_AGENTS=1`, exported to every cargo run by `.cargo/config.toml` `[env]` and inherited by child processes; code is also blocked under `cfg(test)`. Any new code path that can spawn a paid agent MUST check `ta_goal::external_agents_blocked!()` and refuse with `ta_goal::external_agents::blocked_message(..)`. Tests that need a "fake agent" use a script in a tempdir, never the real binary. Do not run tests with `TA_TEST_NO_EXTERNAL_AGENTS=0`. `apps/ta-cli/tests/no_external_agents.rs` fails if the guard is dropped.
- **Never run interactive TUI commands and capture their output into goal titles, PR titles, or summaries.** Commands like `ta onboard`, `ta shell`, or anything that renders to a terminal produce ANSI escape sequences that corrupt metadata (branch names, PR titles). GitHub enforces a 256-character PR title limit. If you need to test a TUI flow, run it in isolation and do not include its output in any structured field.

## Release Rules

- **Never manually create a GitHub release before CI runs.** Once a tag is used in a published release, GitHub permanently locks that tag — even if you delete the release and the tag. The only recovery is a new tag name. Let the `push: tags: v*` workflow trigger handle release creation.
- **To retrigger a release**: use `workflow_dispatch` with the tag input — do not delete and recreate releases or tags manually.
- **If a release workflow fails after assets uploaded**: the assets may be on a draft release. Check with `gh release view <tag> --json draft,assets`. If all assets are present and `draft: true`, publish it with `gh release edit <tag> --draft=false` rather than rerunning from scratch.
- **Tag naming**: use `v<semver>` for production releases (e.g. `v0.13.0`). The release workflow auto-triggers on `v*` tags. Non-`v*` tags (e.g. `public-alpha-v0.12.8`) require a manual `workflow_dispatch` trigger.

## Deferred Items Policy

Completed phases must not contain open "Remaining (deferred)" lists. When finishing a phase:

1. **Review every planned item** — verify each is done, partially done, or not started.
2. **If an item is not done**, discuss it with the user before closing the phase:
   - Is it still needed?
   - Which future phase should own it?
   - Should it be dropped?
3. **Move items to their target phase** with a one-line note (e.g., `→ v0.11.4`).
4. **Replace the "Remaining" section** with "Deferred items moved/resolved" showing where each item went or that it was completed in another phase.
5. **Never leave unchecked `[ ]` items in a `done` phase.** Every item is either checked `[x]`, moved to a named future phase, or explicitly dropped with rationale.

## Observability Mandate

All outcomes must be **observable** (with details and logging) and **actionable** (user knows what to do next). This applies to every error path, timeout, status message, and user-facing output.

- **Error messages**: Always include what happened, what was being attempted, and what the user can do about it. Never return bare "Error" or "failed" without context.
- **Timeouts**: State which operation timed out, what the timeout duration was, and how to configure it.
- **CLI output**: Commands should confirm what they did, not just succeed silently. Include counts, paths, and IDs where relevant.
- **Daemon/API errors**: Include the command or endpoint, relevant IDs, and suggest next steps.
- **Logging**: Use `tracing::warn`/`tracing::error` for operational issues. Include structured fields (command, duration, path) not just messages.
- **Scripts**: Print what step is running, what binary is being used, and on failure, print the exact command that can be re-run manually.

## Current State

**Current version**: `0.17.12-alpha.11`
- See **PLAN.md** for the canonical development roadmap with per-phase status
- `ta plan list` / `ta plan status` show current progress
- Goals can link to plan phases: `ta run "title" --phase 4b`
- `ta draft apply` auto-updates PLAN.md when a phase completes

## Version Management

**Single source of truth**: `Cargo.toml [workspace.package] version`. Everything else is derived from it.

**Version bumping is automatic.** When `ta draft apply --phase <id>` runs, the system auto-bumps `Cargo.toml`, `CLAUDE.md`, and `.release.toml` to the semver derived from the phase ID. **Agents must NOT manually set the version** — the system is the authority.

Phase ID → semver mapping:
- `v0.15.0` → `0.15.0-alpha`
- `v0.15.13.2` → `0.15.13-alpha.2`

CI (`version-check` job) enforces that `Cargo.toml` and `CLAUDE.md` agree — a mismatch is a build failure.

**Manual override** (release pinning, re-alignment): use `./scripts/bump-version.sh` which updates all locations atomically:
```bash
./scripts/bump-version.sh 0.14.22-rc.5 --last-tag public-alpha-v0.14.22.4
```

`last_release_tag` and `title_suffix` in `.release.toml` are human-controlled via `bump-version.sh` — updated when publishing a release, not on every phase.

   **Anti-regression rule scope**: Agents must not set the version to a value that would skip or re-order plan phases. Human-initiated version changes (e.g., re-aligning after divergence, pinning for a public release) are permitted with an explicit commit message explaining the intent.

4. **`PLAN.md`**: Mark the phase `<!-- status: done -->` (done automatically by `ta draft apply --phase`)
5. **`docs/USAGE.md`**: Update with any new commands, flags, config options, or workflow changes. USAGE.md is the user onboarding guide — write feature documentation as "how to" sections, not version-annotated changelogs. Keep version references out of feature descriptions (use the Roadmap section for version tracking). When adding a new workflow or command, add it to the appropriate section with a clear code example.

Version format: `MAJOR.MINOR.PATCH-alpha` (semver). See `PLAN.md` "Versioning & Release Policy" for the full mapping of phases to versions. Sub-phases use pre-release dot notation: `v0.4.1.2` → `0.4.1-alpha.2`.

### Plan Phase Numbers vs Binary Semver

Plan phase IDs and the binary semver are **the same track** — the version in `Cargo.toml` must always match the last completed plan phase. Sub-phases map as: completing `v0.13.17.2` → set `version = "0.13.17-alpha.2"`; completing `v0.13.17.3` → set `version = "0.13.17-alpha.3"`; completing `v0.14.0` → set `version = "0.14.0-alpha"`.

Semver requires exactly three numeric components (MAJOR.MINOR.PATCH). Four-part plan phases (`v0.13.17.3`) map to three-part semver plus a pre-release identifier (`0.13.17-alpha.3`).

**Resolved divergence**: v0.14.0–v0.14.2 were previously implemented before completing v0.13.17.x, leaving the binary ahead of the plan. This has been corrected: binary is now at `0.13.17-alpha.2` (human-initiated re-alignment, 2026-03-23). Going forward, the version must not advance past the current plan phase.

- Do not start a higher phase (e.g., `v0.14.3`) if lower phases (`v0.13.17.x`) still have `<!-- status: pending -->` markers. A guard for this is planned (`ta plan status --check-order`, v0.14.3).

### Public Release Process (after v0.13.17.3)

```bash
# 1. Verify all v0.13.17.x phases are marked done in PLAN.md
ta plan status

# 2. Pin version for the release
# Edit Cargo.toml [workspace.package]: version = "0.13.17-alpha.3"
# Edit CLAUDE.md: Current version = 0.13.17-alpha.3
git commit -m "chore: pin version to 0.13.17-alpha.3 for public release"

# 3. Build, test, install
./dev cargo test --workspace
./dev cargo build --release --workspace
bash install_local.sh

# 4. Trigger release workflow (creates GitHub release + uploads assets)
git tag public-alpha-v0.13.17.3
git push origin public-alpha-v0.13.17.3

# 5. Re-bump for ongoing development (next plan phase after 0.13.17.3)
# Edit Cargo.toml [workspace.package]: version = "0.13.17-alpha.4"
# Edit CLAUDE.md: Current version = 0.13.17-alpha.4
git commit -m "chore: bump version to 0.13.17-alpha.4 for post-release development"
git push
```

### How It Works (Overlay Flow)
1. `ta goal start "title" --phase 4b` → copies project to `.ta/staging/`
2. `ta run "title" --phase 4b` → creates goal + injects CLAUDE.md (with plan context) + launches agent + builds draft on exit
3. Agent works normally in staging copy — TA is invisible to the agent
4. `ta draft build --latest` → diffs staging vs source → creates draft package with artifacts
5. `ta draft view/approve/deny <id>` → review workflow
6. `ta draft apply <id> --git-commit` → copies changes back to source + updates PLAN.md + optional git commit

### Key Types
- **Artifact.resource_uri**: `"fs://workspace/<path>"` — URI-based identity for all changes
- **PatchSet.target_uri**: Same URI scheme for external resources (gmail://, drive://, etc.)
- **DraftStatus**: Draft → PendingReview → Approved/Denied → Applied/Superseded/Closed
- **GoalRunState**: Created → Configured → Running → PrReady → UnderReview → Approved → Applied → Completed
- **GoalRun.plan_phase**: Optional link to a PLAN.md phase (e.g., "4b")
- **CLAUDE.md injection**: `ta run` prepends TA context + plan progress, saves backup, restores before diff
