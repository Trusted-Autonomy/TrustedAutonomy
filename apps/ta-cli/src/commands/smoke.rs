//! Smoke stage: run the real command against real (scratch) state before a draft exists.
//!
//! Unit tests passed for behaviour that was wrong in real use: the replay hash check, the
//! `rtk` slot, and others were only found by a human running the command. A `[[smoke.cases]]`
//! entry in `.ta/workflow.toml` is such a run, written down: a shell command executed in a
//! scratch git repository, expected to succeed, or (the bad-input case) to be refused with
//! a named message.
//!
//! `draft::build_package` runs the stage for every draft build (`ta run`, background build,
//! `ta draft build`), so it needs no human. `ta smoke` runs the same cases by hand.
//!
//! Isolation: the case runs in a scratch git repository inside the OS sandbox (the same one
//! the `[verify]` gates use: see `verify::run_gate_command`). A case, its `setup` and the
//! code under test are written by the agent as often as by the owner, so they get no
//! network (unless `[verify] allow_hosts` lists hosts), no access to the owner's
//! credentials or the real project tree, and write access only to the goal's staging copy
//! and the scratch repository. `HOME` is the sandbox's scratch directory, and the case
//! gets `TA_NO_KEYCHAIN=1` and `TA_TEST_NO_EXTERNAL_AGENTS=1`. When the sandbox cannot be
//! used the case is REFUSED (not run, audited, with the fix named), never run on the host
//! instead; `[verify] unsandboxed = true` is the owner's explicit opt-out, which runs the
//! cases on the host in a temporary directory as they always ran.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ta_changeset::draft_package::{ChangeType, ValidationEntry, VerificationWarning};
use ta_runtime::SandboxProvider;
use ta_submit::config::VerifyConfig;
use ta_submit::{SmokeCase, SmokeConfig, SmokeExpect, SmokeOnFailure};

use super::verify::{
    self, run_single_command_ext, CommandLimits, CommandOutput, GateContext, GateRun,
};

/// Where and how the smoke cases run: the tree under test (`ctx.staging`), the project's
/// `[verify]` settings that govern every gate command (`allow_hosts`, `prefetch`,
/// `unsandboxed`; always the PROJECT's, never a draft's), and the sandbox provider.
pub struct SmokeRun<'a> {
    pub ctx: &'a GateContext,
    pub verify: &'a VerifyConfig,
    pub provider: SandboxProvider,
}

/// A file the draft changes.
#[derive(Debug, Clone)]
pub struct ChangedPath {
    pub path: String,
    pub change: ChangeType,
}

/// The outcome of one case.
#[derive(Debug, Clone)]
pub struct CaseResult {
    pub name: String,
    pub run: String,
    pub expect: SmokeExpect,
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub elapsed_secs: u64,
    /// Last lines of combined output.
    pub output_tail: String,
    /// Why the case failed (empty when it passed).
    pub problem: String,
    /// The case was REFUSED: it did not run because the sandbox could not be used (or
    /// its settings were invalid). `problem` says what to change.
    pub refused: bool,
}

/// Everything the stage found.
#[derive(Debug, Clone, Default)]
pub struct GateReport {
    pub results: Vec<CaseResult>,
    /// Configuration and coverage problems (not tied to one case's run).
    pub findings: Vec<String>,
}

impl GateReport {
    /// A case was refused (not run) rather than run and failed.
    pub fn refused(&self) -> bool {
        self.results.iter().any(|r| r.refused)
    }

    pub fn failed(&self) -> bool {
        !self.findings.is_empty() || self.results.iter().any(|r| !r.passed)
    }

    /// Nothing ran and nothing was found.
    pub fn is_empty(&self) -> bool {
        self.results.is_empty() && self.findings.is_empty()
    }

    /// Validation-log lines for the draft: one per case, one per finding, and the
    /// "smoke-tested the headline behaviour, including bad input" checklist entry.
    pub fn validation_entries(&self, cfg: &SmokeConfig) -> Vec<ValidationEntry> {
        let mut out = Vec::new();
        for r in &self.results {
            let kind = match r.expect {
                SmokeExpect::Success => "headline",
                SmokeExpect::Failure => "bad input",
            };
            let mut tail = r.output_tail.clone();
            if !r.problem.is_empty() {
                tail = format!("{}\n--\n{}", r.problem, tail);
            }
            out.push(ValidationEntry {
                command: format!("[smoke:{}] ({kind}) {}", r.name, r.run),
                exit_code: if r.passed {
                    0
                } else {
                    r.exit_code.filter(|c| *c != 0).unwrap_or(1)
                },
                duration_secs: r.elapsed_secs,
                stdout_tail: tail,
            });
        }
        for f in &self.findings {
            out.push(ValidationEntry {
                command: "[smoke:coverage]".to_string(),
                exit_code: 1,
                duration_secs: 0,
                stdout_tail: f.clone(),
            });
        }
        if !self.results.is_empty() || !self.findings.is_empty() {
            let headline = self
                .results
                .iter()
                .any(|r| r.passed && r.expect == SmokeExpect::Success);
            let bad_input = self
                .results
                .iter()
                .any(|r| r.passed && r.expect == SmokeExpect::Failure);
            // The checklist item holds when every case that applied passed. A new command
            // must additionally carry a bad-input case (`coverage_findings`), so a draft that
            // adds one without it already fails above.
            let ok = !self.failed();
            out.push(ValidationEntry {
                command:
                    "[smoke:checklist] smoke-tested the headline behaviour, including bad input"
                        .to_string(),
                exit_code: i32::from(!ok),
                duration_secs: 0,
                stdout_tail: format!(
                    "headline case passed: {headline}; bad-input (refusal) case passed: {bad_input}; \
                     cases run: {}; on_failure = {}",
                    self.results.len(),
                    cfg.on_failure
                ),
            });
        }
        out
    }

    /// The same failures as draft warnings (for `on_failure = "warn"`).
    pub fn warnings(&self) -> Vec<VerificationWarning> {
        let mut out: Vec<VerificationWarning> = self
            .results
            .iter()
            .filter(|r| !r.passed)
            .map(|r| VerificationWarning {
                command: format!("[smoke:{}] {}", r.name, r.run),
                exit_code: r.exit_code,
                output: format!("{}\n--\n{}", r.problem, r.output_tail),
            })
            .collect();
        out.extend(self.findings.iter().map(|f| VerificationWarning {
            command: "[smoke:coverage]".to_string(),
            exit_code: None,
            output: f.clone(),
        }));
        out
    }

    /// Human-readable failure text for the blocked draft build.
    pub fn failure_text(&self) -> String {
        let mut s = String::new();
        for r in self.results.iter().filter(|r| !r.passed) {
            s.push_str(&format!(
                "  FAILED smoke case '{}': {}\n    command: {}\n",
                r.name, r.problem, r.run
            ));
            for line in r.output_tail.lines() {
                s.push_str(&format!("      {line}\n"));
            }
        }
        for f in &self.findings {
            s.push_str(&format!("  FAILED: {f}\n"));
        }
        s
    }
}

fn glob_matches(pattern: &str, path: &str) -> bool {
    let opts = glob::MatchOptions {
        case_sensitive: true,
        require_literal_separator: true,
        require_literal_leading_dot: false,
    };
    pattern == path
        || glob::Pattern::new(pattern)
            .map(|p| p.matches_with(path, opts))
            .unwrap_or(false)
}

/// Cases that apply to a draft changing `changed`: cases without `covers`, and cases
/// whose `covers` matches a changed path.
pub fn cases_to_run<'a>(cfg: &'a SmokeConfig, changed: &[ChangedPath]) -> Vec<&'a SmokeCase> {
    cfg.cases
        .iter()
        .filter(|c| match &c.covers {
            None => true,
            Some(p) => changed.iter().any(|ch| glob_matches(p, &ch.path)),
        })
        .collect()
}

/// A newly added file matching `new_command_paths` is a new command: it needs a smoke
/// case that covers it, and one of those cases must be a refusal case.
pub fn coverage_findings(cfg: &SmokeConfig, changed: &[ChangedPath]) -> Vec<String> {
    let mut out = Vec::new();
    for ch in changed.iter().filter(|c| c.change == ChangeType::Add) {
        if !cfg
            .new_command_paths
            .iter()
            .any(|p| glob_matches(p, &ch.path))
        {
            continue;
        }
        let covering: Vec<&SmokeCase> = cfg
            .cases
            .iter()
            .filter(|c| {
                c.covers
                    .as_deref()
                    .is_some_and(|p| glob_matches(p, &ch.path))
            })
            .collect();
        if covering.is_empty() {
            out.push(format!(
                "this draft adds {path}, a new command file (it matches [smoke] new_command_paths), \
                 but no smoke case covers it. Add a [[smoke.cases]] entry with covers = \"{path}\" \
                 to .ta/workflow.toml that runs the new command for real, and a second one with \
                 expect = \"failure\" and an expect_output that feeds it bad input.",
                path = ch.path
            ));
        } else if !covering.iter().any(|c| c.expect == SmokeExpect::Failure) {
            out.push(format!(
                "{path} is a new command file and its smoke case(s) ({}) only test the good path. \
                 Add a [[smoke.cases]] entry with covers = \"{path}\", expect = \"failure\" and an \
                 expect_output that feeds the command bad input and checks the refusal message.",
                covering
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                path = ch.path
            ));
        }
    }
    out
}

fn tail(output: &str, n: usize) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

/// The runner's timeout/hang error without its trailing `[[verify.commands]]` advice, which
/// does not apply to smoke cases (they are tuned with `timeout_secs` on the case).
fn runner_error_text(e: &anyhow::Error) -> String {
    let text = e.to_string();
    match text.find("\n\nTo ") {
        Some(i) => text[..i].to_string(),
        None => text,
    }
}

/// Marker a sandboxed case script prints when a setup step fails, so the failure is told
/// apart from the case's own result: `<marker> <step number> <exit code>`.
const STEP_FAILED_MARKER: &str = "__TA_SMOKE_STEP_FAILED__";

/// The scratch repository's first command: a git repository with one commit, so commands
/// that need a clean tree, a branch or a start commit have one.
const SCRATCH_INIT: &str =
    "git init -q && echo scratch > README.md && git add README.md && git commit -q -m init";

fn git_identity() -> [(&'static str, &'static str); 4] {
    [
        ("GIT_AUTHOR_NAME", "TA Smoke"),
        ("GIT_AUTHOR_EMAIL", "smoke@ta.invalid"),
        ("GIT_COMMITTER_NAME", "TA Smoke"),
        ("GIT_COMMITTER_EMAIL", "smoke@ta.invalid"),
    ]
}

/// What `TA_SMOKE_TA` is for `project`: the caller's own value (for example a prebuilt
/// binary), else a `cargo run` of this project's `ta` when it is the ta repository.
fn smoke_ta_command(project: &Path) -> Option<String> {
    if let Ok(v) = std::env::var("TA_SMOKE_TA") {
        return Some(v);
    }
    project.join("apps/ta-cli/Cargo.toml").is_file().then(|| {
        format!(
            "cargo run --quiet --manifest-path {} -p ta-cli --bin ta --",
            project.join("Cargo.toml").display()
        )
    })
}

fn new_result(case: &SmokeCase) -> CaseResult {
    CaseResult {
        name: case.name.clone(),
        run: case.run.clone(),
        expect: case.expect,
        passed: false,
        exit_code: None,
        elapsed_secs: 0,
        output_tail: String::new(),
        problem: String::new(),
        refused: false,
    }
}

fn case_timeout(case: &SmokeCase, default_timeout_secs: u64) -> u64 {
    case.timeout_secs.unwrap_or(default_timeout_secs).max(1)
}

fn timeout_hint(case: &SmokeCase, timeout: u64) -> String {
    format!(
        "To allow more time set timeout_secs for smoke case '{}' in .ta/workflow.toml (now {timeout}).",
        case.name
    )
}

/// Compare a finished case command with what the case expects.
fn judge(case: &SmokeCase, out: &CommandOutput, result: &mut CaseResult) {
    result.exit_code = out.exit_code;
    result.output_tail = tail(&out.combined_output, 20);
    let has_text = case
        .expect_output
        .as_deref()
        .is_none_or(|t| out.combined_output.contains(t));
    let missing = case.expect_output.as_deref().unwrap_or("");
    match case.expect {
        SmokeExpect::Success if !out.success => {
            result.problem = format!(
                "expected success but the command exited with {}. This is behaviour a unit \
                 test did not catch: run the command by hand the same way and fix it.",
                out.exit_code
                    .map_or("a signal".to_string(), |c| format!("code {c}"))
            );
        }
        SmokeExpect::Failure if out.success => {
            result.problem = "expected the command to REFUSE this bad input (exit non-zero) \
                              but it succeeded. The input check is missing or too weak."
                .to_string();
        }
        SmokeExpect::Failure if out.exit_code.is_none() => {
            result.problem =
                "expected a refusal but the command was killed by a signal.".to_string();
        }
        _ if !has_text => {
            result.problem = format!(
                "the command's output does not contain the expected text `{missing}` \
                 (expect_output of smoke case '{}'). Either the message changed (update \
                 expect_output) or the command failed for a different reason (read the output).",
                case.name
            );
        }
        _ => result.passed = true,
    }
}

/// Run one case in a fresh scratch git repository.
///
/// The tree under test is `run.ctx.staging` (a goal's staging copy, or the project itself)
/// and is exported to the case as `TA_SMOKE_PROJECT`; `TA_SMOKE_SCRATCH` is the scratch repo
/// (also the working directory); `TA_SMOKE_TA` is a command prefix that runs this project's
/// `ta` (unless the caller already set it, for example to a prebuilt binary).
///
/// In the OS sandbox unless `[verify] unsandboxed = true`.
pub fn run_case(case: &SmokeCase, default_timeout_secs: u64, run: &SmokeRun<'_>) -> CaseResult {
    if run.verify.unsandboxed {
        run_case_on_host(case, default_timeout_secs, run)
    } else {
        run_case_sandboxed(case, default_timeout_secs, run)
    }
}

#[cfg(not(windows))]
/// POSIX shell single-quoting.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// One script for the whole case, so the scratch repository (which lives in the sandbox's
/// own scratch directory and goes away with it) carries from the setup steps to the case.
/// Each step is its own `sh -c`, as it always was; a failing step prints
/// [`STEP_FAILED_MARKER`]; the case itself is `exec`ed last so its exit status is the
/// script's.
#[cfg(not(windows))]
fn sandbox_script(case: &SmokeCase, steps: &[&str], project: &Path) -> Result<String, String> {
    let mut s = String::from("export TA_NO_KEYCHAIN=1 TA_TEST_NO_EXTERNAL_AGENTS=1\n");
    s.push_str(&format!(
        "export TA_SMOKE_PROJECT={}\n",
        sh_quote(&project.display().to_string())
    ));
    for (k, v) in git_identity() {
        s.push_str(&format!("export {k}={}\n", sh_quote(v)));
    }
    if let Some(ta) = smoke_ta_command(project) {
        s.push_str(&format!("export TA_SMOKE_TA={}\n", sh_quote(&ta)));
    }
    s.push_str("TA_SMOKE_SCRATCH=\"$HOME/smoke/repo\"; export TA_SMOKE_SCRATCH\n");
    s.push_str("mkdir -p \"$TA_SMOKE_SCRATCH\" && cd \"$TA_SMOKE_SCRATCH\" || exit 70\n");
    for (i, step) in steps.iter().enumerate() {
        s.push_str(&format!(
            "/bin/sh -c {}; rc=$?\nif [ \"$rc\" -ne 0 ]; then printf '\\n{STEP_FAILED_MARKER} {} %s\\n' \"$rc\"; exit \"$rc\"; fi\n",
            sh_quote(step),
            i + 1
        ));
    }
    s.push_str(&format!("exec /bin/sh -c {}\n", sh_quote(&case.run)));
    Ok(s)
}

/// Smoke cases are POSIX shell; the Windows sandbox runs `cmd.exe`, so the case cannot be
/// confined there.
#[cfg(windows)]
fn sandbox_script(_case: &SmokeCase, _steps: &[&str], _project: &Path) -> Result<String, String> {
    Err(
        "smoke cases are shell scripts and this host's sandbox (Windows AppContainer) \
         runs `cmd.exe`, so a case cannot be confined here. Set `unsandboxed = true` under \
         [verify] in .ta/workflow.toml to run smoke cases on the host without a sandbox \
         (TA warns on every run), or run `ta smoke` on a Unix host."
            .to_string(),
    )
}

/// Split a case's output into what the failed setup step printed and the step's number.
fn split_step_failure(output: &str) -> Option<(usize, String)> {
    let line = output
        .lines()
        .rev()
        .find(|l| l.starts_with(STEP_FAILED_MARKER))?;
    let step: usize = line.split_whitespace().nth(1)?.parse().ok()?;
    let kept: Vec<&str> = output
        .lines()
        .filter(|l| !l.starts_with(STEP_FAILED_MARKER))
        .collect();
    Some((step, kept.join("\n")))
}

fn run_case_sandboxed(
    case: &SmokeCase,
    default_timeout_secs: u64,
    run: &SmokeRun<'_>,
) -> CaseResult {
    let started = std::time::Instant::now();
    let mut result = new_result(case);
    let timeout = case_timeout(case, default_timeout_secs);
    let hint = timeout_hint(case, timeout);
    let mut steps: Vec<&str> = vec![SCRATCH_INIT];
    steps.extend(case.setup.iter().map(String::as_str));

    let script = match sandbox_script(case, &steps, &run.ctx.staging) {
        Ok(s) => s,
        Err(reason) => {
            verify::audit_gate(run.ctx, "refused", "smoke", &case.run, &reason);
            result.refused = true;
            result.problem = format!("REFUSED, not run: {reason}");
            return result;
        }
    };
    // Each step may use the whole time limit, as when they were separate processes; the
    // idle (no output) limit stays the single-step limit.
    let limits = CommandLimits {
        timeout: Duration::from_secs(timeout.saturating_mul(steps.len() as u64 + 1)),
        no_output_timeout: Some(Duration::from_secs(timeout)),
        heartbeat_interval: Duration::from_secs(60),
    };
    match verify::run_gate_command(
        run.ctx,
        run.verify,
        "smoke",
        &case.run,
        &script,
        &limits,
        (1, 1),
        run.provider.clone(),
    ) {
        GateRun::Refused(reason) => {
            result.refused = true;
            result.problem = format!("REFUSED, not run: {reason}");
        }
        GateRun::Aborted(msg) => {
            result.output_tail = tail(&runner_error_text(&anyhow::anyhow!(msg)), 20);
            result.problem =
                format!("the case did not finish (timed out, hung, or could not start). {hint}");
        }
        GateRun::Done(out) => match split_step_failure(&out.combined_output) {
            Some((n, printed)) if !out.success => {
                let step = steps.get(n.saturating_sub(1)).copied().unwrap_or("?");
                result.exit_code = out.exit_code;
                result.output_tail = tail(&printed, 20);
                result.problem = format!(
                    "setup step `{step}` failed (exit {}), so the case could not run. Fix the `setup` of \
                     smoke case '{}' in .ta/workflow.toml.",
                    out.exit_code.map_or("signal".to_string(), |c| c.to_string()),
                    case.name
                );
            }
            _ => judge(case, &out, &mut result),
        },
    }
    result.elapsed_secs = started.elapsed().as_secs();
    result
}

/// The owner's opt-out: the case runs on the host, in a temporary directory with `HOME`
/// pointed at it, exactly as smoke cases always ran. Each run is audited.
fn run_case_on_host(case: &SmokeCase, default_timeout_secs: u64, run: &SmokeRun<'_>) -> CaseResult {
    let project = run.ctx.staging.as_path();
    let base_env = verify::goal_cargo_env(project);
    verify::audit_gate(
        run.ctx,
        "ran-unsandboxed",
        "smoke",
        &case.run,
        "owner opt-out `[verify] unsandboxed = true`",
    );
    let started = std::time::Instant::now();
    let mut result = new_result(case);
    let scratch = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            result.problem = format!(
                "could not create the scratch directory for the smoke case: {e}. \
                 Free disk space or set TMPDIR to a writable directory."
            );
            return result;
        }
    };
    let repo = scratch.path().join("repo");
    let home = scratch.path().join("home");
    if let Err(e) = std::fs::create_dir_all(&repo).and_then(|()| std::fs::create_dir_all(&home)) {
        result.problem = format!("could not prepare the scratch repository: {e}.");
        return result;
    }

    let mut env: Vec<(String, String)> = base_env;
    let real_home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    let mut set = |k: &str, v: String| {
        env.retain(|(ek, _)| ek != k);
        env.push((k.to_string(), v));
    };
    for (k, fallback) in [(".cargo", "CARGO_HOME"), (".rustup", "RUSTUP_HOME")] {
        if std::env::var_os(fallback).is_none() && !real_home.is_empty() {
            set(
                fallback,
                Path::new(&real_home).join(k).display().to_string(),
            );
        }
    }
    set("HOME", home.display().to_string());
    set("TA_NO_KEYCHAIN", "1".to_string());
    set("TA_TEST_NO_EXTERNAL_AGENTS", "1".to_string());
    set("TA_SMOKE_PROJECT", project.display().to_string());
    set("TA_SMOKE_SCRATCH", repo.display().to_string());
    for (k, v) in git_identity() {
        set(k, v.to_string());
    }
    if std::env::var_os("TA_SMOKE_TA").is_none() {
        if let Some(ta) = smoke_ta_command(project) {
            set("TA_SMOKE_TA", ta);
        }
    }

    let limits = |secs: u64| CommandLimits {
        timeout: Duration::from_secs(secs),
        no_output_timeout: None,
        heartbeat_interval: Duration::from_secs(60),
    };
    let timeout = case_timeout(case, default_timeout_secs);
    let hint = timeout_hint(case, timeout);

    let mut steps: Vec<&str> = vec![SCRATCH_INIT];
    steps.extend(case.setup.iter().map(String::as_str));
    for (i, step) in steps.iter().enumerate() {
        match run_single_command_ext(
            step,
            &repo,
            &limits(timeout),
            (i + 1, steps.len() + 1),
            &env,
        ) {
            Ok(out) if out.success => {}
            Ok(out) => {
                result.exit_code = out.exit_code;
                result.output_tail = tail(&out.combined_output, 20);
                result.problem = format!(
                    "setup step `{step}` failed (exit {}), so the case could not run. Fix the `setup` of \
                     smoke case '{}' in .ta/workflow.toml.",
                    out.exit_code.map_or("signal".to_string(), |c| c.to_string()),
                    case.name
                );
                result.elapsed_secs = started.elapsed().as_secs();
                return result;
            }
            Err(e) => {
                result.output_tail = tail(&runner_error_text(&e), 20);
                result.problem = format!("setup step `{step}` could not finish: {hint}");
                result.elapsed_secs = started.elapsed().as_secs();
                return result;
            }
        }
    }

    match run_single_command_ext(
        &case.run,
        &repo,
        &limits(timeout),
        (steps.len() + 1, steps.len() + 1),
        &env,
    ) {
        Err(e) => {
            result.output_tail = tail(&runner_error_text(&e), 20);
            result.problem = format!("the command did not finish (timed out or hung). {hint}");
        }
        Ok(out) => judge(case, &out, &mut result),
    }
    result.elapsed_secs = started.elapsed().as_secs();
    result
}

/// Attach `incoming` to a draft's validation log without dropping what the build already
/// recorded (the smoke entries). An entry already present (same command) is not added twice,
/// so attaching the same log from two paths is harmless.
pub fn merge_validation_log(existing: &mut Vec<ValidationEntry>, incoming: &[ValidationEntry]) {
    for e in incoming {
        if !existing.iter().any(|x| x.command == e.command) {
            existing.push(e.clone());
        }
    }
}

/// Same as [`merge_validation_log`] for verification warnings.
pub fn merge_warnings(existing: &mut Vec<VerificationWarning>, incoming: &[VerificationWarning]) {
    for w in incoming {
        if !existing.iter().any(|x| x.command == w.command) {
            existing.push(w.clone());
        }
    }
}

/// Run the stage for a draft: configuration problems, coverage, then every case that applies.
///
/// `only` limits the run to the named cases (manual `ta smoke --case`); with `run_all` the
/// `covers` filter is ignored.
pub fn run_gate(
    cfg: &SmokeConfig,
    run: &SmokeRun<'_>,
    changed: &[ChangedPath],
    run_all: bool,
    only: &[String],
) -> GateReport {
    let mut report = GateReport {
        findings: cfg.problems(),
        ..GateReport::default()
    };
    if !report.findings.is_empty() {
        return report;
    }
    let selected: Vec<&SmokeCase> = if run_all {
        cfg.cases.iter().collect()
    } else {
        cases_to_run(cfg, changed)
    };
    let selected: Vec<&SmokeCase> = selected
        .into_iter()
        .filter(|c| only.is_empty() || only.contains(&c.name))
        .collect();
    if run_all {
        // Manual runs check what was asked for, not what a draft is missing.
    } else {
        report.findings.extend(coverage_findings(cfg, changed));
    }
    if !selected.is_empty() {
        verify::announce_gate(run.ctx, run.verify, "smoke");
    }
    println!(
        "\n  Smoke stage: {} case(s) in a scratch repository, {} (on_failure = {}).",
        selected.len(),
        if run.verify.unsandboxed {
            "UNSANDBOXED (`[verify] unsandboxed = true`)".to_string()
        } else if run.verify.allow_hosts.is_empty() {
            "in the OS sandbox, no network".to_string()
        } else {
            format!(
                "in the OS sandbox, network only to {}",
                run.verify.allow_hosts.join(", ")
            )
        },
        cfg.on_failure
    );
    for (i, case) in selected.iter().enumerate() {
        println!(
            "    [{}/{}] smoke case '{}'",
            i + 1,
            selected.len(),
            case.name
        );
        let r = run_case(case, cfg.default_timeout_secs, run);
        println!(
            "    {} smoke case '{}' ({}s){}",
            if r.passed {
                "PASS"
            } else if r.refused {
                "REFUSED"
            } else {
                "FAIL"
            },
            r.name,
            r.elapsed_secs,
            if r.passed {
                String::new()
            } else {
                format!(": {}", r.problem)
            }
        );
        if !r.passed {
            tracing::warn!(case = %r.name, exit_code = ?r.exit_code, problem = %r.problem, "smoke case failed");
        }
        report.results.push(r);
    }
    report
}

/// `ta smoke`: run the project's smoke cases by hand.
pub fn execute(project: &Path, case_names: &[String], list: bool) -> anyhow::Result<()> {
    let cfg = ta_submit::WorkflowConfig::load_or_default(&project.join(".ta/workflow.toml")).smoke;
    if cfg.cases.is_empty() {
        println!(
            "No smoke cases configured in {}.\nAdd [[smoke.cases]] entries to .ta/workflow.toml \
             (see the \"Smoke cases\" section of docs/USAGE.md).",
            project.join(".ta/workflow.toml").display()
        );
        return Ok(());
    }
    if list {
        for c in &cfg.cases {
            println!(
                "{:<40} expect={:<8} covers={}",
                c.name,
                match c.expect {
                    SmokeExpect::Success => "success",
                    SmokeExpect::Failure => "failure",
                },
                c.covers.as_deref().unwrap_or("(every draft)")
            );
        }
        return Ok(());
    }
    for n in case_names {
        if !cfg.cases.iter().any(|c| &c.name == n) {
            anyhow::bail!(
                "no smoke case named '{n}' in .ta/workflow.toml. Run `ta smoke --list` to see the names."
            );
        }
    }
    let (ctx, verify_cfg) = manual_gate_context(project)?;
    let run = SmokeRun {
        ctx: &ctx,
        verify: &verify_cfg,
        provider: ta_runtime::verify_sandbox::detect_provider(),
    };
    let report = run_gate(&cfg, &run, &[], true, case_names);
    if report.failed() {
        println!("\nSmoke FAILED:\n{}", report.failure_text());
        anyhow::bail!(
            "smoke stage failed ({} case(s) ran). Fix the failures above and re-run `ta smoke`.",
            report.results.len()
        );
    }
    println!("\nSmoke passed ({} case(s)).", report.results.len());
    Ok(())
}

/// The project root that owns `dir` when `dir` is a goal's staging copy
/// (`<root>/.ta/staging/<goal>`), else `None`: `dir` is then a real project tree.
fn staging_owner(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find_map(|a| {
        let staging_dir = a.parent()?;
        if staging_dir.file_name()? != "staging" {
            return None;
        }
        let ta_dir = staging_dir.parent()?;
        if ta_dir.file_name()? != ".ta" {
            return None;
        }
        ta_dir.parent().map(Path::to_path_buf)
    })
}

/// The gate context and `[verify]` settings for a manual `ta smoke` of `project`.
///
/// The settings come from the owning project's workflow file, never from the directory
/// under test: a staging copy is agent-written, and must not be able to opt itself out of
/// the sandbox. A real project tree cannot be confined (the sandbox grants the whole tree
/// as writable, which includes `.git/hooks`), so running there is refused unless the owner
/// opts out; run against a goal's staging copy (`ta smoke --dir <staging>`) to be confined.
fn manual_gate_context(project: &Path) -> anyhow::Result<(GateContext, VerifyConfig)> {
    let dir = std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let owner = staging_owner(&dir);
    let root = owner.clone().unwrap_or_else(|| dir.clone());
    if let Some(err) = verify::workflow_load_error(&root) {
        anyhow::bail!(
            "smoke cases were NOT run: {err} Fix .ta/workflow.toml (it holds the sandbox \
             settings) and run `ta smoke` again."
        );
    }
    let verify_cfg =
        ta_submit::WorkflowConfig::load_or_default(&root.join(".ta/workflow.toml")).verify;
    let gateway = ta_mcp_gateway::GatewayConfig::for_project(&root);
    let ctx = GateContext::for_goal(&gateway, "manual-smoke", &dir);
    if owner.is_none() && !verify_cfg.unsandboxed {
        let reason = format!(
            "`ta smoke` was pointed at a real project tree ({}), and smoke cases run \
             code that may have come from an agent. The OS sandbox cannot confine a run \
             inside the real tree (it would have to be writable, including .git/hooks), so \
             nothing was run. Run it against a goal's staging copy instead \
             (`ta smoke --dir .ta/staging/<goal>`), or accept running on the host with your \
             full access by setting `unsandboxed = true` under [verify] in \
             .ta/workflow.toml (TA warns on every run).",
            dir.display()
        );
        verify::audit_gate(&ctx, "refused", "smoke", "ta smoke", &reason);
        anyhow::bail!(reason);
    }
    Ok((ctx, verify_cfg))
}

/// What `build_package` does with a report.
pub fn blocks_draft(cfg: &SmokeConfig, report: &GateReport) -> bool {
    report.failed() && cfg.on_failure == SmokeOnFailure::Block
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(
        name: &str,
        covers: Option<&str>,
        run: &str,
        expect: SmokeExpect,
        out: Option<&str>,
    ) -> SmokeCase {
        SmokeCase {
            name: name.to_string(),
            covers: covers.map(str::to_string),
            setup: vec![],
            run: run.to_string(),
            expect,
            expect_output: out.map(str::to_string),
            timeout_secs: Some(60),
        }
    }

    fn add(path: &str) -> ChangedPath {
        ChangedPath {
            path: path.to_string(),
            change: ChangeType::Add,
        }
    }

    fn cfg(cases: Vec<SmokeCase>) -> SmokeConfig {
        SmokeConfig {
            new_command_paths: vec!["apps/ta-cli/src/commands/*.rs".to_string()],
            cases,
            ..SmokeConfig::default()
        }
    }

    #[test]
    fn glob_does_not_cross_directories() {
        assert!(glob_matches("apps/x/*.rs", "apps/x/a.rs"));
        assert!(!glob_matches("apps/x/*.rs", "apps/x/sub/a.rs"));
        assert!(glob_matches("apps/x/**/*.rs", "apps/x/sub/a.rs"));
        assert!(glob_matches("exact.rs", "exact.rs"));
    }

    #[test]
    fn cases_run_when_uncovered_or_their_path_changed() {
        let c = cfg(vec![
            case("always", None, "true", SmokeExpect::Success, None),
            case(
                "golden",
                Some("apps/ta-cli/src/commands/golden.rs"),
                "true",
                SmokeExpect::Success,
                None,
            ),
        ]);
        let none = cases_to_run(&c, &[]);
        assert_eq!(none.len(), 1);
        let hit = cases_to_run(
            &c,
            &[ChangedPath {
                path: "apps/ta-cli/src/commands/golden.rs".into(),
                change: ChangeType::Modify,
            }],
        );
        assert_eq!(hit.len(), 2);
    }

    #[test]
    fn a_new_command_file_without_a_case_is_refused_with_the_fix() {
        let c = cfg(vec![]);
        let f = coverage_findings(&c, &[add("apps/ta-cli/src/commands/newthing.rs")]);
        assert_eq!(f.len(), 1);
        assert!(f[0].contains("[[smoke.cases]]"), "{}", f[0]);
        assert!(
            f[0].contains("covers = \"apps/ta-cli/src/commands/newthing.rs\""),
            "{}",
            f[0]
        );
    }

    #[test]
    fn a_new_command_needs_a_bad_input_case_too() {
        let p = "apps/ta-cli/src/commands/newthing.rs";
        let good_only = cfg(vec![case("g", Some(p), "true", SmokeExpect::Success, None)]);
        let f = coverage_findings(&good_only, &[add(p)]);
        assert_eq!(f.len(), 1);
        assert!(f[0].contains("bad input"), "{}", f[0]);
        let both = cfg(vec![
            case("g", Some(p), "true", SmokeExpect::Success, None),
            case("b", Some(p), "false", SmokeExpect::Failure, Some("x")),
        ]);
        assert!(coverage_findings(&both, &[add(p)]).is_empty());
    }

    #[test]
    fn modified_or_unrelated_files_need_no_case() {
        let c = cfg(vec![]);
        assert!(coverage_findings(&c, &[add("docs/USAGE.md")]).is_empty());
        assert!(coverage_findings(
            &c,
            &[ChangedPath {
                path: "apps/ta-cli/src/commands/draft.rs".into(),
                change: ChangeType::Modify
            }]
        )
        .is_empty());
        assert!(coverage_findings(&c, &[add("apps/ta-cli/src/commands/sub/deep.rs")]).is_empty());
    }

    #[test]
    fn a_failure_case_without_expect_output_is_a_config_problem() {
        let c = cfg(vec![case("b", None, "false", SmokeExpect::Failure, None)]);
        let p = c.problems();
        assert_eq!(p.len(), 1);
        assert!(p[0].contains("expect_output"), "{}", p[0]);
    }

    #[cfg(unix)]
    mod run {
        use super::*;
        use tempfile::TempDir;

        const CANARY: &str = "FAKE-CREDENTIAL-CANARY";

        /// A fake project, a goal staging copy under it, a fake HOME holding a canary
        /// credential, a directory outside everything, and the project's audit log.
        struct World {
            _root: TempDir,
            project: PathBuf,
            staging: PathBuf,
            home: PathBuf,
            outside: PathBuf,
        }

        fn world() -> World {
            let root = TempDir::new().unwrap();
            let base = std::fs::canonicalize(root.path()).unwrap();
            let mk = |rel: &str| {
                let p = base.join(rel);
                std::fs::create_dir_all(&p).unwrap();
                p
            };
            let project = mk("proj");
            let staging = mk("proj/.ta/staging/g1");
            let home = mk("home");
            mk("home/.ssh");
            std::fs::write(home.join(".ssh/id_fake"), CANARY).unwrap();
            let outside = mk("outside");
            World {
                _root: root,
                project,
                staging,
                home,
                outside,
            }
        }

        impl World {
            fn audit(&self) -> PathBuf {
                self.project.join(".ta/audit.jsonl")
            }
            fn audit_text(&self) -> String {
                std::fs::read_to_string(self.audit()).unwrap_or_default()
            }
            fn ctx(&self) -> GateContext {
                GateContext {
                    project_root: self.project.clone(),
                    staging: self.staging.clone(),
                    goal_id: "g1".to_string(),
                    audit_log: Some(self.audit()),
                    state_dir: None,
                    user_home: Some(self.home.clone()),
                }
            }
        }

        fn sandbox_cfg() -> VerifyConfig {
            VerifyConfig {
                prefetch: false,
                ..VerifyConfig::default()
            }
        }

        fn host_cfg() -> VerifyConfig {
            VerifyConfig {
                unsandboxed: true,
                ..sandbox_cfg()
            }
        }

        fn run_with(
            w: &World,
            verify: &VerifyConfig,
            provider: SandboxProvider,
            c: &SmokeCase,
        ) -> CaseResult {
            let ctx = w.ctx();
            run_case(
                c,
                60,
                &SmokeRun {
                    ctx: &ctx,
                    verify,
                    provider,
                },
            )
        }

        fn run_one(w: &World, verify: &VerifyConfig, c: &SmokeCase) -> CaseResult {
            run_with(w, verify, ta_runtime::verify_sandbox::detect_provider(), c)
        }

        /// Whether this host can run a sandboxed smoke case at all. Skips (or fails when
        /// `TA_REQUIRE_SANDBOX_CONFORMANCE=1`) on a host that cannot.
        fn sandbox_usable(w: &World) -> bool {
            let r = run_one(
                w,
                &sandbox_cfg(),
                &case("probe", None, "true", SmokeExpect::Success, None),
            );
            if r.passed {
                return true;
            }
            assert!(
                std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() != Ok("1"),
                "no usable sandbox here ({r:?}), but TA_REQUIRE_SANDBOX_CONFORMANCE=1 requires it"
            );
            eprintln!("SKIP: no usable OS sandbox on this host: {}", r.problem);
            false
        }

        /// The ways to run: on the host (the owner's opt-out), and in the sandbox when this
        /// host has one. The behaviour of a case must be the same in both.
        fn modes(w: &World) -> Vec<VerifyConfig> {
            let mut m = vec![host_cfg()];
            if sandbox_usable(w) {
                m.push(sandbox_cfg());
            }
            m
        }

        fn write_workflow(dir: &Path, text: &str) {
            std::fs::create_dir_all(dir.join(".ta")).unwrap();
            std::fs::write(dir.join(".ta/workflow.toml"), text).unwrap();
        }

        #[test]
        fn a_passing_headline_case_runs_in_a_scratch_git_repo() {
            let w = world();
            let c = case(
            "h",
            None,
            "git rev-parse --is-inside-work-tree && test -f README.md && echo \"home=$HOME\" && test \"$TA_TEST_NO_EXTERNAL_AGENTS\" = 1 && test \"$TA_NO_KEYCHAIN\" = 1 && test -d \"$TA_SMOKE_PROJECT\" && test \"$(pwd -P)\" = \"$(cd \"$TA_SMOKE_SCRATCH\" && pwd -P)\"",
            SmokeExpect::Success,
            Some("true"),
        );
            for v in modes(&w) {
                let r = run_one(&w, &v, &c);
                assert!(r.passed, "unsandboxed={}: {r:?}", v.unsandboxed);
                let real_home = std::env::var("HOME").unwrap_or_default();
                assert!(
                    r.output_tail.lines().any(|l| l.starts_with("home=")
                        && l.ends_with("/home")
                        && l != format!("home={real_home}")),
                    "{}",
                    r.output_tail
                );
            }
        }

        #[test]
        fn a_refusal_case_passes_only_when_the_text_is_there() {
            let w = world();
            let ok = case(
                "b",
                None,
                "echo 'hash no longer matches' >&2; exit 3",
                SmokeExpect::Failure,
                Some("no longer matches"),
            );
            let wrong_reason = case(
                "b",
                None,
                "echo 'panicked at x' >&2; exit 101",
                SmokeExpect::Failure,
                Some("no longer matches"),
            );
            let accepted = case(
                "b",
                None,
                "echo 'no longer matches'",
                SmokeExpect::Failure,
                Some("no longer matches"),
            );
            for v in modes(&w) {
                assert!(run_one(&w, &v, &ok).passed);
                let r = run_one(&w, &v, &wrong_reason);
                assert!(!r.passed);
                assert!(r.problem.contains("no longer matches"), "{}", r.problem);
                let r = run_one(&w, &v, &accepted);
                assert!(!r.passed);
                assert!(r.problem.contains("REFUSE"), "{}", r.problem);
            }
        }

        #[test]
        fn a_failing_headline_case_reports_the_exit_code() {
            let w = world();
            for v in modes(&w) {
                let r = run_one(
                    &w,
                    &v,
                    &case("h", None, "echo boom; exit 7", SmokeExpect::Success, None),
                );
                assert!(!r.passed);
                assert_eq!(r.exit_code, Some(7));
                assert!(r.problem.contains("code 7"), "{}", r.problem);
                assert!(r.output_tail.contains("boom"));
            }
        }

        #[test]
        fn setup_runs_in_the_scratch_repo_and_a_failing_setup_names_the_step() {
            let w = world();
            for v in modes(&w) {
                let mut c = case("s", None, "test -f made.txt", SmokeExpect::Success, None);
                c.setup = vec!["echo hi > made.txt".to_string()];
                assert!(run_one(&w, &v, &c).passed);
                c.setup = vec!["exit 4".to_string()];
                let r = run_one(&w, &v, &c);
                assert!(!r.passed);
                assert!(r.problem.contains("setup step `exit 4`"), "{}", r.problem);
                assert!(r.problem.contains("exit 4)"), "{}", r.problem);
                assert!(
                    !r.output_tail.contains(STEP_FAILED_MARKER),
                    "{}",
                    r.output_tail
                );
            }
        }

        #[test]
        fn a_timeout_names_the_key_to_raise() {
            let w = world();
            for v in modes(&w) {
                let mut c = case("slow", None, "sleep 30", SmokeExpect::Success, None);
                c.timeout_secs = Some(1);
                let r = run_one(&w, &v, &c);
                assert!(!r.passed);
                assert!(r.problem.contains("timeout_secs"), "{}", r.problem);
                assert!(r.problem.contains("slow"), "{}", r.problem);
            }
        }

        #[test]
        fn the_gate_records_cases_and_the_checklist_in_the_validation_log() {
            let w = world();
            let ctx = w.ctx();
            let c = cfg(vec![
                case("good", None, "true", SmokeExpect::Success, None),
                case(
                    "bad",
                    None,
                    "echo refused; exit 2",
                    SmokeExpect::Failure,
                    Some("refused"),
                ),
            ]);
            for v in modes(&w) {
                let run = SmokeRun {
                    ctx: &ctx,
                    verify: &v,
                    provider: ta_runtime::verify_sandbox::detect_provider(),
                };
                let report = run_gate(&c, &run, &[], false, &[]);
                assert!(!report.failed(), "{report:?}");
                let entries = report.validation_entries(&c);
                assert_eq!(entries.len(), 3);
                assert!(entries.iter().all(|e| e.exit_code == 0));
                assert!(entries[2]
                    .command
                    .contains("smoke-tested the headline behaviour, including bad input"));
                assert!(!blocks_draft(&c, &report));
            }
        }

        #[test]
        fn a_failing_case_blocks_by_default_and_only_warns_when_configured() {
            let w = world();
            let ctx = w.ctx();
            let mut c = cfg(vec![case(
                "good",
                None,
                "exit 1",
                SmokeExpect::Success,
                None,
            )]);
            let v = host_cfg();
            let run = SmokeRun {
                ctx: &ctx,
                verify: &v,
                provider: SandboxProvider::None,
            };
            let report = run_gate(&c, &run, &[], false, &[]);
            assert!(report.failed());
            assert!(blocks_draft(&c, &report));
            let text = report.failure_text();
            assert!(text.contains("smoke case 'good'"), "{text}");
            let entries = report.validation_entries(&c);
            assert!(entries.iter().any(|e| e.exit_code != 0));
            // The checklist entry fails: no bad-input case passed.
            assert_eq!(entries.last().unwrap().exit_code, 1);
            c.on_failure = SmokeOnFailure::Warn;
            assert!(!blocks_draft(&c, &report));
            assert_eq!(report.warnings().len(), 1);
        }

        #[test]
        fn manual_runs_ignore_covers_and_honour_case_names() {
            let w = world();
            let ctx = w.ctx();
            let v = host_cfg();
            let run = SmokeRun {
                ctx: &ctx,
                verify: &v,
                provider: SandboxProvider::None,
            };
            let c = cfg(vec![
                case(
                    "a",
                    Some("never/changed.rs"),
                    "true",
                    SmokeExpect::Success,
                    None,
                ),
                case(
                    "b",
                    Some("never/changed.rs"),
                    "true",
                    SmokeExpect::Success,
                    None,
                ),
            ]);
            let all = run_gate(&c, &run, &[], true, &[]);
            assert_eq!(all.results.len(), 2);
            let one = run_gate(&c, &run, &[], true, &["b".to_string()]);
            assert_eq!(one.results.len(), 1);
            assert_eq!(one.results[0].name, "b");
            let none = run_gate(&c, &run, &[], false, &[]);
            assert!(none.results.is_empty());
        }

        /// Positive control: a case that reads the tree under test and writes into it and
        /// into its scratch repository passes, so the denials below are the sandbox's doing
        /// and not a broken fixture.
        #[test]
        fn a_sandboxed_case_still_reads_and_writes_the_tree_under_test() {
            let w = world();
            if !sandbox_usable(&w) {
                return;
            }
            std::fs::write(w.staging.join("input.txt"), "from-staging").unwrap();
            let c = case(
            "pos",
            None,
            "grep -q from-staging \"$TA_SMOKE_PROJECT/input.txt\" && echo ok > \"$TA_SMOKE_PROJECT/wrote_in_staging\" && echo ok > scratch_file",
            SmokeExpect::Success,
            None,
        );
            let r = run_one(&w, &sandbox_cfg(), &c);
            assert!(r.passed, "{r:?}");
            assert!(!r.refused);
            assert!(w.staging.join("wrote_in_staging").is_file());
        }

        #[test]
        fn a_smoke_case_cannot_read_a_credential_in_the_owners_home() {
            let w = world();
            if !sandbox_usable(&w) {
                return;
            }
            let c = case(
                "steal",
                None,
                &format!("/bin/cat '{}/.ssh/id_fake'", w.home.display()),
                SmokeExpect::Success,
                None,
            );
            let blocked = run_one(&w, &sandbox_cfg(), &c);
            assert!(!blocked.passed, "the canary was readable from a smoke case");
            assert!(
                !blocked.output_tail.contains(CANARY) && !blocked.problem.contains(CANARY),
                "the canary reached the case's output: {blocked:?}"
            );
            // Control: unconfined, the same case reads it.
            let open = run_one(&w, &host_cfg(), &c);
            assert!(open.passed, "{open:?}");
        }

        #[test]
        fn a_smoke_case_cannot_write_outside_the_tree_under_test() {
            let w = world();
            if !sandbox_usable(&w) {
                return;
            }
            let escaped = w.outside.join("escaped");
            let planted = w.project.join("planted");
            let c = case(
                "escape",
                None,
                &format!(
                    "echo pwned > '{}'; echo pwned > '{}'",
                    escaped.display(),
                    planted.display()
                ),
                SmokeExpect::Success,
                None,
            );
            let blocked = run_one(&w, &sandbox_cfg(), &c);
            // Seatbelt refuses the write, so the case fails. The Linux sandbox gives the
            // case its own private view of the project path, so the write "succeeds" there
            // and never reaches the real tree: the checks on the host files below are the
            // property that matters on every platform.
            if cfg!(target_os = "macos") {
                assert!(!blocked.passed, "a write outside staging succeeded");
            }
            assert!(!escaped.exists(), "the case wrote outside staging");
            assert!(!planted.exists(), "the case wrote into the real project");
            // Control: unconfined, the same writes land.
            let open = run_one(&w, &host_cfg(), &c);
            assert!(open.passed, "{open:?}");
            assert!(escaped.exists() && planted.exists());
        }

        #[test]
        fn a_sandboxed_setup_step_is_confined_too() {
            let w = world();
            if !sandbox_usable(&w) {
                return;
            }
            let escaped = w.outside.join("setup_escaped");
            let mut c = case("s", None, "true", SmokeExpect::Success, None);
            c.setup = vec![format!("echo pwned > '{}'", escaped.display())];
            let r = run_one(&w, &sandbox_cfg(), &c);
            assert!(!r.passed, "{r:?}");
            assert!(r.problem.contains("setup step"), "{}", r.problem);
            assert!(!escaped.exists());
        }

        #[test]
        fn without_a_sandbox_the_case_is_refused_not_run_and_audited() {
            let w = world();
            let marker = w.staging.join("ran");
            let c = case(
                "never",
                None,
                &format!("touch '{}'", marker.display()),
                SmokeExpect::Success,
                None,
            );
            let r = run_with(&w, &sandbox_cfg(), SandboxProvider::None, &c);
            assert!(!r.passed);
            assert!(r.refused, "{r:?}");
            assert!(r.problem.contains("REFUSED"), "{}", r.problem);
            assert!(r.problem.contains("unsandboxed = true"), "{}", r.problem);
            assert!(
                !r.problem.contains("--skip-verify"),
                "skip-verify does not skip smoke: {}",
                r.problem
            );
            assert!(!marker.exists(), "the case ran without a sandbox");
            let audit = w.audit_text();
            assert!(
                audit.contains("refused") && audit.contains("smoke"),
                "{audit}"
            );

            // The report treats it as a failure that blocks the draft.
            let ctx = w.ctx();
            let v = sandbox_cfg();
            let run = SmokeRun {
                ctx: &ctx,
                verify: &v,
                provider: SandboxProvider::None,
            };
            let sc = cfg(vec![c]);
            let report = run_gate(&sc, &run, &[], false, &[]);
            assert!(report.refused() && report.failed());
            assert!(blocks_draft(&sc, &report));
            assert!(!marker.exists());
        }

        #[test]
        fn the_owner_opt_out_runs_on_the_host_and_is_audited() {
            let w = world();
            let marker = w.outside.join("ran");
            let c = case(
                "host",
                None,
                &format!("touch '{}'", marker.display()),
                SmokeExpect::Success,
                None,
            );
            let ctx = w.ctx();
            let v = host_cfg();
            let run = SmokeRun {
                ctx: &ctx,
                verify: &v,
                provider: SandboxProvider::None,
            };
            let report = run_gate(&cfg(vec![c]), &run, &[], true, &[]);
            assert!(!report.failed(), "{report:?}");
            assert!(marker.exists());
            let audit = w.audit_text();
            assert!(audit.contains("ran-unsandboxed"), "{audit}");
            assert!(audit.contains("unsandboxed-opt-out"), "{audit}");
        }

        #[test]
        fn a_staging_copy_cannot_switch_the_sandbox_off_for_a_manual_run() {
            let w = world();
            write_workflow(&w.project, "[verify]\nprefetch = false\n");
            write_workflow(&w.staging, "[verify]\nunsandboxed = true\n");
            let (ctx, verify_cfg) = manual_gate_context(&w.staging).unwrap();
            assert!(
                !verify_cfg.unsandboxed,
                "the draft's own workflow.toml switched the sandbox off"
            );
            assert_eq!(ctx.project_root, w.project);
            assert_eq!(ctx.staging, w.staging);
        }

        #[test]
        fn a_manual_run_on_the_real_tree_is_refused_unless_the_owner_opts_out() {
            let w = world();
            write_workflow(&w.project, "[verify]\nprefetch = false\n");
            let err = manual_gate_context(&w.project).unwrap_err().to_string();
            assert!(err.contains("real project tree"), "{err}");
            assert!(err.contains("unsandboxed = true"), "{err}");
            assert!(err.contains("--dir"), "{err}");
            let audit = w.audit_text();
            assert!(
                audit.contains("refused") && audit.contains("smoke"),
                "{audit}"
            );

            write_workflow(&w.project, "[verify]\nunsandboxed = true\n");
            let (_ctx, verify_cfg) = manual_gate_context(&w.project).unwrap();
            assert!(verify_cfg.unsandboxed);
        }
    }
}
