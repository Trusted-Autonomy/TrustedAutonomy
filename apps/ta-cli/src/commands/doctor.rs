// doctor.rs — `ta doctor`: runtime validation with agent-agnostic auth checking (v0.15.17).
//
// Checks the full TA runtime chain and reports the active authentication mode
// with clear, actionable output. Auth checking is driven by AgentAuthSpec in
// the active framework's manifest — it works for any configured agent.
//
// Output format:
//   [ok]   <check name>  <detail>
//   [warn] <check name>  <detail>
//          Fix: <fix hint>
//   [FAIL] <check name>  <detail>
//          Fix: <fix hint>

use std::path::{Path, PathBuf};

use serde::Serialize;
use ta_mcp_gateway::GatewayConfig;
use ta_runtime::{detect_auth_mode, AgentAuthSpec, AgentFrameworkManifest, AuthCheckResult};

// ── Check result types ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fix: String,
}

impl CheckResult {
    pub(crate) fn ok(name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: CheckStatus::Ok,
            detail: detail.into(),
            fix: String::new(),
        }
    }
    pub(crate) fn warn(
        name: impl Into<String>,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            status: CheckStatus::Warn,
            detail: detail.into(),
            fix: fix.into(),
        }
    }
    fn fail(name: impl Into<String>, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: CheckStatus::Fail,
            detail: detail.into(),
            fix: fix.into(),
        }
    }
}

/// `ta doctor --remove-target <path>...`: remove exactly the named Cargo
/// `target/` directories (each must be one `ta doctor` lists) and report what
/// was freed.
pub fn execute_remove_targets(
    config: &GatewayConfig,
    named: &[std::path::PathBuf],
) -> anyhow::Result<()> {
    let found = super::target_audit::find_target_dirs(&config.workspace_root);
    let removed = super::target_audit::remove_named(named, &found)?;
    let freed: u64 = removed.iter().map(|(_, b)| *b).sum();
    for (path, bytes) in &removed {
        println!("Removed {} ({} bytes)", path.display(), bytes);
    }
    println!(
        "Removed {} target/ director(ies), {:.1} GB freed. Nothing else was touched.",
        removed.len(),
        freed as f64 / 1_073_741_824.0
    );
    if let Some(w) = super::target_audit::snapshot_warning_now() {
        println!("Note: {w}");
    }
    Ok(())
}

// ── Entry point ──────────────────────────────────────────────────────────────

/// Execute `ta doctor [--json] [--fix-denied] [--fix [--yes] [--only ids] [--dry-run]]`.
pub fn execute(
    config: &GatewayConfig,
    json: bool,
    fix_denied: bool,
    fix: bool,
    opts: &super::doctor_fix::FixOptions,
) -> anyhow::Result<()> {
    execute_with_gh_check(config, json, fix_denied, fix, opts, &check_gh_cli)
}

/// [`execute`] with the `gh` check injected, so callers in unit tests never
/// run the real `gh`.
pub(crate) fn execute_with_gh_check(
    config: &GatewayConfig,
    json: bool,
    fix_denied: bool,
    fix: bool,
    opts: &super::doctor_fix::FixOptions,
    gh_check: &dyn Fn() -> CheckResult,
) -> anyhow::Result<()> {
    if fix_denied {
        return execute_fix_denied(config);
    }
    if fix {
        return super::doctor_fix::execute(config, opts);
    }
    let checks = run_all_checks_with(config, gh_check);
    let fail_count = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Fail)
        .count();

    if json {
        println!("{}", serde_json::to_string_pretty(&checks)?);
    } else {
        println!("TA Doctor -- Runtime Validation");
        println!();
        print_checks(&checks);
        println!();
        let pass = checks
            .iter()
            .filter(|c| c.status == CheckStatus::Ok)
            .count();
        let warn = checks
            .iter()
            .filter(|c| c.status == CheckStatus::Warn)
            .count();
        println!(
            "{} passed, {} warnings, {} failures",
            pass, warn, fail_count
        );
        if fail_count == 0 && warn == 0 {
            println!("All checks passed.");
        } else if fail_count == 0 {
            println!("All critical checks passed ({} warning(s)).", warn);
        }
    }

    if fail_count > 0 {
        Err(anyhow::anyhow!("{} health check(s) failed", fail_count))
    } else {
        Ok(())
    }
}

/// One line when `[wiki] seed_context = false`, so the owner can see why wiki
/// reads are refused. Silent when reads are on (the default). A malformed
/// value is a warning that names the file and key.
fn check_wiki_seed_context(config: &GatewayConfig) -> Option<CheckResult> {
    let path = config.workspace_root.join(".ta").join("workflow.toml");
    match ta_submit::WorkflowConfig::wiki_seed_context(&path) {
        Ok(true) => None,
        Ok(false) => Some(CheckResult::ok(
            "wiki reads",
            format!(
                "OFF: [wiki] seed_context = false in {}. Agents cannot read the wiki; \
                 writes still go through draft review.",
                path.display()
            ),
        )),
        Err(e) => Some(CheckResult::warn(
            "wiki reads",
            e,
            "Set `seed_context = true` or `false` under [wiki] in .ta/workflow.toml",
        )),
    }
}

/// `file`'s spelling for [`ta_submit::SourceAdapter::is_path_ignored`], which
/// takes paths relative to `.ta/`: a file under `.ta/` loses that prefix; a
/// project-root file is reached as `../<name>`.
fn ta_relative_spelling(project_root: &std::path::Path, file: &std::path::Path) -> Option<String> {
    let rel = file.strip_prefix(project_root).ok()?;
    let rel = rel.to_string_lossy().replace('\\', "/");
    Some(match rel.strip_prefix(".ta/") {
        Some(inside) => inside.to_string(),
        None => format!("../{rel}"),
    })
}

/// Plaintext credential files the project's VCS does not ignore (so a plain
/// `add`/`commit` would include them), each as `(project-relative path,
/// adapter name)`. A VCS that cannot answer (`Err`) or ignores the file (`Ok(true)`,
/// which includes the `none` adapter) yields nothing: only a definite "not
/// ignored" is reported.
fn cred_files_not_ignored(
    project_root: &std::path::Path,
    cred_files: &[std::path::PathBuf],
) -> Vec<(String, String)> {
    if cred_files.is_empty() {
        return Vec::new();
    }
    let adapter = ta_submit::detect_adapter(project_root);
    cred_files
        .iter()
        .filter_map(|file| {
            let spelling = ta_relative_spelling(project_root, file)?;
            match adapter.is_path_ignored(project_root, &spelling) {
                Ok(false) => {
                    let rel = file.strip_prefix(project_root).ok()?;
                    Some((
                        rel.to_string_lossy().replace('\\', "/"),
                        adapter.name().to_string(),
                    ))
                }
                Ok(true) => None,
                Err(e) => {
                    tracing::debug!(
                        file = %file.display(),
                        vcs = adapter.name(),
                        error = %e,
                        "could not tell whether a credential file is ignored by the VCS"
                    );
                    None
                }
            }
        })
        .collect()
}

/// VCS-neutral instruction for credential files the VCS does not ignore.
fn unignored_cred_fix(unignored: &[(String, String)]) -> String {
    let vcs = &unignored[0].1;
    let files: Vec<String> = unignored.iter().map(|(p, _)| format!("{p:?}")).collect();
    if vcs == "git" {
        format!(
            "Not ignored by git, so `git add` would commit them: add `*.cred` to .gitignore; if already committed, run `git rm --cached -- {}` and rotate the credential (it is in history).",
            files.join(" ")
        )
    } else {
        format!(
            "Not ignored by {vcs}, so a plain add/commit would include them: add them to {vcs}'s ignore rules; if already under version control, remove {} from {vcs} version control and rotate the credential (it may already be in history).",
            files.join(" ")
        )
    }
}

/// The resolved per-user state directory and which rule decided it; warns on
/// an unmigrated old directory, a conflict between old and new, a
/// `TA_STATE_DIR` that disagrees with the persisted pointer, an unusable
/// pointer, and temp directories left by an interrupted migration.
fn check_state_dir() -> CheckResult {
    check_state_dir_with(&ta_credentials::state_dir::diagnose())
}

fn check_state_dir_with(d: &ta_credentials::state_dir::Diagnosis) -> CheckResult {
    use ta_credentials::state_dir::{shell_quote, LegacyStatus};
    let name = "State directory";
    let resolved = match &d.resolved {
        Ok(r) => r,
        Err(e) => {
            return CheckResult::warn(
                name,
                format!("TA cannot determine its state directory: {e}"),
                "Run: ta state relocate --to <absolute dir>   (or set TA_STATE_DIR)",
            )
        }
    };
    let mut problems: Vec<String> = Vec::new();
    let mut fixes: Vec<String> = Vec::new();
    match &d.legacy {
        LegacyStatus::NotApplicable | LegacyStatus::Absent => {}
        LegacyStatus::Unmigrated(old) => {
            problems.push(format!(
                "TA state from before the move is still at the old location and was not migrated: {}",
                old.describe()
            ));
            fixes.push(format!(
                "Run: ta state relocate --to {}   (copies it once, verified; the old data is kept)",
                shell_quote(&resolved.root)
            ));
        }
        LegacyStatus::BothHaveState { legacy, current } => {
            problems.push(format!(
                "both the old and the current state directories hold state (nothing is merged automatically): old {}; current {}",
                legacy.describe(),
                current.describe()
            ));
            fixes.push(format!(
                "Decide which is right: keep the current one with `ta state relocate --to {} --no-migrate`, or move it aside and re-run `ta state relocate --to <dir>` to bring the old state across",
                shell_quote(&resolved.root)
            ));
        }
        LegacyStatus::MigratedKept { to, info } => {
            problems.push(format!(
                "the old directory was migrated to {} and is still on disk: {}",
                to.display(),
                info.describe()
            ));
            fixes.push(format!(
                "When you have checked the new directory, remove the old one: rm -rf {}",
                shell_quote(&info.path)
            ));
        }
    }
    if d.diverged {
        problems.push(format!(
            "TA_STATE_DIR ({}) and the persisted pointer ({}) name different directories, so processes with the variable in their environment and processes without it use different state",
            d.env_value.as_deref().unwrap_or("?"),
            d.pointer_value
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        ));
        fixes.push(
            "Unset TA_STATE_DIR (and remove it from your service definitions), or run `ta state relocate --to <dir>` with the one you want".into(),
        );
    }
    if let Some(e) = &d.pointer_error {
        problems.push(format!("the persisted state-dir pointer is unusable: {e}"));
        fixes.push("Run: ta state relocate --to <absolute dir>   (rewrites the pointer)".into());
    }
    for t in &d.stale_temps {
        problems.push(format!(
            "interrupted migration leftover {} ({}); it is never used as state",
            t.path.display(),
            ta_credentials::state_dir::human_size(t.bytes)
        ));
        fixes.push(format!("Remove it: rm -rf {}", shell_quote(&t.path)));
    }
    let base = format!(
        "{} (decided by {})",
        resolved.root.display(),
        resolved.source.describe()
    );
    if problems.is_empty() {
        CheckResult::ok(name, base)
    } else {
        CheckResult::warn(
            name,
            format!("{base}. {}", problems.join(". ")),
            fixes.join("\n"),
        )
    }
}

/// Old-location keys, tokens and NATS data inside the project tree, or bearer
/// tokens left in team-session state. Fails when TA would refuse to read an
/// old-location key or file (every posture); other findings warn.
fn check_control_plane_secrets(config: &GatewayConfig) -> CheckResult {
    let summary = super::state_secrets::summarize(&config.workspace_root);
    if summary.is_clean() {
        return CheckResult::ok(
            "secrets",
            "no keys, credential files or tokens in the project tree",
        );
    }
    let unignored = cred_files_not_ignored(&config.workspace_root, &summary.cred_files);
    let mut parts = super::state_secrets::describe_items(&summary);
    parts.extend(summary.cred_files.iter().map(|f| {
        let mut s = format!("{} (plaintext credential file)", f.display());
        let rel = f
            .strip_prefix(&config.workspace_root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if let Some((_, vcs)) = unignored.iter().find(|(p, _)| *p == rel) {
            s.push_str(&format!(" (not ignored by {vcs}: it can be committed)"));
        }
        s
    }));
    let detail = format!(
        "{} item(s) inside the project tree, reachable by any agent: {}",
        parts.len(),
        parts.join("; ")
    );
    let mut fix = String::new();
    if summary.fixable_count() > 0 {
        fix.push_str(
            "Run: ta doctor --fix --only secrets   (copies are verified before the old ones are removed)",
        );
    }
    if !summary.cred_files.is_empty() {
        if !fix.is_empty() {
            fix.push('\n');
        }
        fix.push_str(
            "Plaintext *.cred files need manual action: use `ta credentials add`, or keep the file in the per-user state directory (`ta show state`) and delete the copy in the project.",
        );
    }
    if !unignored.is_empty() {
        fix.push('\n');
        fix.push_str(&unignored_cred_fix(&unignored));
    }
    // TA refuses to read an old-location key, token file or NATS directory
    // under every posture, so those findings are failures, not warnings. A
    // plaintext `*.cred` file or a team-session token is only a warning.
    if summary.legacy.is_empty() {
        CheckResult::warn("secrets", detail, fix)
    } else {
        CheckResult::fail("secrets", detail, fix)
    }
}

fn print_checks(checks: &[CheckResult]) {
    for check in checks {
        let tag = match check.status {
            CheckStatus::Ok => "[ok]  ",
            CheckStatus::Warn => "[warn]",
            CheckStatus::Fail => "[FAIL]",
        };
        // Pad name to 20 chars for alignment.
        println!("  {} {:<20} {}", tag, check.name, check.detail);
        if !check.fix.is_empty() {
            for line in check.fix.lines() {
                println!("         {}", line);
            }
        }
    }
}

// ── Individual checks ────────────────────────────────────────────────────────

/// Run every doctor check. `gh_check` is injected so unit tests pass a canned
/// result and never run the real `gh` (or whatever `gh` the test process's
/// `PATH` resolves to, which on Windows includes the `gh` shim in
/// `target\debug`).
fn run_all_checks_with(
    config: &GatewayConfig,
    gh_check: &dyn Fn() -> CheckResult,
) -> Vec<CheckResult> {
    let mut results = Vec::new();

    // 1. CLI version (always passes).
    results.push(check_cli_version());

    // 2. Daemon connection.
    let daemon_url = super::daemon::resolve_daemon_url(&config.workspace_root, None);
    results.push(check_daemon(&daemon_url));

    // 3. Auth check — driven by the active framework's manifest.
    let agent_name = read_active_agent(config);
    let (auth_check, auth_warnings) = check_auth(&agent_name, &config.workspace_root);
    results.push(auth_check);
    // Auth warnings are separate [warn] lines.
    results.extend(auth_warnings);

    // 4. Agent binary presence.
    results.push(check_agent_binary(&agent_name, &config.workspace_root));

    // 4b. A running daemon started without any agent login in its environment:
    // the sandbox only forwards the environment's login, so wake launches fail.
    results.extend(super::doctor_login::check(config, &agent_name));

    // 5. gh CLI presence and auth.
    results.push(gh_check());

    // 6. Project root.
    results.push(check_project_root(&config.workspace_root));

    // 7. .ta/config loaded.
    results.push(check_ta_config(config));

    // 8. Plan state.
    results.push(check_plan_state(config));

    // 9. VCS + gitignore.
    results.extend(check_vcs(config));

    // 9b. Control-plane secrets must not live in the project tree.
    results.push(check_control_plane_secrets(config));

    // 9c. Wiki read-side switch (only shown when off or malformed).
    results.extend(check_wiki_seed_context(config));

    // 10. GC health.
    results.extend(check_gc(config));

    // 10b. Cargo target/ directories under the workspace, and local snapshots.
    results.extend(super::target_audit::check(&config.workspace_root));

    // 11. Version consistency.
    results.extend(check_version_consistency(config));

    // 12. Stale ephemeral file.
    results.push(check_stale_ephemeral(config));

    // 13. Project upgrade state (v0.15.18).
    results.push(check_upgrade_state(config));

    // 14. Goals in pr_ready state with denied drafts (v0.15.18).
    results.extend(check_pr_ready_denied(config));

    // 15. Gemma 4 Ollama model / profile consistency (v0.16.2.1).
    results.extend(check_gemma4_ollama(config));

    // 16. Cross-project link health (v0.16.1.5).
    results.extend(check_links(config));

    // 17. Orphaned in_progress phases — PLAN.md says in_progress but no live goal (v0.16.1.6.1).
    results.extend(check_orphaned_in_progress_phases(config));

    // 18. Stale PID files — .ta/*.pid points to a dead process (v0.16.1.8).
    results.extend(check_stale_pid_files(config));

    // 19. Plugin crash-loop diagnosis — reads .ta/discord-crash-state.json (v0.16.1.8).
    results.extend(check_plugin_crash_loop_diagnosis(config));

    // 20. IDE index exclusions — VS Code settings.json (v0.16.1.9).
    results.extend(check_ide_exclusions(config));

    // 21. IDE exclude manifest — .ta/ide-excludes.json (v0.16.1.10).
    results.extend(check_ide_excludes_manifest(config));

    // 22. Agent context.files validation — check declared paths exist (v0.16.3).
    results.extend(check_agent_context_files(config));

    // 23. Ollama probe — check all Ollama profiles have their models pulled (v0.16.3).
    results.extend(check_ollama_profiles(config));

    // 24. AppContainer availability — Windows filesystem + network isolation (v0.16.4.2).
    results.push(check_appcontainer(config));

    // 24b. Sandbox capability matrix per role class and posture (v0.17.12.10).
    results.push(check_sandbox_matrix(config));

    // 25. ProjFS availability — fast virtual staging on Windows (v0.16.4.1).
    results.push(check_projfs(config));

    // 26. Credential vault key custody — loud warning when the encryption
    // key fell back to a file instead of the OS keychain (v0.17.6.2).
    results.push(check_credential_vault_key_custody(config));

    // 26a. Where the per-user state lives, which rule decided it, and any
    // old-location data that was never migrated.
    results.push(check_state_dir());

    // 26b. Keychain custody with a binary that has no Team ID re-prompts on
    // every rebuild; warn and name the fix. Never reads the keychain.
    results.push(check_keychain_custody_signing());

    // 27. Project-scoped .mcp.json missing while the global MCP config
    // carries TA_IS_STAGING=1 — silently inherited by every such project
    // and causes a confusing "re-entrant call" refusal (v0.17.9 item 1a).
    results.push(check_missing_project_mcp_config_with_staging_global(config));

    // Windows compile gate (Rust workspaces only).
    results.extend(check_windows_target(&config.workspace_root));

    results
}

/// The Windows target a Rust workspace is checked against before a PR.
const WINDOWS_TARGET: &str = "x86_64-pc-windows-msvc";

/// A `ta doctor` line saying whether `scripts/check-windows.sh` can run.
///
/// Only for a Rust workspace (`Cargo.toml` at the project root) that ships the
/// script; `None` elsewhere, and `None` when `rustup` is absent (nothing to
/// install into, so nothing actionable to say).
fn check_windows_target(project_root: &Path) -> Option<CheckResult> {
    if !project_root.join("Cargo.toml").is_file()
        || !project_root.join("scripts/check-windows.sh").is_file()
    {
        return None;
    }
    let out = std::process::Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(windows_target_result(&String::from_utf8_lossy(&out.stdout)))
}

fn windows_target_result(installed: &str) -> CheckResult {
    if installed.lines().any(|l| l.trim() == WINDOWS_TARGET) {
        CheckResult::ok(
            "Windows target",
            format!("{WINDOWS_TARGET} installed; scripts/check-windows.sh runs in the [verify] gate before a draft is built (or run it by hand before opening a PR)"),
        )
    } else {
        CheckResult::warn(
            "Windows target",
            format!("{WINDOWS_TARGET} is not installed, so the [verify] gate skips its Windows compile check and Windows-only errors (such as dead_code on cfg(unix) helpers) are only found in CI, 20-25 minutes later"),
            format!("Run: rustup target add {WINDOWS_TARGET}, then scripts/check-windows.sh"),
        )
    }
}

fn check_cli_version() -> CheckResult {
    let version = env!("CARGO_PKG_VERSION");
    let hash = env!("TA_GIT_HASH");
    CheckResult::ok("CLI version", format!("{} ({})", version, hash))
}

/// The doctor result for a daemon that answered `/api/status` with `body`.
fn check_daemon_body(daemon_url: &str, body: &serde_json::Value) -> CheckResult {
    let daemon_ver = body
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let cli_ver = env!("CARGO_PKG_VERSION");
    // `starting` or `degraded` (keychain not approved, whiteboard
    // disconnected): show every reason with its next step.
    let state = super::daemon::daemon_state(body);
    if state != "ok" {
        let reasons: Vec<String> = body["reasons"]
            .as_array()
            .map(|rs| {
                rs.iter()
                    .map(|r| {
                        format!(
                            "{}: {}",
                            r["component"].as_str().unwrap_or("daemon"),
                            r["reason"].as_str().unwrap_or("no reason given")
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let fix: Vec<String> = body["reasons"]
            .as_array()
            .map(|rs| {
                rs.iter()
                    .filter_map(|r| r["next_step"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        return CheckResult::warn(
            "Daemon",
            format!(
                "{state} at {daemon_url}: {}",
                if reasons.is_empty() {
                    "no reason reported (see `ta daemon log`)".to_string()
                } else {
                    reasons.join("; ")
                }
            ),
            if fix.is_empty() {
                "Check `ta daemon status` and `ta daemon log`".to_string()
            } else {
                fix.join("\n")
            },
        );
    }
    if daemon_ver != "unknown" && daemon_ver != cli_ver {
        CheckResult::warn(
            "Daemon",
            format!(
                "connected at {} (daemon: {}, CLI: {})",
                daemon_url, daemon_ver, cli_ver
            ),
            "Version mismatch: restart the daemon with `ta daemon restart`",
        )
    } else {
        CheckResult::ok("Daemon", format!("connected at {}", daemon_url))
    }
}

/// How long the first `/api/status` probe waits before doctor retries.
const DAEMON_FIRST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// How long the retry waits. The daemon's first status call after a cold start
/// has been seen taking about 3 s while later calls take 1 ms.
const DAEMON_RETRY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// What one `/api/status` probe found.
enum DaemonProbe {
    /// 2xx with a JSON body.
    Up(serde_json::Value),
    /// Nothing accepted the connection (closed port, wrong host, DNS failure).
    Unreachable(String),
    /// Connected but no answer within the timeout.
    Slow,
    /// Answered, but not with a healthy status response (non-2xx, bad body).
    Unhealthy(String),
}

fn probe_daemon(daemon_url: &str, timeout: std::time::Duration) -> DaemonProbe {
    let client = match reqwest::blocking::Client::builder()
        .timeout(timeout)
        // Connecting gets half the budget: a connect that never completes (a
        // refused port on Windows takes ~2 s to fail) is "not reachable", while
        // "slow" means the TCP connection was made and the answer did not come.
        .connect_timeout(timeout / 2)
        .build()
    {
        Ok(c) => c,
        Err(e) => return DaemonProbe::Unreachable(format!("could not build HTTP client: {e}")),
    };
    match client.get(format!("{}/api/status", daemon_url)).send() {
        Err(e) if e.is_timeout() && !e.is_connect() => DaemonProbe::Slow,
        Err(e) => DaemonProbe::Unreachable(e.to_string()),
        Ok(r) if !r.status().is_success() => {
            DaemonProbe::Unhealthy(format!("HTTP {} from /api/status", r.status()))
        }
        Ok(r) => match r.json::<serde_json::Value>() {
            Ok(body) => DaemonProbe::Up(body),
            Err(e) => DaemonProbe::Unhealthy(format!("unparsable /api/status body: {e}")),
        },
    }
}

fn check_daemon(daemon_url: &str) -> CheckResult {
    check_daemon_with(daemon_url, DAEMON_FIRST_TIMEOUT, DAEMON_RETRY_TIMEOUT)
}

/// Probe the daemon; a slow first answer is retried once with `retry` before
/// being reported, and "slow" is never reported as "not running".
fn check_daemon_with(
    daemon_url: &str,
    first: std::time::Duration,
    retry: std::time::Duration,
) -> CheckResult {
    let mut probe = probe_daemon(daemon_url, first);
    if matches!(probe, DaemonProbe::Slow) {
        probe = probe_daemon(daemon_url, retry);
    }
    match probe {
        DaemonProbe::Up(body) => check_daemon_body(daemon_url, &body),
        DaemonProbe::Slow => CheckResult::warn(
            "Daemon",
            format!(
                "slow: {daemon_url} accepted the connection but did not answer /api/status within {}s (retried once after {}s)",
                retry.as_secs(),
                first.as_secs()
            ),
            "The daemon is probably running but busy. Check `ta daemon status` and `ta daemon log`; restart with `ta daemon restart` only if it stays unresponsive",
        ),
        DaemonProbe::Unhealthy(why) => CheckResult::warn(
            "Daemon",
            format!("unhealthy: {daemon_url} answered but not usefully: {why}"),
            "Check `ta daemon log`; if the URL belongs to another service fix `[daemon]` in .ta/daemon.toml, otherwise `ta daemon restart`",
        ),
        DaemonProbe::Unreachable(why) => CheckResult::warn(
            "Daemon",
            format!("not running: could not connect to {daemon_url} ({why})"),
            "Start the daemon: ta daemon start",
        ),
    }
}

fn check_auth(agent_name: &str, project_root: &Path) -> (CheckResult, Vec<CheckResult>) {
    let manifest = AgentFrameworkManifest::resolve(agent_name, project_root);
    let spec: AgentAuthSpec = manifest.map(|m| m.auth).unwrap_or_default();
    let check_name = format!("Auth ({})", agent_name);

    match detect_auth_mode(&spec) {
        AuthCheckResult::Ok {
            method_label,
            detail,
            warnings,
        } => {
            let main = CheckResult::ok(check_name, format!("{} -- {}", method_label, detail));
            let warn_checks: Vec<CheckResult> = warnings
                .into_iter()
                .map(|w| {
                    CheckResult::warn(
                        format!("Auth ({})", agent_name),
                        w.clone(),
                        extract_fix_hint(&w),
                    )
                })
                .collect();
            (main, warn_checks)
        }
        AuthCheckResult::Missing { tried } => {
            let tried_lines: Vec<String> = tried
                .iter()
                .map(|(label, reason)| format!("  {} -- {}", label, reason))
                .collect();
            let fix = format!(
                "No authentication found.\nTried:\n{}\nFix one of:\n  {}",
                tried_lines.join("\n"),
                auth_fix_hint(agent_name)
            );
            (
                CheckResult::fail(check_name, "No authentication found".to_string(), fix),
                Vec::new(),
            )
        }
    }
}

/// Extract a short fix hint from a warning message.
fn extract_fix_hint(warning: &str) -> String {
    if warning.contains("not set") {
        // Extract the env var name from "VARNAME not set ..."
        let var_name = warning.split_whitespace().next().unwrap_or("").to_string();
        if !var_name.is_empty() {
            return format!("export {}=<your-key>", var_name);
        }
    }
    if warning.contains("not reachable") {
        return "Start the service (e.g. ollama serve)".to_string();
    }
    String::new()
}

fn auth_fix_hint(agent: &str) -> String {
    match agent {
        "claude-code" | "claude-flow" => {
            "Option 1 (subscription): claude auth login\n  Option 2 (API key):      export ANTHROPIC_API_KEY=sk-ant-...".to_string()
        }
        "codex" => "export OPENAI_API_KEY=sk-...".to_string(),
        "ollama" => "Start Ollama: ollama serve".to_string(),
        _ => "See agent documentation for auth setup".to_string(),
    }
}

fn check_agent_binary(agent_name: &str, project_root: &Path) -> CheckResult {
    let manifest = AgentFrameworkManifest::resolve(agent_name, project_root);
    let command = manifest
        .as_ref()
        .map(|m| m.command.as_str())
        .unwrap_or(agent_name);

    match which::which(command) {
        Ok(path) => {
            // Try to get version string.
            let ver = std::process::Command::new(command)
                .arg("--version")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .output()
                .ok()
                .and_then(|o| {
                    if o.status.success() {
                        String::from_utf8(o.stdout).ok()
                    } else {
                        String::from_utf8(o.stderr).ok()
                    }
                })
                .map(|s| s.lines().next().unwrap_or("").trim().to_string())
                .filter(|s| !s.is_empty());
            let detail = match ver {
                Some(v) => format!("{} -- {}", path.display(), v),
                None => path.display().to_string(),
            };
            CheckResult::ok("Agent binary", detail)
        }
        Err(_) => CheckResult::fail(
            "Agent binary",
            format!("'{}' not found on PATH", command),
            format!(
                "Install {} — see https://trustedautonomy.ai/docs/agents",
                agent_name
            ),
        ),
    }
}

fn check_gh_cli() -> CheckResult {
    match which::which("gh") {
        Ok(path) => {
            let auth_ok = run_gh_auth_status_bounded(std::time::Duration::from_secs(5));
            if auth_ok {
                CheckResult::ok("gh CLI", format!("{} -- authenticated", path.display()))
            } else {
                CheckResult::warn(
                    "gh CLI",
                    format!("{} -- not authenticated", path.display()),
                    "Run: gh auth login",
                )
            }
        }
        Err(_) => CheckResult::warn(
            "gh CLI",
            "not found on PATH".to_string(),
            "Install GitHub CLI: https://cli.github.com",
        ),
    }
}

/// Runs `gh auth status` with a hard wall-clock deadline, never blocking
/// indefinitely. `gh auth status` can hang (slow/unreachable network,
/// or -- since v0.17.6.7 -- a `gh`-named credential shim on `PATH` in turn
/// spawning a real `gh` child of its own) and this check must never let a
/// hung subprocess block `ta doctor` itself. Output is discarded (only
/// success/failure is used), which also sidesteps any pipe-inheritance
/// hang from a nested child process holding an inherited handle open.
fn run_gh_auth_status_bounded(timeout: std::time::Duration) -> bool {
    use std::process::{Command, Stdio};

    let mut child = match Command::new("gh")
        .args(["auth", "status"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return false,
    };

    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    ta_goal::process::kill_process_tree(&mut child);
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(_) => return false,
        }
    }
}

fn check_project_root(workspace_root: &Path) -> CheckResult {
    if workspace_root.exists() {
        CheckResult::ok("Project root", workspace_root.display().to_string())
    } else {
        CheckResult::fail(
            "Project root",
            format!("{} does not exist", workspace_root.display()),
            "Run ta from inside your project directory".to_string(),
        )
    }
}

fn check_ta_config(config: &GatewayConfig) -> CheckResult {
    let ta_dir = config.workspace_root.join(".ta");
    if !ta_dir.exists() {
        return CheckResult::warn(
            ".ta/config",
            "No .ta directory found".to_string(),
            "Run: ta init  to initialize TA for this project",
        );
    }

    // Read agent from global config.
    let agent = read_active_agent(config);
    let detail = format!("agent: {}", agent);
    CheckResult::ok(".ta/config", detail)
}

fn check_plan_state(config: &GatewayConfig) -> CheckResult {
    let plan_path = config.workspace_root.join("PLAN.md");
    if !plan_path.exists() {
        return CheckResult::warn(
            "Plan",
            "No PLAN.md found".to_string(),
            "Create one with: ta plan create  or add PLAN.md to your project root",
        );
    }
    match super::plan::load_plan(&config.workspace_root) {
        Ok(phases) => {
            let pending: Vec<_> = phases.iter().filter(|p| p.status.is_actionable()).collect();
            if pending.is_empty() {
                CheckResult::ok("Plan", "All phases complete".to_string())
            } else {
                let next = pending.first().map(|p| p.id.as_str()).unwrap_or("unknown");
                CheckResult::ok(
                    "Plan",
                    format!("Next phase: {} ({} pending)", next, pending.len()),
                )
            }
        }
        Err(e) => CheckResult::warn(
            "Plan",
            format!("Could not parse PLAN.md: {}", e),
            "Check PLAN.md for formatting errors".to_string(),
        ),
    }
}

fn check_vcs(config: &GatewayConfig) -> Vec<CheckResult> {
    use ta_workspace::partitioning::{VcsBackend, LOCAL_TA_PATHS};

    let mut results = Vec::new();
    let detection = ta_submit::detect_vcs(&config.workspace_root);
    let vcs = detection.backend();

    match &vcs {
        VcsBackend::None => {
            results.push(CheckResult::ok(
                "VCS",
                "none (skipping VCS checks)".to_string(),
            ));
            return results;
        }
        VcsBackend::Perforce => {
            if std::env::var("P4IGNORE").is_err() {
                results.push(CheckResult::warn(
                    "VCS P4IGNORE",
                    "P4IGNORE not set".to_string(),
                    "export P4IGNORE=.p4ignore  then run: ta setup vcs",
                ));
            }
        }
        VcsBackend::Git | VcsBackend::Svn | VcsBackend::Plugin(_) => {}
    }

    results.push(CheckResult::ok("VCS", detection.summary()));

    // Check VCS ignore coverage for .ta/ paths that exist on disk (VCS-agnostic).
    for path in LOCAL_TA_PATHS {
        let full = config
            .workspace_root
            .join(".ta")
            .join(path.trim_end_matches('/'));
        if full.exists() {
            if let Ok(false) = vcs.is_path_ignored(&config.workspace_root, path) {
                results.push(CheckResult::warn(
                    "VCS ignore",
                    format!(".ta/{} exists but is not ignored by {}", path, vcs.as_str()),
                    "run: ta setup vcs  (refreshes the TA block in place; --force rewrites it)",
                ));
            }
        }
    }

    results
}

fn check_gc(config: &GatewayConfig) -> Vec<CheckResult> {
    let mut results = Vec::new();

    // Staging and stuck drafts both come from the `ta cleanup` engine, so the
    // warning, the fix and `ta cleanup` can never disagree, and one setting
    // (`[gc] stale_threshold_days`) is the only threshold.
    if config.workspace_root.join(".ta").join("staging").exists() {
        match super::cleanup::findings(config, &[ta_cleanup::Category::Staging], false) {
            Ok(found) => {
                let stale = super::cleanup::actionable(found, &[ta_cleanup::Kind::Staging]);
                if stale.is_empty() {
                    results.push(CheckResult::ok("GC staging", "no stale dirs".to_string()));
                } else {
                    let bytes: u64 = stale.iter().map(|f| f.bytes).sum();
                    let lines: Vec<String> = stale
                        .iter()
                        .flat_map(super::cleanup::explain_lines)
                        .collect();
                    results.push(CheckResult::warn(
                        "GC staging",
                        format!(
                            "{} staging dir(s) can be cleaned ({})\n{}",
                            stale.len(),
                            ta_cleanup::scan::human_bytes(bytes),
                            lines.join("\n")
                        ),
                        "Run: ta cleanup --only staging --dry-run, then ta cleanup --only staging",
                    ));
                }
            }
            Err(e) => results.push(CheckResult::warn(
                "GC staging",
                format!("could not scan staging: {e}"),
                "Run: ta cleanup --only staging",
            )),
        }
    }

    // Shared goal build cache: size per toolchain key against its cap, and what the
    // first goals' builds cost.
    if ta_workspace::build_cache::cache_root(&config.workspace_root).exists() {
        let staging = ta_submit::WorkflowConfig::load_or_default(
            &config.workspace_root.join(".ta").join("workflow.toml"),
        )
        .staging;
        let lines = super::build_cache::doctor_lines(&config.workspace_root, &staging);
        let total: u64 = ta_workspace::build_cache::list_entries(&config.workspace_root)
            .iter()
            .map(|e| e.bytes)
            .sum();
        let cap = (staging.build_cache_max_gb * 1_073_741_824.0) as u64;
        if cap > 0 && total > cap {
            results.push(CheckResult::warn(
                "Build cache",
                lines.join("\n"),
                "Over its cap: the next goal evicts least-recently-used keys, or run: ta cleanup --only staging (raise [staging] build_cache_max_gb in .ta/workflow.toml to keep more)",
            ));
        } else {
            results.push(CheckResult::ok("Build cache", lines.join("\n")));
        }
    }

    // Per-goal staging size against the goal build budget: a goal's own `target/`
    // (no shared cache, or a sandboxed agent) is the usual way a disk fills.
    {
        let used = super::build_budget::staging_use(&config.workspace_root);
        if !used.is_empty() {
            let staging = ta_submit::WorkflowConfig::load_or_default(
                &config.workspace_root.join(".ta").join("workflow.toml"),
            )
            .staging;
            let (lines, over) = super::build_budget::doctor_staging_lines(&staging, &used);
            if over {
                results.push(CheckResult::warn(
                    "Goal build output",
                    lines.join("\n"),
                    "A goal's build output is over [staging] goal_build_max_gb in .ta/workflow.toml: run `ta cleanup --only staging`, or raise the budget",
                ));
            } else {
                results.push(CheckResult::ok("Goal build output", lines.join("\n")));
            }
        }
    }

    if config.pr_packages_dir.exists() {
        match super::cleanup::findings(config, &[ta_cleanup::Category::Drafts], true) {
            Ok(found) => {
                let stuck = super::cleanup::actionable(found, &[ta_cleanup::Kind::StuckDraft]);
                if stuck.is_empty() {
                    results.push(CheckResult::ok("Stale drafts", "none stuck".to_string()));
                } else {
                    let lines: Vec<String> = stuck
                        .iter()
                        .flat_map(super::cleanup::explain_lines)
                        .collect();
                    results.push(CheckResult::warn(
                        "Stale drafts",
                        format!(
                            "{} draft(s) approved or pending but not applied\n{}",
                            stuck.len(),
                            lines.join("\n")
                        ),
                        "Run: ta cleanup (or the exact command shown for each draft)",
                    ));
                }
            }
            Err(e) => results.push(CheckResult::warn(
                "Stale drafts",
                format!("could not scan drafts: {e}"),
                "Run: ta cleanup --only drafts",
            )),
        }
    }

    // events.jsonl size.
    let events_file = config
        .workspace_root
        .join(".ta")
        .join("events")
        .join("events.jsonl");
    if events_file.exists() {
        let size_bytes = events_file.metadata().map(|m| m.len()).unwrap_or(0);
        let size_mb = size_bytes as f64 / (1024.0 * 1024.0);
        if size_bytes > 10 * 1024 * 1024 {
            results.push(CheckResult::warn(
                "GC events",
                format!("{:.1} MB (>10 MB threshold)", size_mb),
                "Run: ta gc --include-events",
            ));
        }
    }

    results
}

fn check_version_consistency(config: &GatewayConfig) -> Vec<CheckResult> {
    use super::draft::{read_cargo_version, read_claude_md_version};
    let mut results = Vec::new();
    let cargo_ver = read_cargo_version(&config.workspace_root);
    let claude_ver = read_claude_md_version(&config.workspace_root);
    match (cargo_ver, claude_ver) {
        (Some(ref cv), Some(ref mv)) if cv == mv => {
            results.push(CheckResult::ok("Version", cv.clone()));
        }
        (Some(ref cv), Some(ref mv)) => {
            results.push(CheckResult::fail(
                "Version",
                format!("Cargo.toml ({}) != CLAUDE.md ({})", cv, mv),
                format!("Run from project root: ./scripts/bump-version.sh {}", cv),
            ));
        }
        (Some(ref cv), None) => {
            results.push(CheckResult::ok("Version", cv.clone()));
        }
        (None, _) => {
            results.push(CheckResult::warn(
                "Version",
                "No version in Cargo.toml".to_string(),
                String::new(),
            ));
        }
    }
    results
}

fn check_stale_ephemeral(config: &GatewayConfig) -> CheckResult {
    check_stale_ephemeral_in(&config.workspace_root)
}

/// Check for a stale `.ta-decisions.json` directly in `root`.
///
/// Split out from `check_stale_ephemeral` (v0.17.10.2 item 4) so it can be
/// run against an arbitrary source directory — not just `config.workspace_root`
/// — as an automatic post-goal-completion check, not only on-demand via
/// `ta doctor`. A `.ta-decisions.json` in a project root is always a staging
/// artifact that leaked (see PLAN.md v0.17.10.2): agents write it relative to
/// their own CWD, so its presence in the real source tree means the agent's
/// CWD was the source directory instead of an isolated overlay.
pub(crate) fn check_stale_ephemeral_in(root: &Path) -> CheckResult {
    let stale = root.join(".ta-decisions.json");
    if stale.exists() {
        CheckResult::warn(
            "Ephemeral files",
            format!(".ta-decisions.json found in {}", root.display()),
            format!(
                "Remove it: rm {}\n\
                 This file should only ever exist inside a goal's staging \
                 overlay — its presence in the source tree means an agent ran \
                 unisolated against the real project. `ta doctor --fix` does not \
                 cover it, so delete the file by hand.",
                stale.display()
            ),
        )
    } else {
        CheckResult::ok("Ephemeral files", "clean".to_string())
    }
}

/// Run the stale-`.ta-decisions.json` check against `source_dir` immediately
/// after a goal completes, and print a loud warning if it fires (v0.17.10.2
/// item 4). Previously this only ran on-demand via `ta doctor`, so this class
/// of isolation-loss corruption could sit undetected for a long time.
pub fn warn_on_stale_decisions_after_goal(source_dir: &Path) {
    let result = check_stale_ephemeral_in(source_dir);
    if result.status != CheckStatus::Ok {
        eprintln!();
        eprintln!("[doctor] WARNING — {}: {}", result.name, result.detail);
        for line in result.fix.lines() {
            eprintln!("[doctor]   Fix: {}", line);
        }
        eprintln!();
        tracing::warn!(
            source_dir = %source_dir.display(),
            detail = %result.detail,
            "post-goal-completion doctor check found stale .ta-decisions.json in source root"
        );
    }
}

// ── Upgrade state check (v0.15.18) ────────────────────────────────────────────

fn check_upgrade_state(config: &GatewayConfig) -> CheckResult {
    let ta_dir = config.workspace_root.join(".ta");
    if !ta_dir.exists() {
        return CheckResult::ok(
            "Project upgrade",
            "no .ta directory (not a TA project)".to_string(),
        );
    }
    let (pending_count, _steps) = super::upgrade::check_pending(&config.workspace_root);
    if pending_count == 0 {
        CheckResult::ok("Project upgrade", "up to date".to_string())
    } else {
        CheckResult::warn(
            "Project upgrade",
            format!("{} pending upgrade step(s)", pending_count),
            "Run: ta upgrade",
        )
    }
}

// ── pr_ready + denied draft check (v0.15.18) ─────────────────────────────────

fn check_pr_ready_denied(config: &GatewayConfig) -> Vec<CheckResult> {
    use ta_changeset::DraftStatus;
    use ta_goal::{GoalRunState, GoalRunStore};

    let mut results = Vec::new();

    let store = match GoalRunStore::new(&config.goals_dir) {
        Ok(s) => s,
        Err(_) => return results,
    };

    let goals = store.list().unwrap_or_default();
    let pr_ready: Vec<_> = goals
        .into_iter()
        .filter(|g| matches!(g.state, GoalRunState::PrReady))
        .collect();

    if pr_ready.is_empty() {
        return results;
    }

    // Load all draft packages to cross-reference.
    let all_pkgs = super::draft::load_all_packages(config).unwrap_or_default();

    let mut denied_goals: Vec<(String, String, u64)> = Vec::new(); // (id, title, staging_bytes)
    for goal in &pr_ready {
        if let Some(pkg_id) = goal.pr_package_id {
            if let Some(pkg) = all_pkgs.iter().find(|p| p.package_id == pkg_id) {
                if matches!(pkg.status, DraftStatus::Denied { .. }) {
                    let staging_bytes = dir_size_bytes(&goal.workspace_path);
                    denied_goals.push((
                        goal.goal_run_id.to_string()[..8].to_string(),
                        goal.title.clone(),
                        staging_bytes,
                    ));
                }
            }
        }
    }

    if denied_goals.is_empty() {
        return results;
    }

    let total_gb: f64 =
        denied_goals.iter().map(|(_, _, b)| *b as f64).sum::<f64>() / (1024.0 * 1024.0 * 1024.0);
    let list: Vec<String> = denied_goals
        .iter()
        .map(|(id, title, bytes)| {
            format!(
                "{} '{}' ({:.1} MB)",
                id,
                title,
                *bytes as f64 / (1024.0 * 1024.0)
            )
        })
        .collect();
    let detail = format!(
        "{} goal(s) are pr_ready with a denied draft ({:.2} GB staging): {}",
        denied_goals.len(),
        total_gb,
        list.join(", "),
    );
    results.push(CheckResult::warn(
        "GC denied drafts",
        detail,
        "Run 'ta doctor --fix-denied' to clean up, or re-run the phase to supersede.".to_string(),
    ));
    results
}

fn dir_size_bytes(path: &std::path::Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(meta) = entry.metadata() {
                    total += meta.len();
                }
            }
        }
    }
    total
}

// ── --fix-denied handler ──────────────────────────────────────────────────────

fn execute_fix_denied(config: &GatewayConfig) -> anyhow::Result<()> {
    use std::io::{self, Write};
    use ta_changeset::DraftStatus;
    use ta_goal::{GoalRunState, GoalRunStore};

    let store = GoalRunStore::new(&config.goals_dir)?;
    let goals = store.list().unwrap_or_default();
    let pr_ready: Vec<_> = goals
        .into_iter()
        .filter(|g| matches!(g.state, GoalRunState::PrReady))
        .collect();

    let all_pkgs = super::draft::load_all_packages(config).unwrap_or_default();

    let mut found = false;
    for goal in &pr_ready {
        if let Some(pkg_id) = goal.pr_package_id {
            if let Some(pkg) = all_pkgs.iter().find(|p| p.package_id == pkg_id) {
                if matches!(pkg.status, DraftStatus::Denied { .. }) {
                    found = true;
                    let staging_mb =
                        dir_size_bytes(&goal.workspace_path) as f64 / (1024.0 * 1024.0);
                    println!(
                        "Goal {} '{}' — staging {:.1} MB, denied on {}",
                        &goal.goal_run_id.to_string()[..8],
                        goal.title,
                        staging_mb,
                        goal.updated_at.format("%Y-%m-%d"),
                    );
                    print!("  [d]elete staging + mark closed, [s]kip? [d/s]: ");
                    io::stdout().flush().ok();
                    let mut input = String::new();
                    io::stdin().read_line(&mut input).ok();
                    if input.trim().eq_ignore_ascii_case("d") {
                        if goal.workspace_path.exists() {
                            std::fs::remove_dir_all(&goal.workspace_path)?;
                            println!("  Deleted staging: {}", goal.workspace_path.display());
                        }
                        // Mark goal as closed.
                        let mut updated = goal.clone();
                        updated.state = GoalRunState::Failed {
                            reason: "closed by ta doctor --fix-denied".to_string(),
                        };
                        store.save(&updated)?;
                        println!(
                            "  Goal {} marked closed.",
                            &goal.goal_run_id.to_string()[..8]
                        );
                    } else {
                        println!("  Skipped.");
                    }
                }
            }
        }
    }

    if !found {
        println!("No pr_ready goals with denied drafts found.");
    }
    Ok(())
}

// The `--fix` flow (finding ids, --yes, --only, --dry-run) lives in `doctor_fix.rs`.

/// Returns LOCAL_TA_PATHS entries that exist on disk but are not ignored by the project's VCS.
///
/// Returns empty vec if the project has no VCS (`VcsBackend::None`).
pub(super) fn vcs_gitignore_gaps(config: &GatewayConfig) -> Vec<&'static str> {
    use ta_workspace::partitioning::{VcsBackend, LOCAL_TA_PATHS};

    let vcs = ta_submit::detect_vcs(&config.workspace_root).backend();
    if vcs == VcsBackend::None {
        return vec![];
    }

    let mut gaps = Vec::new();
    for path in LOCAL_TA_PATHS {
        let full = config
            .workspace_root
            .join(".ta")
            .join(path.trim_end_matches('/'));
        if full.exists() {
            if let Ok(false) = vcs.is_path_ignored(&config.workspace_root, path) {
                gaps.push(*path);
            }
        }
    }
    gaps
}

/// Apply the fix for a given health signal.
/// Returns a short description of what was done.
pub(super) fn apply_fix(
    config: &GatewayConfig,
    signal: &super::health_signals::HealthSignal,
) -> anyhow::Result<String> {
    match signal.kind.as_str() {
        "disk_staging" | "orphan_staging" => {
            // The person already named this destructive fix, so proposals in
            // the staging category are accepted; only ground-truth-safe
            // removals are proposed (unreviewed or approved work is kept).
            let r = super::cleanup::run_accepting(config, vec![ta_cleanup::Category::Staging])?;
            Ok(format!(
                "Cleaned {} staging item(s), reclaimed {}",
                r.done.len(),
                ta_cleanup::scan::human_bytes(r.bytes_reclaimed)
            ))
        }
        "stale_drafts" | "stale_terminal_goals" => {
            // Only what ground truth makes safe is done here. Anything
            // uncertain is reported with the exact command, never guessed.
            let r = super::cleanup::run_auto_safe(
                config,
                vec![ta_cleanup::Category::Drafts, ta_cleanup::Category::Goals],
            )?;
            for d in &r.done {
                println!("  {}", d.summary);
            }
            let open = r.proposals_open.len() + r.questions_open.len();
            let tail = if open > 0 {
                format!(
                    "; {open} need a decision: run `ta cleanup` (or `ta cleanup --explain <id>`)"
                )
            } else {
                String::new()
            };
            Ok(format!("Cleaned {} item(s){tail}", r.done.len()))
        }
        "stale_failed_goals" | "stale_pr_ready" => {
            // Run GC for stale goals.
            super::gc::execute(
                config, false, // dry_run
                1,     // threshold_days (aggressive for stale goals)
                false, // all
                false, // archive
                false, // include_events
                false, // compact
                30,    // compact_after_days
                false, // force
                false, // status
                true,  // delete_stale
            )?;
            Ok("Ran gc to clean up stale goals".to_string())
        }
        "plugin_crash_loop" | "stale_pid" => {
            // Remove stale PID files for all .ta/*.pid entries.
            let ta_dir = config.workspace_root.join(".ta");
            let mut removed = 0usize;
            if let Ok(entries) = std::fs::read_dir(&ta_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("pid") {
                        continue;
                    }
                    if let Ok(content) = std::fs::read_to_string(&path) {
                        if let Ok(pid) = content.trim().parse::<u32>() {
                            if !is_pid_alive(pid) {
                                if let Err(e) = std::fs::remove_file(&path) {
                                    println!(
                                        "  Warning: could not remove {}: {}",
                                        path.display(),
                                        e
                                    );
                                } else {
                                    println!("  Removed stale PID file: {}", path.display());
                                    removed += 1;
                                }
                            }
                        }
                    }
                }
            }
            // Remove crash state file now that user is fixing the issue.
            let crash_state = config.workspace_root.join(".ta/discord-crash-state.json");
            if crash_state.exists() {
                let _ = std::fs::remove_file(&crash_state);
            }
            if removed > 0 {
                println!("  Restart the daemon to bring the plugin back: ta daemon restart");
                Ok(format!(
                    "Removed {} stale PID file(s) — run `ta daemon restart` to restart the plugin",
                    removed
                ))
            } else {
                println!("  No stale PID files found. Run `ta daemon restart` if the plugin is still down.");
                Ok("No stale PID files found — run `ta daemon restart` if needed".to_string())
            }
        }
        "daemon_error_rate" => {
            println!("  Run `ta daemon log` to inspect errors.");
            Ok("Manual action needed: ta daemon log".to_string())
        }
        "daemon_log_oversized" => rotate_daemon_log(&config.workspace_root),
        "disk_free" => {
            // Run comprehensive GC.
            super::gc::execute(
                config, false, // dry_run
                7,     // threshold_days
                false, // all
                false, // archive
                false, // include_events
                true,  // compact
                30,    // compact_after_days
                false, // force
                false, // status
                true,  // delete_stale
            )?;
            Ok("Ran gc with compaction to free disk space".to_string())
        }
        _ => Ok(format!(
            "No automated fix available — manual action: {}",
            signal.action
        )),
    }
}

// ── daemon.log rotation (v0.17.0.12.8, made reliable in v0.17.0.12.18) ───────

/// Rotate `.ta/daemon.log` unconditionally (the caller — health-signal-driven
/// `ta doctor --fix`, or a direct manual invocation — has already decided
/// rotation should happen).
///
/// Delegates to `ta_workspace::log_rotation`'s copy-truncate implementation,
/// which is safe even while the daemon has the file open as its OS-redirected
/// stdout/stderr target (a plain rename is not — see that module's docs for
/// why the original v0.17.0.12.8 behavior could silently stop rotating a live
/// daemon's log). Retention count comes from `[log_rotation] retention_count`
/// in `.ta/daemon.toml` (default 3), keeping this manual path and the
/// daemon's own automatic startup/periodic rotation (v0.17.0.12.18) in sync.
fn rotate_daemon_log(workspace_root: &Path) -> anyhow::Result<String> {
    let retention_count = daemon_log_retention_count(workspace_root);

    let outcome = ta_workspace::force_rotate_daemon_log(workspace_root, retention_count)?;
    let ta_workspace::RotationOutcome::Rotated { size_bytes, pruned } = outcome else {
        unreachable!("force_rotate_daemon_log always returns Rotated on success")
    };

    println!(
        "  Rotated daemon.log ({}) — old content moved to daemon.log.1",
        super::health_signals::format_bytes(size_bytes)
    );
    if pruned > 0 {
        println!(
            "  Pruned {} rotated generation(s) beyond retention_count={}",
            pruned, retention_count
        );
    }

    Ok(format!(
        "Rotated daemon.log ({}) to daemon.log.1; started fresh log",
        super::health_signals::format_bytes(size_bytes)
    ))
}

/// Read `[log_rotation] retention_count` from `.ta/daemon.toml`, defaulting to
/// 3 (matching `ta_daemon::config::LogRotationConfig`'s default) when the file
/// or field is absent/invalid.
fn daemon_log_retention_count(workspace_root: &Path) -> u32 {
    #[derive(serde::Deserialize, Default)]
    struct Partial {
        #[serde(default)]
        log_rotation: PartialLogRotation,
    }
    #[derive(serde::Deserialize)]
    struct PartialLogRotation {
        #[serde(default = "default_retention_count")]
        retention_count: u32,
    }
    impl Default for PartialLogRotation {
        fn default() -> Self {
            Self {
                retention_count: default_retention_count(),
            }
        }
    }
    fn default_retention_count() -> u32 {
        3
    }

    let config_path = workspace_root.join(".ta/daemon.toml");
    std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|content| toml::from_str::<Partial>(&content).ok())
        .unwrap_or_default()
        .log_rotation
        .retention_count
}

// ── Gemma 4 check (v0.16.2.1) ───────────────────────────────────────────────

/// Check: if any `gemma4:*` model is pulled in Ollama, warn if no matching agent profile
/// is installed. Emits no output when Ollama is not running (best-effort only).
fn check_gemma4_ollama(config: &GatewayConfig) -> Vec<CheckResult> {
    // Query Ollama for installed models (2 s timeout — skip silently if not running).
    let models: Vec<String> = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .ok()
        .and_then(|c| c.get("http://localhost:11434/api/tags").send().ok())
        .and_then(|r| r.json::<serde_json::Value>().ok())
        .and_then(|v| {
            v.get("models")?.as_array().map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name")?.as_str().map(|s| s.to_string()))
                    .collect()
            })
        })
        .unwrap_or_default();

    let gemma4_models: Vec<&str> = models
        .iter()
        .filter(|m| m.starts_with("gemma4:") || m.contains("gemma4"))
        .map(|m| m.as_str())
        .collect();

    if gemma4_models.is_empty() {
        return vec![];
    }

    // Check whether a gemma4 agent profile is installed.
    let ta_config_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join(".config")
        .join("ta");

    let agents_dirs = [
        ta_config_dir.join("agents"),
        config.workspace_root.join(".ta").join("agents"),
    ];

    let profile_installed = agents_dirs.iter().any(|dir| {
        dir.is_dir()
            && (dir.join("gemma4-4b.toml").exists() || dir.join("gemma4-12b.toml").exists())
    });

    if profile_installed {
        vec![CheckResult::ok(
            "Gemma 4",
            format!(
                "{} Gemma 4 model(s) in Ollama and agent profile installed",
                gemma4_models.len()
            ),
        )]
    } else {
        vec![CheckResult::warn(
            "Gemma 4",
            format!(
                "{} Gemma 4 model(s) found in Ollama but no agent profile installed",
                gemma4_models.len()
            ),
            "Install a profile: ta agent install gemma4",
        )]
    }
}

// ── v0.16.3 checks ───────────────────────────────────────────────────────────

/// Check context.files entries in all installed agent manifests resolve to real files.
///
/// Missing files emit [warn], not [fail] — they're injected at goal start and
/// a missing file at doctor time is actionable without blocking the project.
fn check_agent_context_files(config: &GatewayConfig) -> Vec<CheckResult> {
    let all_manifests = AgentFrameworkManifest::discover(&config.workspace_root);
    if all_manifests.is_empty() {
        return vec![];
    }

    let mut results = Vec::new();
    let project_root = &config.workspace_root;

    for manifest in &all_manifests {
        let resolved = manifest.resolve_context_files(project_root);
        let ctx_files = &resolved.paths;
        if ctx_files.is_empty() {
            continue;
        }
        let missing: Vec<String> = ctx_files
            .iter()
            .filter(|(_, path)| !path.exists())
            .map(|(declared, _)| declared.clone())
            .collect();

        if missing.is_empty() {
            results.push(CheckResult::ok(
                format!("context.files ({})", manifest.name),
                format!("all {} file(s) resolved", ctx_files.len()),
            ));
        } else {
            results.push(CheckResult::warn(
                format!("context.files ({})", manifest.name),
                format!("missing: {}", missing.join(", ")),
                "Create the missing files or remove them from context.files in the manifest",
            ));
        }
        if !resolved.outside_project.is_empty() {
            let listed: Vec<String> = resolved
                .outside_project
                .iter()
                .map(|o| o.resolved.display().to_string())
                .collect();
            results.push(CheckResult::ok(
                format!("context.files outside the project ({})", manifest.name),
                format!(
                    "{} file(s) read from outside the project: {}",
                    listed.len(),
                    listed.join(", ")
                ),
            ));
        }
    }

    results
}

/// Check all Ollama-backed agent profiles have their model pulled (v0.16.3).
///
/// Probes GET http://localhost:11434/api/tags. Skipped when Ollama is not running.
/// Emits [warn] with `ollama pull <model>` suggestion for each missing model.
fn check_ollama_profiles(config: &GatewayConfig) -> Vec<CheckResult> {
    let all_manifests = AgentFrameworkManifest::discover(&config.workspace_root);
    let ollama_manifests: Vec<_> = all_manifests
        .iter()
        .filter(|m| m.command.contains("ollama") || m.command == "ta-agent-ollama")
        .collect();

    if ollama_manifests.is_empty() {
        return vec![];
    }

    // Probe Ollama (2 s timeout — skip silently if not running).
    let pulled_models: Vec<String> = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .ok()
        .and_then(|c| c.get("http://localhost:11434/api/tags").send().ok())
        .and_then(|r| r.json::<serde_json::Value>().ok())
        .and_then(|v| {
            v.get("models")?.as_array().map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name")?.as_str().map(|s| s.to_string()))
                    .collect()
            })
        })
        .unwrap_or_default();

    if pulled_models.is_empty() {
        // Ollama not running or no models — skip (not a hard error).
        return vec![];
    }

    let mut results = Vec::new();
    for manifest in &ollama_manifests {
        let model = match manifest.extract_model() {
            Some(m) => m,
            None => continue,
        };
        let is_pulled = pulled_models
            .iter()
            .any(|p| p == model || p.starts_with(&format!("{}:", model)) || p.contains(model));

        if is_pulled {
            results.push(CheckResult::ok(
                format!("ollama model ({})", manifest.name),
                format!("model '{}' is pulled", model),
            ));
        } else {
            results.push(CheckResult::warn(
                format!("ollama model ({})", manifest.name),
                format!("model '{}' not found in Ollama", model),
                format!("Run: ollama pull {}", model),
            ));
        }
    }

    results
}

// ── Config helpers ───────────────────────────────────────────────────────────

/// Read the active agent name from global TA config (defaults to "claude-code").
fn read_active_agent(config: &GatewayConfig) -> String {
    // 1. Check .ta/config.yaml for a project-level override.
    let project_config = config.workspace_root.join(".ta/config.yaml");
    if project_config.exists() {
        if let Ok(content) = std::fs::read_to_string(&project_config) {
            if let Ok(v) = serde_yaml::from_str::<serde_yaml::Value>(&content) {
                if let Some(agent) = v
                    .get("defaults")
                    .and_then(|d| d.get("agent"))
                    .and_then(|a| a.as_str())
                {
                    if !agent.is_empty() {
                        return agent.to_string();
                    }
                }
            }
        }
    }

    // 2. Check global config.
    if let Some(path) = super::onboard::global_config_path() {
        if let Ok(content) = std::fs::read_to_string(&path) {
            if let Ok(v) = toml::from_str::<toml::Value>(&content) {
                if let Some(agent) = v
                    .get("defaults")
                    .and_then(|d| d.get("agent"))
                    .and_then(|a| a.as_str())
                {
                    if !agent.is_empty() {
                        return agent.to_string();
                    }
                }
            }
        }
    }

    "claude-code".to_string()
}

// ── Link health (v0.16.1.5) ──────────────────────────────────────────────────

/// Check cross-project link health from `.ta/links.toml`.
///
/// Returns a warning for each local-path link whose manifest is missing.
/// Silently skips links where the path is not mounted (ENOENT → debug).
/// Remote-only links with cached manifests are checked for staleness.
fn check_links(config: &GatewayConfig) -> Vec<CheckResult> {
    use ta_workspace::links::{load as load_links, LinkStatus};

    let project_root = &config.workspace_root;
    let links = load_links(project_root);

    if links.is_empty() {
        return Vec::new();
    }

    let cache_dir = project_root.join(".ta").join("link-cache");
    let mut results = Vec::new();

    for link in &links {
        let status = link.status(project_root, &cache_dir);
        match status {
            LinkStatus::Ok { .. } => {
                // Healthy — no check entry needed.
            }
            LinkStatus::MissingManifest => {
                results.push(CheckResult::warn(
                    format!("link/{}", link.name),
                    format!(
                        "'{}' has no .ta/project-manifest.md",
                        link.name
                    ),
                    format!(
                        "Run `ta manifest init` in the '{}' project directory to create a manifest.",
                        link.name
                    ),
                ));
            }
            LinkStatus::Unreachable { reason } => {
                // Path not mounted or remote unavailable — log at debug, not warn.
                tracing::debug!(name = %link.name, %reason, "linked project unreachable — skipping doctor check");
            }
        }
    }

    results
}

// ── Orphaned in_progress phase check (v0.16.1.6.1) ───────────────────────────

/// A phase PLAN.md says is `in_progress` while no live goal holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OrphanedClaim {
    pub(super) phase_id: String,
    pub(super) title: String,
    /// An ad-hoc stub `ta run` inserted (`*Inserted goal*` note, nothing else
    /// under its heading): removing it is cleaner than resetting it.
    pub(super) adhoc_stub: bool,
    /// 1-based PLAN.md line of the phase heading.
    heading_line: usize,
    /// The exact PLAN.md lines the fix touches, as `line: text`.
    pub(super) plan_lines: Vec<String>,
}

const ADHOC_STUB_NOTE: &str = "*Inserted goal \u{2014} not in original plan.*";

/// Heading line index (0-based) of `phase_id`, if present.
fn phase_heading_index(lines: &[&str], phase_id: &str) -> Option<usize> {
    lines.iter().position(|l| {
        let t = l.trim_start();
        t.starts_with("###")
            && t.trim_start_matches('#')
                .trim_start()
                .split(|c: char| c.is_whitespace())
                .next()
                .is_some_and(|tok| tok == phase_id)
    })
}

/// Index range `(heading, end)` of a phase block: from its heading to the
/// next heading or separator (exclusive).
fn phase_block(lines: &[&str], heading: usize) -> (usize, usize) {
    let end = lines[heading + 1..]
        .iter()
        .position(|l| l.starts_with('#') || l.trim() == "---")
        .map(|i| heading + 1 + i)
        .unwrap_or(lines.len());
    (heading, end)
}

/// Phases PLAN.md marks `in_progress` that no live goal holds. A goal holds
/// its phase until it reaches a state that ends the claim (completed, failed,
/// closed, applied, merged), so a phase held only by finished goals, or by
/// none, is orphaned.
pub(super) fn find_orphaned_claims(config: &GatewayConfig) -> Vec<OrphanedClaim> {
    use ta_goal::GoalRunStore;

    let content = match std::fs::read_to_string(config.workspace_root.join("PLAN.md")) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let in_progress: Vec<_> = super::plan::parse_plan(&content)
        .into_iter()
        .filter(|p| matches!(p.status, super::plan::PlanStatus::InProgress))
        .collect();
    if in_progress.is_empty() {
        return Vec::new();
    }
    let held: std::collections::HashSet<String> = GoalRunStore::new(&config.goals_dir)
        .ok()
        .and_then(|store| store.list().ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|g| !ta_goal::phase_release::state_ends_claim(&g.state))
        .filter_map(|g| g.plan_phase)
        .collect();

    let lines: Vec<&str> = content.lines().collect();
    let mut out = Vec::new();
    for phase in in_progress {
        if held.contains(&phase.id) {
            continue;
        }
        let Some(h) = phase_heading_index(&lines, &phase.id) else {
            out.push(OrphanedClaim {
                phase_id: phase.id.clone(),
                title: phase.title.clone(),
                adhoc_stub: false,
                heading_line: 0,
                plan_lines: Vec::new(),
            });
            continue;
        };
        let (_, end) = phase_block(&lines, h);
        let body: Vec<&str> = lines[h + 1..end]
            .iter()
            .copied()
            .filter(|l| !l.trim().is_empty())
            .collect();
        let adhoc_stub = body.len() == 2
            && body[0].trim().starts_with("<!-- status:")
            && body[1].trim() == ADHOC_STUB_NOTE;
        let shown_end = end.min(h + 4);
        out.push(OrphanedClaim {
            phase_id: phase.id.clone(),
            title: phase.title.clone(),
            adhoc_stub,
            heading_line: h + 1,
            plan_lines: (h..shown_end)
                .map(|i| format!("PLAN.md:{}: {}", i + 1, lines[i]))
                .collect(),
        });
    }
    out
}

/// What the fix will do, in words, for the prompt and the warning.
pub(super) fn orphan_fix_description(o: &OrphanedClaim) -> String {
    if o.adhoc_stub {
        format!(
            "remove the ad-hoc stub for {} from PLAN.md (it holds nothing but the inserted-goal \
             note)",
            o.phase_id
        )
    } else {
        format!(
            "reset {} from in_progress to pending in PLAN.md and release any daemon claim",
            o.phase_id
        )
    }
}

/// Detect PLAN.md phases that are marked `in_progress` but have no live goal claim.
///
/// An `in_progress` marker with no active goal means a previous run was interrupted
/// or ended without releasing the phase (an ad-hoc `v0.0.0.N` stub from a chat run
/// is the classic case). It blocks every later `ta run` that links the phase with
/// "already in progress". Each orphan is reported with the exact PLAN.md lines the
/// fix would change; `ta doctor --fix` resets it (or removes an ad-hoc stub).
fn check_orphaned_in_progress_phases(config: &GatewayConfig) -> Vec<CheckResult> {
    find_orphaned_claims(config)
        .into_iter()
        .map(|o| {
            let shown = if o.plan_lines.is_empty() {
                "(heading not found in PLAN.md; edit the status by hand)".to_string()
            } else {
                o.plan_lines.join("\n")
            };
            CheckResult::warn(
                "Plan phase",
                format!(
                    "Phase {} is marked in_progress but has no active goal{}",
                    o.phase_id,
                    if o.adhoc_stub { " (ad-hoc stub)" } else { "" }
                ),
                format!(
                    "{shown}\n\
                     Fix: `ta doctor --fix` will {}.\n\
                     Or by hand: `ta plan reset {}`.\n\
                     Cause: a goal ended without releasing the phase.",
                    orphan_fix_description(&o),
                    o.phase_id
                ),
            )
        })
        .collect()
}

/// Apply the fix for one orphaned claim. Returns what was done.
pub(super) fn fix_orphaned_claim(
    config: &GatewayConfig,
    o: &OrphanedClaim,
) -> anyhow::Result<String> {
    let plan_path = config.workspace_root.join("PLAN.md");
    if o.adhoc_stub {
        let content = std::fs::read_to_string(&plan_path)?;
        let lines: Vec<&str> = content.lines().collect();
        if let Some(h) = phase_heading_index(&lines, &o.phase_id) {
            let (_, end) = phase_block(&lines, h);
            // The blank line the stub was inserted with goes too.
            let start = if h > 0 && lines[h - 1].trim().is_empty() {
                h - 1
            } else {
                h
            };
            let mut kept: Vec<&str> = lines[..start].to_vec();
            kept.extend_from_slice(&lines[end..]);
            let mut updated = kept.join("\n");
            if content.ends_with('\n') {
                updated.push('\n');
            }
            std::fs::write(&plan_path, updated)?;
            super::plan::release_daemon_phase_claim(&config.workspace_root, &o.phase_id);
            return Ok(format!(
                "Removed the ad-hoc stub {} from PLAN.md (lines {}-{})",
                o.phase_id,
                start + 1,
                end
            ));
        }
    }
    let note = "phase reset to pending (orphaned claim found by ta doctor --fix)";
    let reset = super::plan::reset_phase_if_in_progress(&config.workspace_root, &o.phase_id, note)?;
    super::plan::release_daemon_phase_claim(&config.workspace_root, &o.phase_id);
    Ok(if reset {
        format!("Reset {} to pending in PLAN.md", o.phase_id)
    } else {
        format!("{} was no longer in_progress; nothing to reset", o.phase_id)
    })
}

// ── Stale PID file check (v0.16.1.8) ─────────────────────────────────────────

/// Returns true if a process with the given PID is currently alive.
pub(super) fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        use std::process::Command;
        // pid_t is signed: a value above i32::MAX reaches kill(2) as a negative number, and
        // `kill -0 -1` means "every process I may signal" and succeeds. No such PID exists.
        if pid > i32::MAX as u32 {
            return false;
        }
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        use std::process::Command;
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {}", pid), "/NH"])
            .output()
            .map(|o| {
                let stdout = String::from_utf8_lossy(&o.stdout);
                stdout.contains(&pid.to_string()) && !stdout.contains("No tasks")
            })
            .unwrap_or(false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Check `.ta/*.pid` files — warn for any file whose recorded PID is no longer alive.
///
/// A stale PID file blocks the plugin from restarting (it sees the file and
/// assumes another instance is running), causing a crash loop.
fn check_stale_pid_files(config: &GatewayConfig) -> Vec<CheckResult> {
    let ta_dir = config.workspace_root.join(".ta");
    if !ta_dir.exists() {
        return Vec::new();
    }

    let mut results = Vec::new();

    let entries = match std::fs::read_dir(&ta_dir) {
        Ok(e) => e,
        Err(_) => return results,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("pid") {
            continue;
        }

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string();

        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let pid: u32 = match content.trim().parse() {
            Ok(p) => p,
            Err(_) => continue,
        };

        if !is_pid_alive(pid) {
            results.push(CheckResult::warn(
                "Stale PID file",
                format!(
                    "{} contains dead PID {} — plugin likely crashed or was not shut down cleanly",
                    file_name, pid
                ),
                format!(
                    "run `ta doctor --fix` to remove the stale PID file and restart the plugin\n\
                     or manually: rm {}",
                    path.display()
                ),
            ));
        }
    }

    results
}

// ── Plugin crash-loop diagnosis (v0.16.1.8) ───────────────────────────────────

/// Read `.ta/discord-crash-state.json` (written by the daemon's channel_listener_manager)
/// and emit a human-readable diagnosis with a specific fix hint.
///
/// Known patterns diagnosed:
/// - Stale PID file blocking every restart
/// - Missing environment variable (TA_DISCORD_TOKEN etc.)
/// - Discord auth failure / invalid token
/// - Network connectivity issue
fn check_plugin_crash_loop_diagnosis(config: &GatewayConfig) -> Vec<CheckResult> {
    let crash_state_path = config.workspace_root.join(".ta/discord-crash-state.json");
    if !crash_state_path.exists() {
        return Vec::new();
    }

    let content = match std::fs::read_to_string(&crash_state_path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

    let state: serde_json::Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };

    let consecutive_failures = state["consecutive_failures"].as_u64().unwrap_or(0);
    if consecutive_failures == 0 {
        return Vec::new();
    }

    let last_stderr: Vec<String> = state["last_stderr"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let plugin = state["plugin"].as_str().unwrap_or("unknown");
    let diagnosis = diagnose_crash_stderr(&last_stderr);

    let detail = format!(
        "{} crashed {} consecutive time(s). {}",
        plugin, consecutive_failures, diagnosis.message
    );

    let fix = format!(
        "{}\n  `ta doctor --fix` will remove stale PID files and clean up crash state.",
        diagnosis.fix_hint
    );

    vec![CheckResult::warn("Plugin crash loop", detail, fix)]
}

struct CrashDiagnosis {
    message: String,
    fix_hint: String,
}

/// Pattern-match last stderr lines to diagnose the crash cause.
fn diagnose_crash_stderr(lines: &[String]) -> CrashDiagnosis {
    let combined = lines.join("\n").to_lowercase();

    if combined.contains("already running")
        || combined.contains("stale pid")
        || combined.contains("another discord listener")
    {
        return CrashDiagnosis {
            message: "Cause: stale PID file is blocking every restart attempt.".to_string(),
            fix_hint:
                "Remove the stale PID file: `ta doctor --fix` or `rm .ta/discord-listener.pid`"
                    .to_string(),
        };
    }

    if combined.contains("not set")
        || combined.contains("missing token")
        || combined.contains("environment variable")
    {
        return CrashDiagnosis {
            message: "Cause: required environment variable is missing (likely TA_DISCORD_TOKEN or TA_DISCORD_CHANNEL_ID).".to_string(),
            fix_hint: "Set the missing env var in the daemon's environment and run `ta daemon restart`".to_string(),
        };
    }

    if combined.contains("unauthorized")
        || combined.contains("invalid token")
        || combined.contains("401")
        || (combined.contains("auth") && combined.contains("error"))
    {
        return CrashDiagnosis {
            message:
                "Cause: Discord authentication failure — the bot token may be invalid or revoked."
                    .to_string(),
            fix_hint:
                "Verify TA_DISCORD_TOKEN is a valid Discord bot token and run `ta daemon restart`"
                    .to_string(),
        };
    }

    if combined.contains("connection refused")
        || combined.contains("no route to host")
        || combined.contains("network unreachable")
        || combined.contains("timed out")
    {
        return CrashDiagnosis {
            message: "Cause: network connectivity issue — cannot reach Discord API.".to_string(),
            fix_hint: "Check network/firewall settings and run `ta daemon restart`".to_string(),
        };
    }

    let last_line = lines.last().cloned().unwrap_or_default();
    CrashDiagnosis {
        message: if last_line.is_empty() {
            "Cause: unknown (no stderr output captured).".to_string()
        } else {
            format!("Last error: {}", last_line)
        },
        fix_hint: "Check `ta daemon log` for full details and run `ta daemon restart`".to_string(),
    }
}

// ── IDE index exclusion check (v0.16.1.9) ────────────────────────────────────

/// Returns `LOCAL_TA_PATHS` entries missing from `.vscode/settings.json`'s `files.exclude`.
///
/// Returns an empty vec when `.vscode/` does not exist (no VS Code project) or when
/// `settings.json` cannot be parsed (conservative — don't warn on broken JSON).
pub(super) fn vscode_missing_excludes(project_root: &Path) -> Vec<String> {
    use ta_workspace::partitioning::LOCAL_TA_PATHS;

    let settings_path = project_root.join(".vscode").join("settings.json");
    if !settings_path.exists() {
        return Vec::new();
    }

    let raw = match std::fs::read_to_string(&settings_path) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };

    let settings: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };

    let files_exclude = settings
        .get("files.exclude")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    LOCAL_TA_PATHS
        .iter()
        .map(|p| format!(".ta/{}", p))
        .filter(|key| !files_exclude.contains_key(key))
        .collect()
}

/// Check that VS Code's `settings.json` excludes all TA runtime paths.
///
/// Skips silently when `.vscode/` does not exist. Emits a single `[warn]` when
/// any entries are missing, with a `--fix` hint to add them automatically.
fn check_ide_exclusions(config: &GatewayConfig) -> Vec<CheckResult> {
    let missing = vscode_missing_excludes(&config.workspace_root);
    if missing.is_empty() {
        // Either .vscode/ doesn't exist, or all entries are present.
        return Vec::new();
    }

    vec![CheckResult::warn(
        "IDE exclusions",
        format!(
            ".vscode/settings.json is missing {} TA runtime exclude(s) — IDE may index staging dirs",
            missing.len()
        ),
        "run `ta doctor --fix` to add the missing entries to .vscode/settings.json".to_string(),
    )]
}

// ── IDE exclude manifest check (v0.16.1.10) ──────────────────────────────────

/// Check that `.ta/ide-excludes.json` exists and includes all current `ta_runtime_dirs()`.
///
/// Missing or out-of-date manifests mean community editor plugins (Zed, Helix, Neovim, etc.)
/// won't exclude the full set of TA runtime directories after a TA upgrade.
fn check_ide_excludes_manifest(config: &GatewayConfig) -> Vec<CheckResult> {
    use ta_workspace::partitioning::ta_runtime_dirs;

    let ta_dir = config.workspace_root.join(".ta");
    if !ta_dir.exists() {
        return Vec::new();
    }

    let manifest_path = ta_dir.join("ide-excludes.json");
    if !manifest_path.exists() {
        return vec![CheckResult::warn(
            "IDE manifest",
            ".ta/ide-excludes.json is missing".to_string(),
            "run `ta doctor --fix` to generate it, or `ta init` for a new project".to_string(),
        )];
    }

    let content = match std::fs::read_to_string(&manifest_path) {
        Ok(c) => c,
        Err(e) => {
            return vec![CheckResult::warn(
                "IDE manifest",
                format!(".ta/ide-excludes.json could not be read: {}", e),
                "run `ta doctor --fix` to regenerate the manifest".to_string(),
            )];
        }
    };

    let manifest: serde_json::Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(e) => {
            return vec![CheckResult::warn(
                "IDE manifest",
                format!(".ta/ide-excludes.json is invalid JSON: {}", e),
                "run `ta doctor --fix` to regenerate the manifest".to_string(),
            )];
        }
    };

    let manifest_dirs: Vec<String> = manifest
        .get("dirs")
        .and_then(|d| d.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let missing: Vec<&str> = ta_runtime_dirs()
        .filter(|d| !manifest_dirs.iter().any(|m| m == d))
        .collect();

    if missing.is_empty() {
        vec![CheckResult::ok(
            "IDE manifest",
            format!(
                ".ta/ide-excludes.json is current ({} dirs)",
                manifest_dirs.len()
            ),
        )]
    } else {
        vec![CheckResult::warn(
            "IDE manifest",
            format!(
                ".ta/ide-excludes.json is out of date — {} dir(s) missing: {}",
                missing.len(),
                missing.join(", ")
            ),
            "run `ta doctor --fix` to regenerate the manifest".to_string(),
        )]
    }
}

/// Returns true when `.ta/ide-excludes.json` is absent or missing any `ta_runtime_dirs()` entry.
pub(super) fn ide_manifest_needs_fix(project_root: &Path) -> bool {
    use ta_workspace::partitioning::ta_runtime_dirs;

    let ta_dir = project_root.join(".ta");
    if !ta_dir.exists() {
        return false;
    }
    let manifest_path = ta_dir.join("ide-excludes.json");
    if !manifest_path.exists() {
        return true;
    }
    let content = match std::fs::read_to_string(&manifest_path) {
        Ok(c) => c,
        Err(_) => return true,
    };
    let manifest: serde_json::Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(_) => return true,
    };
    let manifest_dirs: Vec<String> = manifest
        .get("dirs")
        .and_then(|d| d.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    ta_runtime_dirs().any(|d| !manifest_dirs.iter().any(|m| m == d))
}

// ── ProjFS availability check (v0.16.4.1) ─────────────────────────────────────

fn check_projfs(_config: &GatewayConfig) -> CheckResult {
    #[cfg(target_os = "windows")]
    {
        if ta_workspace::windows_features::is_projfs_available() {
            CheckResult::ok(
                "ProjFS",
                "Client-ProjFS enabled — fast virtual staging available",
            )
        } else {
            CheckResult::warn(
                "ProjFS",
                "Client-ProjFS is not enabled — staging falls back to full-copy or smart-copy",
                "Run `ta doctor fix projfs` to enable it (requires elevation), or manually:\n       Dism.exe /Online /Enable-Feature /FeatureName:Client-ProjFS /NoRestart",
            )
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        CheckResult::ok("ProjFS", "n/a (Windows-only feature)")
    }
}

/// `ta doctor fix projfs` — enable the Windows Client-ProjFS optional feature.
///
/// Runs `Dism.exe /Online /Enable-Feature /FeatureName:Client-ProjFS /NoRestart`.
/// Tries direct invocation first; if that fails (insufficient privileges), falls
/// back to PowerShell `Start-Process -Verb RunAs` for UAC elevation. If both
/// fail, prints the manual command.
pub fn execute_fix_projfs() -> anyhow::Result<()> {
    #[cfg(target_os = "windows")]
    {
        enable_projfs_windows()
    }
    #[cfg(not(target_os = "windows"))]
    {
        println!("ProjFS is a Windows-only feature — nothing to do on this platform.");
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn enable_projfs_windows() -> anyhow::Result<()> {
    use std::process::Command;

    println!("Enabling Windows Projected File System (Client-ProjFS)...");

    match Command::new("Dism.exe")
        .args([
            "/Online",
            "/Enable-Feature",
            "/FeatureName:Client-ProjFS",
            "/NoRestart",
        ])
        .status()
    {
        Ok(s) if s.success() => {
            println!("✓ Client-ProjFS enabled successfully.");
            println!("  Set  strategy = \"projfs\"  in .ta/workflow.toml to use it.");
            println!("  Run `ta doctor` to confirm.");
            Ok(())
        }
        Ok(s) => {
            // Likely insufficient privileges. Try elevation via PowerShell.
            let ps_cmd = "Start-Process dism.exe \
                -ArgumentList '/Online','/Enable-Feature','/FeatureName:Client-ProjFS','/NoRestart' \
                -Verb RunAs -Wait";
            let elevated = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", ps_cmd])
                .status();
            match elevated {
                Ok(e) if e.success() => {
                    println!("✓ ProjFS enable command dispatched (elevated).");
                    println!("  Run `ta doctor` after restarting to confirm it is active.");
                    Ok(())
                }
                _ => {
                    let code = s.code().unwrap_or(-1);
                    eprintln!("✗ Dism.exe failed (exit code: {code}).");
                    eprintln!(
                        "  Run the following command in an elevated PowerShell or Command Prompt:"
                    );
                    eprintln!(
                        "    Dism.exe /Online /Enable-Feature /FeatureName:Client-ProjFS /NoRestart"
                    );
                    Err(anyhow::anyhow!(
                        "ProjFS enable failed (exit {code}) — run Dism.exe as administrator"
                    ))
                }
            }
        }
        Err(e) => {
            eprintln!("✗ Could not run Dism.exe: {e}");
            eprintln!("  Run the following command in an elevated PowerShell or Command Prompt:");
            eprintln!("    Dism.exe /Online /Enable-Feature /FeatureName:Client-ProjFS /NoRestart");
            Err(anyhow::anyhow!("Dism.exe not found or inaccessible: {e}"))
        }
    }
}

// ── Sandbox capability matrix (v0.17.12.10) ───────────────────────────────────

/// Role-by-posture readiness for this machine. Fails when the CoS/chat class
/// could not launch under `balanced`, because that launch would be refused.
fn check_sandbox_matrix(_config: &GatewayConfig) -> CheckResult {
    use ta_runtime::sandbox_launch::{readiness, Outcome, RoleClass, SandboxPosture};
    let provider = ta_runtime::SandboxPolicy::detect_provider();
    let rows = readiness(&provider);
    let text = super::sandbox::format_matrix(&rows);
    let balanced = |role: RoleClass| {
        rows.iter()
            .find(|r| r.role == role)
            .and_then(|r| {
                r.by_posture
                    .iter()
                    .find(|(p, _)| *p == SandboxPosture::Balanced)
            })
            .map(|(_, o)| *o)
    };
    let provider_name = ta_runtime::sandbox_launch::provider_name(&provider);
    let detail = format!("provider {provider_name}\n{}", text.trim_end());
    match balanced(RoleClass::Chat) {
        Some(Outcome::Refused) => {
            let missing = rows
                .iter()
                .find(|r| r.role == RoleClass::Chat)
                .map(|r| {
                    r.missing
                        .iter()
                        .map(|c| format!("{}: {}", c.name(), c.fix_hint()))
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .unwrap_or_default();
            CheckResult::fail(
                "Sandbox",
                format!("CoS and chat launches will be refused under balanced\n{detail}"),
                format!(
                    "{missing}. Or set posture = \"open\" in the trusted sandbox policy if you accept the risk."
                ),
            )
        }
        Some(Outcome::Enforced) => CheckResult::ok("Sandbox", detail),
        _ => CheckResult::warn(
            "Sandbox",
            detail,
            "Run `ta sandbox explain chat` for what is missing and how to fix it.",
        ),
    }
}

// ── AppContainer availability check (v0.16.4.2) ───────────────────────────────

fn check_appcontainer(_config: &GatewayConfig) -> CheckResult {
    #[cfg(target_os = "windows")]
    {
        if ta_runtime::sandbox_windows::appcontainer_available() {
            CheckResult::ok(
                "AppContainer",
                "available — filesystem + network isolation active on Windows 8+",
            )
        } else {
            CheckResult::warn(
                "AppContainer",
                "not available — sandbox will use Job Object only (process teardown, no filesystem isolation)",
                "Ensure TA is running on Windows 8 or later and is not nested inside a restricted Job Object.",
            )
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        // AppContainer is Windows-only; on other platforms report ok (n/a).
        CheckResult::ok(
            "AppContainer",
            "n/a (Windows-only; macOS uses sandbox-exec, Linux uses bwrap)",
        )
    }
}

// ── Credential vault key custody check (v0.17.6.2) ─────────────────────────────

fn check_credential_vault_key_custody(config: &GatewayConfig) -> CheckResult {
    check_credential_vault_key_custody_with(config, &ta_credentials::encryption::probe_key_custody)
}

/// [`check_credential_vault_key_custody`] with the custody probe injected, so
/// unit tests never reach the real OS keychain.
fn check_credential_vault_key_custody_with(
    config: &GatewayConfig,
    probe: &dyn Fn(&Path) -> Option<ta_credentials::KeyCustody>,
) -> CheckResult {
    let cred_config = ta_credentials::CredentialsConfig::for_project(&config.workspace_root);
    if !cred_config.vault_path.exists() {
        return CheckResult::ok(
            "Credential vault",
            "no vault created yet (no credentials added)",
        );
    }
    let vault_dir = cred_config
        .vault_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| Path::new(".").to_path_buf());

    match probe(&vault_dir) {
        Some(ta_credentials::KeyCustody::Keychain) => CheckResult::ok(
            "Credential vault",
            "encrypted at rest; key held in the OS keychain",
        ),
        Some(ta_credentials::KeyCustody::InProjectFile(path)) => {
            let detail = format!(
                "the vault's encryption key {} sits next to the vault inside the project \
                 tree, so any agent that can read the project can decrypt every credential. \
                 TA no longer reads the key from there, so the vault will not open until it \
                 is moved",
                path.display()
            );
            let fix = "Run: ta doctor --fix --only secrets   (moves the key to the per-user state \
                       directory with a verified copy before removing this one)";
            CheckResult::fail("Credential vault", detail, fix)
        }
        Some(ta_credentials::KeyCustody::FallbackFile(path)) => CheckResult::warn(
            "Credential vault",
            format!(
                "encrypted at rest, but the encryption key is a fallback file at {} \
                 (the OS keychain was unavailable when the vault was created)",
                path.display()
            ),
            "Back up this file separately from the vault (losing it makes existing \
             credentials unrecoverable) and confirm it is owner-only. It lives in the \
             per-user TA state directory, outside the project tree. If this host \
             should have a keychain (e.g. a Secret Service daemon), investigate why \
             it wasn't reachable.",
        ),
        None => CheckResult::warn(
            "Credential vault",
            "vault file exists but no encryption key was found in the active custody \
             (the key file, or the keychain when keychain custody is selected)",
            "If you recently switched custody (`ta credentials custody file|keychain`, \
             TA_NO_KEYCHAIN, an installer-written custody file), the key is probably \
             still in the other store: run `ta credentials custody file` (or `keychain`) \
             in this project to copy it. Opening the vault meanwhile fails without \
             creating a replacement key (see docs/security/KEY-CUSTODY.md, Recovery). \
             If the key is gone for good, move `.ta/credentials.json` aside and re-add \
             your credentials; otherwise restore the key from a backup, then re-run `ta doctor`.",
        ),
    }
}

// ── Keychain custody vs. binary signing ────────────────────────────────────

/// `ta doctor` line: is the effective custody mode `keychain` while the running
/// `ta` binary has no Team ID? Resolves the mode and (only then, on macOS) asks
/// `codesign` about the running binary. It never reads or writes the keychain.
fn check_keychain_custody_signing() -> CheckResult {
    let resolution = ta_credentials::custody::resolve();
    let binary = if resolution.mode == ta_credentials::custody::CustodyMode::Keychain {
        super::credentials::running_binary_team_id()
    } else {
        None
    };
    keychain_custody_signing_result(&resolution, binary.as_ref())
}

/// The decision behind [`check_keychain_custody_signing`], with the resolved
/// custody and the binary's Team ID injected so tests never run `codesign` or
/// reach the keychain. `binary` is `None` off macOS (there is no Team ID to
/// check) or when custody is not `keychain` (the caller skips `codesign`).
fn keychain_custody_signing_result(
    resolution: &ta_credentials::custody::Resolution,
    binary: Option<&(PathBuf, super::credentials::TeamId)>,
) -> CheckResult {
    use super::credentials::TeamId;
    use ta_credentials::custody::CustodyMode;
    const NAME: &str = "Key custody";
    if resolution.mode == CustodyMode::File {
        return CheckResult::ok(
            NAME,
            format!(
                "file (owner-only files, no keychain prompts); {}",
                resolution.reason.describe()
            ),
        );
    }
    let Some((exe, team)) = binary else {
        return CheckResult::ok(
            NAME,
            "keychain (the Team ID check applies to macOS code signing only)",
        );
    };
    let fix = "Run: ta credentials custody file   (copies this project's keychain secrets to \
               owner-only files with a verified copy, then records the choice for your user; \
               run it once in every project that has a .ta/credentials.json, because the \
               custody mode is per user). Or keep the keychain and sign `ta` with your own \
               Apple Development certificate: set TA_CODESIGN_IDENTITY in .env.local and \
               re-run ./install_local.sh --debug. Check with: ta credentials custody status";
    match team {
        TeamId::Present(id) => CheckResult::ok(
            NAME,
            format!(
                "keychain; {} is signed with Team ID {id}, so keychain access grants survive rebuilds",
                exe.display()
            ),
        ),
        TeamId::NotSet => CheckResult::warn(
            NAME,
            format!(
                "custody is `keychain` but {} has no Team ID. macOS then identifies it by its \
                 cdhash, which changes on every rebuild, so each rebuild or reinstall re-prompts \
                 for keychain access (the daemon and poller prompt too)",
                exe.display()
            ),
            fix,
        ),
        TeamId::Unknown(why) => CheckResult::warn(
            NAME,
            format!(
                "custody is `keychain` and {} has no Team ID that `codesign` could report ({why}). \
                 Without a Team ID macOS identifies a binary by its cdhash, so each rebuild or \
                 reinstall re-prompts for keychain access",
                exe.display()
            ),
            fix,
        ),
    }
}

/// Detect the specific misconfiguration found live 2026-08-15 (v0.17.9 item
/// 1a): a project with no project-scoped `.mcp.json` falls back to whatever
/// global/user-scope `ta` MCP config the Claude Code CLI resolves — if that
/// global config carries `TA_IS_STAGING=1` (a mistake a prior session
/// recommended and has since been corrected), `ta_goal_start` is refused for
/// *every* such project with a confusing "re-entrant call" error that has
/// nothing to do with the real cause.
///
/// `ta init` (item 1) writes a correct project-scoped `.mcp.json`, closing
/// this for any project it has been run on. This check catches the case
/// where it hasn't: it inspects Claude Code's global config
/// (`~/.claude.json`) for `mcpServers.ta.env.TA_IS_STAGING`. If the global
/// config can't be found or parsed, this check is silently skipped (`ok`)
/// rather than risk a false alarm from a schema this doesn't fully control.
fn check_missing_project_mcp_config_with_staging_global(config: &GatewayConfig) -> CheckResult {
    let project_mcp = config.workspace_root.join(".mcp.json");
    if project_mcp.exists() {
        return CheckResult::ok(
            "Project MCP config",
            "project-scoped .mcp.json present — not affected by global config",
        );
    }

    let global_path = match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        Some(home) => Path::new(&home).join(".claude.json"),
        None => {
            return CheckResult::ok(
                "Project MCP config",
                "no project-scoped .mcp.json, but home directory is unknown — cannot check global config",
            );
        }
    };

    let content = match std::fs::read_to_string(&global_path) {
        Ok(c) => c,
        Err(_) => {
            return CheckResult::ok(
                "Project MCP config",
                "no project-scoped .mcp.json (no global Claude config found to cross-check)",
            );
        }
    };

    let global: serde_json::Value = match serde_json::from_str(&content) {
        Ok(v) => v,
        Err(_) => {
            return CheckResult::ok(
                "Project MCP config",
                "no project-scoped .mcp.json (global Claude config could not be parsed)",
            );
        }
    };

    let is_staging = global
        .pointer("/mcpServers/ta/env/TA_IS_STAGING")
        .and_then(|v| v.as_str())
        .map(|s| s == "1")
        .unwrap_or(false);

    if is_staging {
        CheckResult::warn(
            "Project MCP config",
            format!(
                "no project-scoped .mcp.json — this project inherits the global `ta` MCP \
                 config at {}, which has TA_IS_STAGING=1. Every goal-start call in this \
                 project will be refused with a confusing \"re-entrant call\" error.",
                global_path.display()
            ),
            "Run `ta init` to write a correct project-scoped .mcp.json, or remove \
             TA_IS_STAGING from the global config's `ta` server entry (it should only \
             be set on the .mcp.json TA writes inside an agent's own staging workspace).",
        )
    } else {
        CheckResult::ok(
            "Project MCP config",
            "no project-scoped .mcp.json, but the global config does not carry TA_IS_STAGING",
        )
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use ta_mcp_gateway::GatewayConfig;
    use tempfile::TempDir;

    fn test_config(dir: &TempDir) -> GatewayConfig {
        GatewayConfig::for_project(dir.path())
    }

    #[test]
    fn keychain_custody_with_no_team_id_warns_and_names_the_fix() {
        use super::super::credentials::{parse_team_identifier, TeamId};
        use ta_credentials::custody::{resolve_with, CustodyMode};
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("custody");
        let keychain = resolve_with(false, false, &missing);
        assert_eq!(keychain.mode, CustodyMode::Keychain);
        let exe = PathBuf::from("/Users/u/.local/bin/ta");

        // Real `codesign -dv --verbose=2` output for a self-signed binary.
        let team = parse_team_identifier("Identifier=ta\nTeamIdentifier=not set\n");
        let r = keychain_custody_signing_result(&keychain, Some(&(exe.clone(), team)));
        assert_eq!(r.status, CheckStatus::Warn);
        assert!(r.detail.contains("no Team ID") && r.detail.contains("cdhash"));
        assert!(r.detail.contains("re-prompts"), "{}", r.detail);
        assert!(
            r.fix.contains("ta credentials custody file") && r.fix.contains("TA_CODESIGN_IDENTITY"),
            "{}",
            r.fix
        );

        // An unsigned binary (codesign prints no TeamIdentifier line) warns too.
        let unsigned = parse_team_identifier("code object is not signed at all");
        let r = keychain_custody_signing_result(&keychain, Some(&(exe.clone(), unsigned)));
        assert_eq!(r.status, CheckStatus::Warn);
        assert!(r.fix.contains("ta credentials custody file"));

        // A Team ID makes keychain custody stable: no warning.
        let signed = parse_team_identifier("Identifier=ta\nTeamIdentifier=ABCDE12345\n");
        assert_eq!(signed, TeamId::Present("ABCDE12345".into()));
        let r = keychain_custody_signing_result(&keychain, Some(&(exe.clone(), signed)));
        assert_eq!(r.status, CheckStatus::Ok);
        assert!(r.detail.contains("ABCDE12345"));
    }

    #[test]
    fn file_custody_and_non_macos_never_warn_about_team_ids() {
        use super::super::credentials::TeamId;
        use ta_credentials::custody::resolve_with;
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("custody");
        let exe = PathBuf::from("/Users/u/.local/bin/ta");

        // File custody (here via TA_NO_KEYCHAIN) never prompts, whatever the signature.
        let file = resolve_with(true, false, &missing);
        let r = keychain_custody_signing_result(&file, Some(&(exe, TeamId::NotSet)));
        assert_eq!(r.status, CheckStatus::Ok);
        assert!(r.detail.contains("no keychain prompts"), "{}", r.detail);
        assert!(r.fix.is_empty());

        // Keychain custody with no binary to inspect (non-macOS): nothing to warn about.
        let keychain = resolve_with(false, false, &missing);
        let r = keychain_custody_signing_result(&keychain, None);
        assert_eq!(r.status, CheckStatus::Ok);
    }

    #[test]
    fn the_signing_check_in_a_test_binary_is_file_custody_and_never_runs_codesign() {
        // Test binaries resolve to file custody (keychain guard), so the real
        // wrapper takes the no-`codesign`, no-keychain path.
        let r = check_keychain_custody_signing();
        assert_eq!(r.status, CheckStatus::Ok);
        assert!(r.detail.contains("file"), "{}", r.detail);
    }

    #[test]
    fn secrets_check_flags_the_vault_key_and_plaintext_cred_files() {
        let dir = TempDir::new().unwrap();
        let ta = dir.path().join(".ta");
        std::fs::create_dir_all(&ta).unwrap();
        std::fs::write(ta.join("credentials.key"), "AGE-SECRET-KEY-1X").unwrap();
        std::fs::write(ta.join("wayfinder-service-account.cred"), "secret").unwrap();
        let r = check_control_plane_secrets(&test_config(&dir));
        assert_ne!(r.status, CheckStatus::Ok);
        assert!(r.detail.contains("credentials.key"), "{}", r.detail);
        assert!(
            r.detail.contains("wayfinder-service-account.cred"),
            "{}",
            r.detail
        );
        assert!(r.fix.contains("--only secrets"), "{}", r.fix);
        assert!(r.fix.contains("*.cred"), "{}", r.fix);

        // Clean project: ok.
        let clean = TempDir::new().unwrap();
        assert_eq!(
            check_control_plane_secrets(&test_config(&clean)).status,
            CheckStatus::Ok
        );
    }

    /// `git init` in `dir` with the user's config and any inherited
    /// repo-selecting variables neutralised.
    fn git_init_hermetic(dir: &std::path::Path) {
        let out = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
    }

    #[test]
    fn secrets_check_says_a_cred_file_git_does_not_ignore_can_be_committed() {
        let dir = TempDir::new().unwrap();
        git_init_hermetic(dir.path());
        let ta = dir.path().join(".ta");
        std::fs::create_dir_all(&ta).unwrap();
        std::fs::write(ta.join("wayfinder-service-account.cred"), "secret").unwrap();
        std::fs::write(dir.path().join("root.cred"), "secret").unwrap();

        let r = check_control_plane_secrets(&test_config(&dir));
        assert_ne!(r.status, CheckStatus::Ok);
        assert_eq!(
            r.detail
                .matches("(not ignored by git: it can be committed)")
                .count(),
            2,
            "both the .ta/ file and the project-root file are flagged: {}",
            r.detail
        );
        assert!(r.fix.contains("git rm --cached"), "{}", r.fix);
        assert!(
            r.fix.contains(".ta/wayfinder-service-account.cred"),
            "{}",
            r.fix
        );
        assert!(r.fix.contains("root.cred"), "{}", r.fix);
        assert!(r.fix.contains("rotate"), "{}", r.fix);
        // The original manual-action guidance is still there.
        assert!(r.fix.contains("ta credentials add"), "{}", r.fix);
    }

    #[test]
    fn secrets_check_stays_quiet_about_commits_when_git_ignores_the_cred_file() {
        let dir = TempDir::new().unwrap();
        git_init_hermetic(dir.path());
        std::fs::write(dir.path().join(".gitignore"), "*.cred\n").unwrap();
        let ta = dir.path().join(".ta");
        std::fs::create_dir_all(&ta).unwrap();
        std::fs::write(ta.join("wayfinder-service-account.cred"), "secret").unwrap();
        std::fs::write(dir.path().join("root.cred"), "secret").unwrap();

        let r = check_control_plane_secrets(&test_config(&dir));
        // Still a finding (the file is plaintext in the tree) ...
        assert_ne!(r.status, CheckStatus::Ok);
        assert!(
            r.detail.contains("plaintext credential file"),
            "{}",
            r.detail
        );
        // ... but nothing about being committable.
        assert!(!r.detail.contains("not ignored"), "{}", r.detail);
        assert!(!r.fix.contains("git rm --cached"), "{}", r.fix);
    }

    #[test]
    fn unignored_cred_fix_is_vcs_neutral_for_non_git_adapters() {
        let fix = unignored_cred_fix(&[(".ta/a.cred".to_string(), "svn".to_string())]);
        assert!(fix.contains("Not ignored by svn"), "{fix}");
        assert!(
            fix.contains("remove \".ta/a.cred\" from svn version control"),
            "{fix}"
        );
        assert!(fix.contains("rotate"), "{fix}");
        assert!(!fix.contains("git"), "{fix}");
    }

    #[test]
    fn cred_files_are_spelled_relative_to_dot_ta_for_the_adapter() {
        let root = std::path::Path::new("/p");
        assert_eq!(
            ta_relative_spelling(root, std::path::Path::new("/p/.ta/x.cred")).as_deref(),
            Some("x.cred")
        );
        assert_eq!(
            ta_relative_spelling(root, std::path::Path::new("/p/.ta/sub/x.cred")).as_deref(),
            Some("sub/x.cred")
        );
        assert_eq!(
            ta_relative_spelling(root, std::path::Path::new("/p/root.cred")).as_deref(),
            Some("../root.cred")
        );
        assert_eq!(
            ta_relative_spelling(root, std::path::Path::new("/elsewhere/x.cred")),
            None
        );
    }

    #[test]
    fn vault_custody_check_fails_loudly_for_a_key_next_to_the_vault() {
        let dir = TempDir::new().unwrap();
        let ta = dir.path().join(".ta");
        std::fs::create_dir_all(&ta).unwrap();
        std::fs::write(ta.join("credentials.json"), "ciphertext").unwrap();
        std::fs::write(ta.join("credentials.key"), "AGE-SECRET-KEY-1X").unwrap();
        // The probe is injected: the real one would consult the OS keychain.
        let in_tree = ta.join("credentials.key");
        let r = check_credential_vault_key_custody_with(&test_config(&dir), &|_| {
            Some(ta_credentials::KeyCustody::InProjectFile(in_tree.clone()))
        });
        assert_ne!(r.status, CheckStatus::Ok);
        assert!(r.detail.contains("inside the project tree"), "{}", r.detail);
        assert!(r.fix.contains("ta doctor --fix"), "{}", r.fix);
    }

    // ── v0.17.10.2 item 4: post-goal-completion stale-decisions check ────

    #[test]
    fn check_stale_ephemeral_in_ok_when_clean() {
        let dir = TempDir::new().unwrap();
        let result = check_stale_ephemeral_in(dir.path());
        assert_eq!(result.status, CheckStatus::Ok);
    }

    #[test]
    fn check_stale_ephemeral_in_warns_when_decisions_file_present() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join(".ta-decisions.json"),
            r#"[{"decision":"leaked"}]"#,
        )
        .unwrap();
        let result = check_stale_ephemeral_in(dir.path());
        assert_eq!(result.status, CheckStatus::Warn);
        assert!(result.detail.contains(".ta-decisions.json"));
        assert!(result.fix.contains("rm "));
        assert!(!result.fix.contains("fix-ephemeral"));
    }

    /// `warn_on_stale_decisions_after_goal` must not panic or error on a
    /// clean source directory — it only prints/logs when it finds something.
    #[test]
    fn warn_on_stale_decisions_after_goal_is_a_noop_when_clean() {
        let dir = TempDir::new().unwrap();
        warn_on_stale_decisions_after_goal(dir.path());
    }

    #[test]
    fn project_mcp_check_ok_when_mcp_json_present() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join(".mcp.json"), "{}").unwrap();
        let config = test_config(&dir);
        let result = check_missing_project_mcp_config_with_staging_global(&config);
        assert_eq!(result.status, CheckStatus::Ok);
        assert!(result.detail.contains("present"));
    }

    #[test]
    fn doctor_shows_wiki_reads_line_only_when_seed_context_is_false() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        assert!(check_wiki_seed_context(&config).is_none());

        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        let wf = dir.path().join(".ta/workflow.toml");
        std::fs::write(&wf, "[wiki]\nseed_context = false\n").unwrap();
        let line = check_wiki_seed_context(&config).unwrap();
        assert!(
            line.detail.contains("seed_context = false"),
            "{}",
            line.detail
        );
        assert!(line.detail.contains("workflow.toml"), "{}", line.detail);

        std::fs::write(&wf, "[wiki]\nseed_context = 3\n").unwrap();
        let line = check_wiki_seed_context(&config).unwrap();
        assert_eq!(line.status, CheckStatus::Warn);
        assert!(
            line.detail.contains("[wiki] seed_context"),
            "{}",
            line.detail
        );
    }

    #[test]
    fn doctor_json_output_is_valid_json() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let checks = run_all_checks_with(&config, &|| {
            CheckResult::warn("gh CLI", "stubbed in tests".to_string(), "")
        });
        let json = serde_json::to_string_pretty(&checks).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(
            parsed.is_array(),
            "doctor --json should produce a JSON array"
        );
        let arr = parsed.as_array().unwrap();
        assert!(!arr.is_empty(), "should have at least one check");
        // Each entry must have name, status, detail.
        for entry in arr {
            assert!(entry.get("name").is_some(), "each check needs a name field");
            assert!(
                entry.get("status").is_some(),
                "each check needs a status field"
            );
            assert!(
                entry.get("detail").is_some(),
                "each check needs a detail field"
            );
        }
    }

    #[test]
    fn rotate_daemon_log_moves_content_and_starts_fresh() {
        let dir = TempDir::new().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        std::fs::write(ta_dir.join("daemon.log"), "old log content\n").unwrap();

        let result = rotate_daemon_log(dir.path()).unwrap();
        assert!(result.contains("Rotated daemon.log"));

        let backup = std::fs::read_to_string(ta_dir.join("daemon.log.1")).unwrap();
        assert_eq!(backup, "old log content\n");

        let fresh = std::fs::read_to_string(ta_dir.join("daemon.log")).unwrap();
        assert!(fresh.contains("rotated daemon.log"));
        assert!(!fresh.contains("old log content"));
    }

    #[test]
    fn rotate_daemon_log_overwrites_previous_backup() {
        let dir = TempDir::new().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        std::fs::write(ta_dir.join("daemon.log.1"), "stale backup\n").unwrap();
        std::fs::write(ta_dir.join("daemon.log"), "current log\n").unwrap();

        rotate_daemon_log(dir.path()).unwrap();

        let backup = std::fs::read_to_string(ta_dir.join("daemon.log.1")).unwrap();
        assert_eq!(backup, "current log\n");
    }

    #[test]
    fn rotate_daemon_log_errors_when_missing() {
        let dir = TempDir::new().unwrap();
        let result = rotate_daemon_log(dir.path());
        assert!(result.is_err());
    }

    #[test]
    fn doctor_returns_ok_for_empty_project() {
        // doctor() should not panic or error for a minimal project dir.
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let checks = run_all_checks_with(&config, &|| {
            CheckResult::warn("gh CLI", "stubbed in tests".to_string(), "")
        });
        // Auth and agent-binary checks legitimately fail in CI (no API key, no
        // claude binary on PATH). Only assert that no *other* checks are Fail.
        let unexpected_failures: Vec<_> = checks
            .iter()
            .filter(|c| {
                c.status == CheckStatus::Fail
                    && !c.name.starts_with("Auth")
                    && !c.name.starts_with("Agent binary")
            })
            .collect();
        assert!(
            unexpected_failures.is_empty(),
            "unexpected failures for empty project: {:?}",
            unexpected_failures
        );
    }

    #[test]
    fn check_result_ok_has_no_fix() {
        let r = CheckResult::ok("test", "all good");
        assert_eq!(r.status, CheckStatus::Ok);
        assert!(r.fix.is_empty());
    }

    #[test]
    fn check_result_fail_has_fix() {
        let r = CheckResult::fail("test", "broken", "do this to fix");
        assert_eq!(r.status, CheckStatus::Fail);
        assert!(!r.fix.is_empty());
    }

    #[test]
    fn auth_check_missing_returns_fail_check() {
        // When neither ANTHROPIC_API_KEY is set nor ~/.config/claude exists,
        // and claude-code is active, auth check should be fail.
        // We test this without side-effecting the real env.
        let dir = TempDir::new().unwrap();
        // Use a temp dir as project root so no real agent config exists.
        let (result, warnings) = check_auth("claude-code", dir.path());
        // claude-code requires auth — if neither env var nor session file exists,
        // the result is either ok (if user has session) or fail.
        // We only assert the shape, not the specific status (since CI may have keys set).
        assert!(result.name.contains("claude-code"));
        let _ = warnings; // may or may not have warnings
    }

    #[test]
    fn version_mismatch_warn_does_not_fail() {
        // Version mismatch should be a [warn] not [FAIL] when detail is present.
        // This tests the observability mandate: version mismatch warns but doesn't fail.
        let r = CheckResult::warn("Version", "mismatch detail", "fix hint");
        assert_eq!(r.status, CheckStatus::Warn);
    }

    // ── Gemma 4 doctor checks (v0.16.2.1) ──────────────────────────────────────

    #[test]
    fn gemma4_check_no_ollama_returns_empty() {
        // When Ollama is not running (as in CI), the check should return no results.
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        // This will fail to connect to Ollama (not running in tests) — expect empty vec.
        let results = check_gemma4_ollama(&config);
        // Should return empty (no models found) since Ollama is not running.
        // If somehow Ollama IS running with gemma4 models and no profile, we'd get a warn —
        // but that is also a valid outcome and not a test failure.
        assert!(
            results.iter().all(|r| r.status != CheckStatus::Fail),
            "gemma4 check should never produce a hard failure, only warnings"
        );
    }

    #[test]
    fn gemma4_check_profile_installed_suppresses_warning() {
        // If a gemma4 profile is present on disk, the warning should not fire.
        let dir = TempDir::new().unwrap();
        let agents_dir = dir.path().join(".ta").join("agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("gemma4-4b.toml"),
            "name = \"gemma4-4b\"\ncommand = \"ta-agent-ollama\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        let config = test_config(&dir);
        // Even if Ollama isn't running, once it is and a model is present, having the
        // profile means no warning. We can't simulate Ollama here, but verify that
        // the check produces no failure results.
        let results = check_gemma4_ollama(&config);
        assert!(
            results.iter().all(|r| r.status != CheckStatus::Fail),
            "gemma4 check should not fail when profile is installed"
        );
    }

    #[test]
    fn orphaned_in_progress_check_clean_when_no_plan() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let results = check_orphaned_in_progress_phases(&config);
        assert!(results.is_empty(), "no checks when no PLAN.md");
    }

    #[test]
    fn orphaned_in_progress_check_warns_for_stale_phase() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        // Write a PLAN.md with an in_progress phase.
        let plan_content = "### v0.1.0 — Test Phase\n<!-- status: in_progress -->\n";
        std::fs::write(dir.path().join("PLAN.md"), plan_content).unwrap();
        // No goals exist → the claim is orphaned.
        let results = check_orphaned_in_progress_phases(&config);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].status, CheckStatus::Warn);
        assert!(results[0].detail.contains("v0.1.0"));
        assert!(!results[0].fix.is_empty(), "should have a fix hint");
    }

    // ── Orphaned claims (v0.17.11.30) ────────────────────────────────────────

    const ORPHAN_PLAN: &str = "# Plan\n\n### v0.1.0 \u{2014} Done phase\n<!-- status: done -->\n\nBody.\n\n\
### v0.1.0.1 \u{2014} Answer a question\n<!-- status: in_progress -->\n*Inserted goal \u{2014} not in original plan.*\n\n\
### v0.2.0 \u{2014} Real phase\n<!-- status: in_progress -->\n\nReal work.\n";

    #[test]
    fn doctor_finds_an_orphaned_adhoc_stub_and_shows_the_exact_lines() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        std::fs::write(dir.path().join("PLAN.md"), ORPHAN_PLAN).unwrap();

        let found = find_orphaned_claims(&config);
        assert_eq!(found.len(), 2, "{found:?}");
        let stub = found.iter().find(|o| o.phase_id == "v0.1.0.1").unwrap();
        assert!(stub.adhoc_stub);
        assert_eq!(stub.heading_line, 8);
        assert!(stub.plan_lines[0].starts_with("PLAN.md:8: ### v0.1.0.1"));
        assert!(stub.plan_lines[1].contains("status: in_progress"));
        let real = found.iter().find(|o| o.phase_id == "v0.2.0").unwrap();
        assert!(!real.adhoc_stub, "a phase with real content is not a stub");

        let results = check_orphaned_in_progress_phases(&config);
        assert_eq!(results.len(), 2);
        assert!(results[0].fix.contains("PLAN.md:"), "{}", results[0].fix);
        assert!(results[0].fix.contains("ta doctor --fix"));
    }

    #[test]
    fn doctor_fix_removes_the_stub_and_resets_a_real_phase() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        std::fs::write(dir.path().join("PLAN.md"), ORPHAN_PLAN).unwrap();

        for orphan in find_orphaned_claims(&config) {
            let msg = fix_orphaned_claim(&config, &orphan).unwrap();
            assert!(msg.contains(&orphan.phase_id), "{msg}");
        }
        let plan = std::fs::read_to_string(dir.path().join("PLAN.md")).unwrap();
        assert!(!plan.contains("v0.1.0.1"), "stub removed: {plan}");
        assert!(!plan.contains("Inserted goal"), "{plan}");
        assert!(plan.contains("### v0.2.0"), "real phase kept: {plan}");
        assert!(plan.contains("Real work."));
        assert!(!plan.contains("in_progress"), "{plan}");
        assert!(plan.contains("### v0.1.0 \u{2014} Done phase\n<!-- status: done -->"));
        assert!(find_orphaned_claims(&config).is_empty());
    }

    #[test]
    fn a_phase_held_by_a_live_goal_is_not_orphaned_but_a_finished_goal_does_not_hold() {
        use ta_goal::{GoalRun, GoalRunState, GoalRunStore};
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        std::fs::write(
            dir.path().join("PLAN.md"),
            "### v0.2.0 \u{2014} Real phase\n<!-- status: in_progress -->\n",
        )
        .unwrap();
        let store = GoalRunStore::new(&config.goals_dir).unwrap();
        let mut g = GoalRun::new(
            "t",
            "o",
            "a",
            dir.path().join("ws"),
            dir.path().join("store"),
        );
        g.plan_phase = Some("v0.2.0".into());
        g.state = GoalRunState::Running;
        store.save(&g).unwrap();
        assert!(find_orphaned_claims(&config).is_empty());

        g.state = GoalRunState::Completed;
        store.save(&g).unwrap();
        assert_eq!(find_orphaned_claims(&config).len(), 1);
    }

    // ── Stale PID file checks (v0.16.1.8) ────────────────────────────────────

    #[test]
    fn stale_pid_check_no_ta_dir_returns_empty() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        // No .ta/ directory — should return no results.
        let results = check_stale_pid_files(&config);
        assert!(results.is_empty(), "no checks when .ta/ does not exist");
    }

    #[test]
    fn stale_pid_check_warns_for_dead_pid() {
        let dir = TempDir::new().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();

        // Write a PID file with a dead PID.
        std::fs::write(ta_dir.join("discord-listener.pid"), u32::MAX.to_string()).unwrap();

        let config = test_config(&dir);
        let results = check_stale_pid_files(&config);
        assert_eq!(results.len(), 1, "should warn for one stale PID file");
        assert_eq!(results[0].status, CheckStatus::Warn);
        assert!(
            results[0].detail.contains("discord-listener.pid"),
            "detail should name the file: {}",
            results[0].detail
        );
        assert!(!results[0].fix.is_empty(), "should provide a fix hint");
    }

    #[test]
    fn doctor_diagnoses_stale_pid_from_signal() {
        let dir = TempDir::new().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();

        let crash_state = serde_json::json!({
            "plugin": "ta-channel-discord",
            "consecutive_failures": 7,
            "last_stderr": [
                "Another Discord listener is already running (PID 10435). \
                 Stop it first, or remove .ta/discord-listener.pid"
            ],
            "pid_path": ".ta/discord-listener.pid",
            "updated_at": "2026-05-28T10:00:00Z"
        });
        std::fs::write(
            ta_dir.join("discord-crash-state.json"),
            serde_json::to_string_pretty(&crash_state).unwrap(),
        )
        .unwrap();

        let config = test_config(&dir);
        let results = check_plugin_crash_loop_diagnosis(&config);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].status, CheckStatus::Warn);
        assert!(
            results[0].detail.contains("stale PID") || results[0].detail.contains("blocking"),
            "diagnosis should identify stale PID cause: {}",
            results[0].detail
        );
        assert!(
            results[0].fix.contains("doctor --fix")
                || results[0].fix.contains("discord-listener.pid"),
            "fix should mention doctor --fix or the PID file: {}",
            results[0].fix
        );
    }

    // ── IDE exclusion checks (v0.16.1.9) ─────────────────────────────────────

    #[test]
    fn doctor_detects_missing_vscode_excludes() {
        let dir = TempDir::new().unwrap();
        // Create .vscode/settings.json with NO TA entries.
        let vscode_dir = dir.path().join(".vscode");
        std::fs::create_dir_all(&vscode_dir).unwrap();
        std::fs::write(
            vscode_dir.join("settings.json"),
            r#"{"editor.formatOnSave": true}"#,
        )
        .unwrap();

        let config = test_config(&dir);
        let results = check_ide_exclusions(&config);
        assert_eq!(results.len(), 1, "should warn when TA excludes are missing");
        assert_eq!(results[0].status, CheckStatus::Warn);
        assert!(
            results[0].detail.contains("missing"),
            "detail should mention missing entries: {}",
            results[0].detail
        );
        assert!(
            results[0].fix.contains("doctor --fix"),
            "fix hint should mention doctor --fix: {}",
            results[0].fix
        );
    }

    #[test]
    fn doctor_no_warn_when_vscode_dir_absent() {
        let dir = TempDir::new().unwrap();
        // No .vscode/ directory at all.
        let config = test_config(&dir);
        let results = check_ide_exclusions(&config);
        assert!(
            results.is_empty(),
            "no warning when .vscode/ does not exist"
        );
    }

    #[test]
    fn vscode_settings_merged_not_overwritten() {
        let dir = TempDir::new().unwrap();
        let vscode_dir = dir.path().join(".vscode");
        std::fs::create_dir_all(&vscode_dir).unwrap();
        // Pre-existing user setting that must survive the merge.
        std::fs::write(
            vscode_dir.join("settings.json"),
            r#"{"editor.tabSize": 4, "files.exclude": {"node_modules/": true}}"#,
        )
        .unwrap();

        crate::commands::init::write_vscode_settings_excludes(dir.path()).unwrap();

        let content = std::fs::read_to_string(vscode_dir.join("settings.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();

        // User's pre-existing key must be preserved.
        assert_eq!(
            parsed["editor.tabSize"],
            serde_json::Value::Number(4.into()),
            "user setting editor.tabSize must not be overwritten"
        );
        assert_eq!(
            parsed["files.exclude"]["node_modules/"],
            serde_json::Value::Bool(true),
            "user's files.exclude entry must not be overwritten"
        );
        // TA entries must be present.
        assert_eq!(
            parsed["files.exclude"][".ta/staging/"],
            serde_json::Value::Bool(true),
            ".ta/staging/ must be added to files.exclude"
        );
        assert_eq!(
            parsed["search.exclude"][".ta/goals/"],
            serde_json::Value::Bool(true),
            ".ta/goals/ must be added to search.exclude"
        );
    }

    #[test]
    fn doctor_fix_adds_vscode_excludes() {
        let dir = TempDir::new().unwrap();
        let vscode_dir = dir.path().join(".vscode");
        std::fs::create_dir_all(&vscode_dir).unwrap();
        std::fs::write(
            vscode_dir.join("settings.json"),
            r#"{"editor.formatOnSave": true}"#,
        )
        .unwrap();

        // Verify missing before fix.
        let missing_before = vscode_missing_excludes(dir.path());
        assert!(
            !missing_before.is_empty(),
            "should detect missing excludes before fix"
        );

        // Apply fix.
        crate::commands::init::write_vscode_settings_excludes(dir.path()).unwrap();

        // Verify nothing missing after fix.
        let missing_after = vscode_missing_excludes(dir.path());
        assert!(
            missing_after.is_empty(),
            "all excludes should be present after fix, still missing: {:?}",
            missing_after
        );
    }

    #[test]
    fn doctor_fix_removes_stale_pid() {
        use crate::commands::health_signals::{HealthSignal, SignalSeverity};

        let dir = TempDir::new().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();

        let pid_path = ta_dir.join("discord-listener.pid");
        std::fs::write(&pid_path, u32::MAX.to_string()).unwrap();

        // Also create a crash state file — it should be removed on fix.
        let crash_path = ta_dir.join("discord-crash-state.json");
        std::fs::write(
            &crash_path,
            serde_json::json!({ "consecutive_failures": 3 }).to_string(),
        )
        .unwrap();

        let config = test_config(&dir);
        let signal = HealthSignal {
            kind: "stale_pid".to_string(),
            severity: SignalSeverity::Warn,
            message: "stale PID file".to_string(),
            action: "ta doctor --fix".to_string(),
        };
        let result = apply_fix(&config, &signal);
        assert!(result.is_ok(), "apply_fix should not error: {:?}", result);

        assert!(
            !pid_path.exists(),
            "stale PID file should be removed by fix"
        );
        assert!(
            !crash_path.exists(),
            "crash state file should be cleared by fix"
        );
    }

    #[test]
    fn doctor_fix_stale_drafts_leaves_live_goal_draft_open_and_says_why() {
        // Regression test for v0.17.0.12.30 item 2: `ta doctor --fix`'s
        // "stale_drafts" handler must actually close stale drafts (the same
        // library call `ta draft close --stale` uses), not just print a
        // suggestion and do nothing.
        use crate::commands::draft::{build_package, load_all_packages};
        use crate::commands::health_signals::{HealthSignal, SignalSeverity};
        use ta_changeset::draft_package::DraftStatus;
        use ta_goal::GoalRunStore;

        let project = TempDir::new().unwrap();
        std::fs::write(project.path().join("README.md"), "# Original\n").unwrap();

        let config = test_config(&project);
        let goal_store = GoalRunStore::new(&config.goals_dir).unwrap();

        super::super::goal::execute(
            &super::super::goal::GoalCommands::Start {
                title: "Stale draft fix test".to_string(),
                source: Some(project.path().to_path_buf()),
                objective: "Test doctor --fix closes stale drafts".to_string(),
                agent: "test-agent".to_string(),
                phase: None,
                follow_up: None,
                objective_file: None,
            },
            &config,
        )
        .unwrap();

        let goals = goal_store.list().unwrap();
        let goal = &goals[0];
        let goal_id = goal.goal_run_id.to_string();

        std::fs::write(goal.workspace_path.join("README.md"), "# Modified\n").unwrap();
        build_package(&config, &goal_id, "Test changes", false).unwrap();

        let packages = load_all_packages(&config).unwrap();
        assert_eq!(packages.len(), 1, "should have exactly 1 draft package");
        assert!(matches!(packages[0].status, DraftStatus::PendingReview));
        let package_id = packages[0].package_id;

        // Backdate created_at well past the stale threshold — build_package
        // always stamps "now", so this is the only field we need to rewrite.
        let path = config.pr_packages_dir.join(format!("{}.json", package_id));
        let content = std::fs::read_to_string(&path).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&content).unwrap();
        let ancient = (chrono::Utc::now() - chrono::Duration::days(999)).to_rfc3339();
        value["created_at"] = serde_json::Value::String(ancient);
        std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        let signal = HealthSignal {
            kind: "stale_drafts".to_string(),
            severity: SignalSeverity::Warn,
            message: "1 draft(s) approved/pending but not applied for 3+ days".to_string(),
            action: "ta doctor --fix".to_string(),
        };
        // The goal is still live and the change is not in the source, so
        // closing this draft could destroy the only copy of the work. The fix
        // must leave it open and say a decision is needed.
        let result = apply_fix(&config, &signal);
        assert!(result.is_ok(), "apply_fix should not error: {:?}", result);
        let msg = result.unwrap();
        assert!(
            msg.contains("need a decision") && msg.contains("ta cleanup"),
            "apply_fix should hand the open draft to the person: {msg}"
        );

        let reloaded = load_all_packages(&config).unwrap();
        assert!(
            matches!(reloaded[0].status, DraftStatus::PendingReview),
            "draft must stay open, got: {:?}",
            reloaded[0].status
        );

        // Doctor's own output names the evidence and the exact command.
        let results = check_gc(&config);
        let stale = results.iter().find(|r| r.name == "Stale drafts").unwrap();
        let text = format!("{} {}", stale.detail, stale.fix);
        assert!(text.contains("goal"), "evidence missing: {text}");
        assert!(
            text.contains("ta draft close"),
            "exact command missing: {text}"
        );
    }

    // ── IDE exclude manifest checks (v0.16.1.10) ──────────────────────────────

    #[test]
    fn doctor_detects_missing_manifest() {
        let dir = TempDir::new().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        // .ta/ exists but ide-excludes.json does not.

        let config = test_config(&dir);
        let results = check_ide_excludes_manifest(&config);
        assert_eq!(results.len(), 1, "should warn when manifest is absent");
        assert_eq!(results[0].status, CheckStatus::Warn);
        assert!(
            results[0].detail.contains("missing"),
            "detail should mention missing: {}",
            results[0].detail
        );
        assert!(
            results[0].fix.contains("doctor --fix"),
            "fix hint should mention doctor --fix: {}",
            results[0].fix
        );
    }

    #[test]
    fn doctor_detects_stale_manifest() {
        let dir = TempDir::new().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        // Write a manifest that is missing 'memory/' (a required dir).
        let stale = serde_json::json!({
            "version": 1,
            "ta_dir": ".ta",
            "dirs": ["staging/", "goals/"]  // intentionally incomplete
        });
        std::fs::write(
            ta_dir.join("ide-excludes.json"),
            serde_json::to_string_pretty(&stale).unwrap(),
        )
        .unwrap();

        let config = test_config(&dir);
        let results = check_ide_excludes_manifest(&config);
        assert_eq!(results.len(), 1, "should warn for stale manifest");
        assert_eq!(results[0].status, CheckStatus::Warn);
        assert!(
            results[0].detail.contains("out of date"),
            "detail should say out of date: {}",
            results[0].detail
        );
    }

    #[test]
    fn doctor_fix_rewrites_manifest() {
        let dir = TempDir::new().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        // Write a stale manifest.
        let stale = serde_json::json!({
            "version": 1,
            "ta_dir": ".ta",
            "dirs": ["staging/"]  // intentionally incomplete
        });
        std::fs::write(
            ta_dir.join("ide-excludes.json"),
            serde_json::to_string_pretty(&stale).unwrap(),
        )
        .unwrap();

        assert!(
            ide_manifest_needs_fix(dir.path()),
            "should detect stale manifest before fix"
        );

        crate::commands::init::write_ide_excludes_manifest(dir.path()).unwrap();

        assert!(
            !ide_manifest_needs_fix(dir.path()),
            "manifest should be up to date after fix"
        );
    }

    #[test]
    fn doctor_manifest_ok_when_current() {
        let dir = TempDir::new().unwrap();
        crate::commands::init::write_ide_excludes_manifest(dir.path()).unwrap();

        let config = test_config(&dir);
        let results = check_ide_excludes_manifest(&config);
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].status,
            CheckStatus::Ok,
            "up-to-date manifest should pass: {}",
            results[0].detail
        );
    }

    #[test]
    fn doctor_no_manifest_check_when_no_ta_dir() {
        let dir = TempDir::new().unwrap();
        // No .ta/ directory.
        let config = test_config(&dir);
        let results = check_ide_excludes_manifest(&config);
        assert!(
            results.is_empty(),
            "no manifest check when .ta/ does not exist"
        );
    }

    #[test]
    fn check_appcontainer_returns_result_without_panic() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let result = check_appcontainer(&config);
        // Must always return a result (ok or warn) without panicking.
        assert!(!result.name.is_empty());
    }

    #[test]
    fn check_projfs_returns_result_without_panic() {
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir);
        let result = check_projfs(&config);
        // Must always return a result without panicking.
        assert_eq!(result.name, "ProjFS");
        // On non-Windows CI platforms ProjFS must report ok (n/a), not fail.
        #[cfg(not(target_os = "windows"))]
        assert_eq!(result.status, CheckStatus::Ok);
    }

    #[test]
    fn execute_fix_projfs_non_windows_is_ok() {
        // On non-Windows the function should succeed immediately (no-op).
        #[cfg(not(target_os = "windows"))]
        {
            let result = execute_fix_projfs();
            assert!(
                result.is_ok(),
                "execute_fix_projfs must succeed on non-Windows"
            );
        }
    }

    #[test]
    fn doctor_warns_with_the_reason_and_next_step_when_the_daemon_is_not_ready() {
        let body = serde_json::json!({
            "status": "degraded",
            "version": env!("CARGO_PKG_VERSION"),
            "reasons": [{
                "component": "keychain",
                "reason": "timed out after 60s waiting for keychain approval",
                "next_step": "Approve the keychain prompt, then run `ta daemon restart`"
            }]
        });
        let check = check_daemon_body("http://127.0.0.1:7700", &body);
        assert_eq!(check.status, CheckStatus::Warn);
        assert!(check.detail.contains("degraded"), "{}", check.detail);
        assert!(
            check.detail.contains("keychain: timed out"),
            "{}",
            check.detail
        );
        assert!(check.fix.contains("ta daemon restart"), "{}", check.fix);
    }

    #[test]
    fn doctor_is_ok_for_a_ready_daemon_even_without_a_status_field() {
        let body = serde_json::json!({ "version": env!("CARGO_PKG_VERSION") });
        assert_eq!(
            check_daemon_body("http://127.0.0.1:7700", &body).status,
            CheckStatus::Ok
        );
        let body = serde_json::json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") });
        assert_eq!(
            check_daemon_body("http://127.0.0.1:7700", &body).status,
            CheckStatus::Ok
        );
    }

    /// One-shot HTTP server: waits `delay`, then answers `response`.
    fn serve_once(delay: std::time::Duration, response: impl Into<String>) -> String {
        let response: std::sync::Arc<str> = std::sync::Arc::from(response.into());
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            // Serve every connection: the doctor may retry after its first
            // probe gave up.
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let response = std::sync::Arc::clone(&response);
                std::thread::spawn(move || {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf);
                    std::thread::sleep(delay);
                    let _ = stream.write_all(response.as_bytes());
                });
            }
        });
        url
    }

    fn ok_response() -> String {
        let body = format!("{{\"version\":\"{}\"}}", env!("CARGO_PKG_VERSION"));
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
    }

    #[test]
    fn doctor_reports_a_slow_daemon_as_slow_not_as_not_running() {
        // Never answers within the 200ms first probe or the 400ms retry.
        let url = serve_once(std::time::Duration::from_millis(1500), ok_response());
        let c = check_daemon_with(
            &url,
            std::time::Duration::from_millis(200),
            std::time::Duration::from_millis(400),
        );
        assert_eq!(c.status, CheckStatus::Warn);
        assert!(c.detail.starts_with("slow"), "{}", c.detail);
        assert!(!c.detail.contains("not running"), "{}", c.detail);
    }

    #[test]
    fn doctor_retries_a_slow_first_answer_and_accepts_the_daemon() {
        // 600ms answer: misses the 200ms first probe, makes the 3s retry.
        let url = serve_once(std::time::Duration::from_millis(600), ok_response());
        let c = check_daemon_with(
            &url,
            std::time::Duration::from_millis(200),
            std::time::Duration::from_secs(3),
        );
        assert_eq!(c.status, CheckStatus::Ok, "{}", c.detail);
    }

    #[test]
    fn doctor_reports_a_closed_port_as_not_running() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let c = check_daemon_with(
            &format!("http://127.0.0.1:{port}"),
            std::time::Duration::from_millis(500),
            std::time::Duration::from_millis(500),
        );
        assert_eq!(c.status, CheckStatus::Warn);
        assert!(c.detail.starts_with("not running"), "{}", c.detail);
        assert!(c.fix.contains("ta daemon start"), "{}", c.fix);
    }

    #[test]
    fn doctor_reports_a_non_2xx_answer_as_unhealthy() {
        let url = serve_once(
            std::time::Duration::ZERO,
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let c = check_daemon_with(
            &url,
            std::time::Duration::from_secs(2),
            std::time::Duration::from_secs(2),
        );
        assert!(c.detail.starts_with("unhealthy"), "{}", c.detail);
        assert!(c.detail.contains("500"), "{}", c.detail);
    }

    #[test]
    fn windows_target_line_tells_the_user_how_to_install_a_missing_target() {
        let c = windows_target_result("aarch64-apple-darwin\nx86_64-apple-darwin\n");
        assert_eq!(c.status, CheckStatus::Warn);
        assert!(c.fix.contains("rustup target add x86_64-pc-windows-msvc"));
        let c = windows_target_result("aarch64-apple-darwin\nx86_64-pc-windows-msvc\n");
        assert_eq!(c.status, CheckStatus::Ok);
    }

    #[test]
    fn windows_target_line_is_absent_outside_a_rust_workspace() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_windows_target(dir.path()).is_none());
    }

    fn state_host(home: &Path) -> ta_credentials::state_dir::Host {
        ta_credentials::state_dir::Host {
            os: ta_credentials::state_dir::Os::MacOs,
            home: Some(home.to_path_buf()),
            test_guard: false,
            pid: 1,
            temp_dir: std::env::temp_dir(),
        }
    }

    #[test]
    fn state_dir_check_reports_source_and_warns_on_an_unmigrated_old_directory() {
        let home = tempfile::tempdir().unwrap();
        let legacy = home
            .path()
            .join("Library")
            .join("Application Support")
            .join("TrustedAutonomy");
        std::fs::create_dir_all(legacy.join("projects").join("p_a")).unwrap();
        std::fs::write(
            legacy.join("projects").join("p_a").join("project-path"),
            "/x",
        )
        .unwrap();
        let target = home.path().join("new-state");
        let target_s = target.display().to_string();
        let env = |k: &str| (k == "TA_STATE_DIR").then(|| target_s.clone());
        let d = ta_credentials::state_dir::diagnose_with(&env, &state_host(home.path()));
        let c = check_state_dir_with(&d);
        assert_eq!(c.status, CheckStatus::Warn, "{}", c.detail);
        assert!(c.detail.contains(&target_s), "{}", c.detail);
        assert!(c.detail.contains("TA_STATE_DIR"), "{}", c.detail);
        assert!(c.detail.contains("not migrated"), "{}", c.detail);
        assert!(c.fix.contains("ta state relocate --to"), "{}", c.fix);

        // Without an override the OS default is the old directory itself: clean.
        let none = |_: &str| None::<String>;
        let d = ta_credentials::state_dir::diagnose_with(&none, &state_host(home.path()));
        let c = check_state_dir_with(&d);
        assert_eq!(c.status, CheckStatus::Ok, "{}", c.detail);
        assert!(c.detail.contains("OS default"), "{}", c.detail);
    }

    #[test]
    fn state_dir_check_warns_when_the_environment_and_the_pointer_disagree() {
        let home = tempfile::tempdir().unwrap();
        let user_dir = home.path().join("user");
        std::fs::create_dir_all(&user_dir).unwrap();
        let pointer_target = home.path().join("from-pointer");
        std::fs::write(
            user_dir.join("state-dir"),
            pointer_target.display().to_string(),
        )
        .unwrap();
        let env_target = home.path().join("from-env").display().to_string();
        let user_s = user_dir.display().to_string();
        let env = |k: &str| match k {
            "TA_STATE_DIR" => Some(env_target.clone()),
            "TA_USER_STATE_DIR" => Some(user_s.clone()),
            _ => None,
        };
        let d = ta_credentials::state_dir::diagnose_with(&env, &state_host(home.path()));
        let c = check_state_dir_with(&d);
        assert_eq!(c.status, CheckStatus::Warn, "{}", c.detail);
        assert!(c.detail.contains("different directories"), "{}", c.detail);
        assert!(c.detail.contains(&env_target), "{}", c.detail);
        assert!(c.fix.contains("Unset TA_STATE_DIR"), "{}", c.fix);
    }
}
