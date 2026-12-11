// verify.rs - Pre-draft verification gate (v0.10.8, v0.10.18.3, v0.17.11.29).
//
// Runs configurable build/lint/test checks in a staging directory.
// Used by `ta run` (after agent exit, before draft build) and
// by `ta verify` (standalone manual verification).
//
// v0.10.18.3: Streaming stdout/stderr, heartbeat progress, per-command
// configurable timeouts, and enhanced timeout error messages.
//
// v0.17.11.29: Diagnosable failures. A step with no output for a configured time
// is reported as hung (with the test names that started and never finished) and
// killed instead of waiting forever; failures name the failing tests; every step's
// duration is summarised at the end.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::io::{BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ta_changeset::draft_package::{ValidationEntry, VerificationWarning};
use ta_goal::GoalRunStore;
use ta_mcp_gateway::GatewayConfig;
use ta_runtime::verify_sandbox::{self, VerifyExtras, VerifyLimits, VerifyOutcome, VerifyRequest};
use ta_runtime::SandboxProvider;
use ta_submit::config::{VerifyCommand, VerifyConfig};

mod gate_copy;
pub(crate) use gate_copy::CopySource;

/// Result of running verification commands.
#[derive(Debug)]
pub struct VerificationResult {
    /// Whether all commands passed.
    pub passed: bool,
    /// Warnings for commands that failed (populated regardless of on_failure mode).
    /// For a refused step the warning's `output` is the refusal text: what happened,
    /// why, and what the owner can do.
    pub warnings: Vec<VerificationWarning>,
    /// A step was REFUSED: it did not run at all (no usable OS sandbox on this host, an
    /// invalid `[verify] allow_hosts`, a failed dependency prefetch). Re-running the
    /// agent cannot fix a refusal; the owner has to change the host or the config.
    pub refused: bool,
}

/// Load `.ta/workflow.toml` from the operator's project, never from a goal's staging copy.
///
/// The gates configured there (`[verify]`, `[[required_checks]]`, `[supervisor]`,
/// `[notify]`) run on the host after the agent exits. Staging is the agent's
/// writable workspace and does not receive the project's `.ta/workflow.toml`, so a
/// staging read silently ran no gates, and a `workflow.toml` the agent wrote there
/// would have chosen the commands the host executes (and could switch the gates off).
///
/// A file that exists but cannot be parsed is reported on stderr (and in the log) and
/// yields the default config, which has no gates. Callers that must not run a goal
/// with the gates silently off check [`workflow_load_error`] first.
pub fn load_trusted_workflow(project_root: &Path) -> ta_submit::WorkflowConfig {
    if let Some(why) = workflow_load_error(project_root) {
        tracing::error!(project = %project_root.display(), "{why}");
        eprintln!("ERROR: {why}");
        return ta_submit::WorkflowConfig::default();
    }
    ta_submit::WorkflowConfig::load_or_default(&project_root.join(".ta/workflow.toml"))
}

/// Why `<project_root>/.ta/workflow.toml` (with its local override) cannot be read, or
/// `None` when it is absent (no gates configured) or parses.
///
/// Reading it with a silent fallback to defaults would turn a typo into "no gates":
/// the draft would be built with the checks quietly off.
pub fn workflow_load_error(project_root: &Path) -> Option<String> {
    let path = project_root.join(".ta/workflow.toml");
    if !path.exists() {
        return None;
    }
    ta_submit::WorkflowConfig::load(&path).err().map(|e| {
        format!(
            "{} could not be read ({e}). Its [verify] and required_checks gates would be \
             skipped silently, so TA does not continue. Fix the TOML, or run with \
             --skip-verify to skip the [verify] gates on purpose.",
            path.display()
        )
    })
}

/// Where a goal's gates run and where their refusals are recorded.
#[derive(Debug, Clone)]
pub struct GateContext {
    /// The operator's project: denied to the commands, and the place their config
    /// is read from.
    pub project_root: PathBuf,
    /// The goal's staging directory: the commands' working directory and the only
    /// project location they may write.
    pub staging: PathBuf,
    /// The goal id, used for the audit trail and the sandbox's denial log.
    pub goal_id: String,
    /// Audit log to append gate refusals and opt-outs to. `None` skips auditing.
    pub audit_log: Option<PathBuf>,
    /// TA's state directory for this project: denied to the commands.
    pub state_dir: Option<PathBuf>,
    /// The owner's home directory, whose credential stores are denied to the commands.
    pub user_home: Option<PathBuf>,
}

impl GateContext {
    /// The context for a goal run from `config`'s project.
    pub fn for_goal(config: &GatewayConfig, goal_id: impl ToString, staging: &Path) -> Self {
        let env = ta_mcp_gateway::chat_launch::read_env(&config.workspace_root);
        Self {
            project_root: config.workspace_root.clone(),
            staging: staging.to_path_buf(),
            goal_id: goal_id.to_string(),
            audit_log: Some(config.audit_log.clone()),
            state_dir: env.state_dir,
            user_home: env.home,
        }
    }
}

/// How one gate command ended.
pub(crate) enum GateRun {
    /// It ran and exited (zero or not).
    Done(CommandOutput),
    /// It ran and was stopped or lost track of (hung, over the ceiling, left
    /// background processes). The text says what happened and what to change.
    Aborted(String),
    /// It did not run, and nothing was run in its place: the text says why and what
    /// the owner can do.
    Refused(String),
}

/// Run the `[verify]` commands on the host, in `dir`, unconfined. Test helper for the step
/// runner: no production gate runs unconfined in the real tree except by the owner's
/// `[verify] unsandboxed = true`, which goes through [`run_gate_command`].
#[cfg(test)]
fn run_verification(config: &VerifyConfig, dir: &Path) -> VerificationResult {
    run_steps(
        config,
        "unconfined, on the host",
        &mut |cmd, limits, position| match run_single_command_ext(
            &cmd.run,
            dir,
            limits,
            position,
            &[],
        ) {
            Ok(out) => GateRun::Done(out),
            Err(e) => GateRun::Aborted(e.to_string()),
        },
    )
}

/// Run verification commands inside a goal's staging directory, in the OS sandbox.
///
/// The commands run with: no network (unless `[verify] allow_hosts` lists hosts, which
/// are reached only through TA's logging egress proxy), no access to the project, TA's
/// state or the home directory's credential stores, writes only inside staging and a
/// scratch directory, a filtered environment, and every process they start tracked
/// and killed when they finish. Time is limited by progress (`no_output_timeout_secs`:
/// no output and no file activity), with `timeout` as the ceiling.
///
/// Cargo builds into the goal's own `<staging>/target`, never the project's shared
/// build cache (the sandbox cannot write under `.ta/`).
///
/// A host with no usable sandbox does not run the commands: the step is refused,
/// audited, and the result is flagged `refused`. `[verify] unsandboxed = true` is the
/// owner's explicit opt-out; it is announced on every run.
pub fn run_verification_in_staging(config: &VerifyConfig, ctx: &GateContext) -> VerificationResult {
    run_verification_in_staging_with(config, ctx, verify_sandbox::detect_provider())
}

fn run_verification_in_staging_with(
    config: &VerifyConfig,
    ctx: &GateContext,
    provider: SandboxProvider,
) -> VerificationResult {
    run_verification_as(config, ctx, "verify", provider)
}

/// [`run_verification_in_staging_with`] recorded in the audit log as `gate://<goal>/<what>`.
fn run_verification_as(
    config: &VerifyConfig,
    ctx: &GateContext,
    what: &'static str,
    provider: SandboxProvider,
) -> VerificationResult {
    if config.commands.is_empty() {
        return VerificationResult {
            passed: true,
            warnings: Vec::new(),
            refused: false,
        };
    }
    announce_gate(ctx, config, what);
    let mode = mode_line(config, &provider);
    run_steps(config, &mode, &mut |cmd, limits, position| {
        run_gate_command(
            ctx,
            config,
            what,
            &cmd.run,
            &cmd.run,
            limits,
            position,
            provider.clone(),
        )
    })
}

/// The audit name of the `[verify]` gate `ta draft apply` runs after the merge.
pub(crate) const APPLY_GATE: &str = "apply_verify";
/// The audit name of the gate `ta release-set cut` runs before it pushes.
pub(crate) const RELEASE_GATE: &str = "release_gate";

/// A gate that runs after approval, against the owner's own tree.
pub(crate) struct PostApprovalGate<'a> {
    pub gateway: &'a GatewayConfig,
    /// The owner's project directory. Never written by the gate commands.
    pub project_root: &'a Path,
    /// Names the run in the audit trail (`gate://<goal_id>/<what>`) and the sandbox's
    /// denial log: a goal id for `ta draft apply`, the release name for a cut.
    pub goal_id: String,
    /// [`APPLY_GATE`] or [`RELEASE_GATE`].
    pub what: &'static str,
    pub source: CopySource,
}

/// Run the `[verify]`-style commands in `config` after approval: inside the OS sandbox,
/// in a throwaway copy of the tree (see [`gate_copy`]), deleted afterwards.
///
/// The commands are the owner's, but they run the code that was just approved (build
/// scripts, tests, proc macros), so they get the same confinement as the gates that run
/// before the draft exists: no network unless `[verify] allow_hosts` lists hosts, no
/// access to the real project, TA's state or the credential stores, writes only in the
/// copy. The copy is made from [`CopySource`]; a gate that needs git state finds a fresh
/// one-commit repository there.
///
/// A host with no usable sandbox, or a copy that cannot be made, refuses the gate
/// (`refused`, audited): nothing runs in its place. `[verify] unsandboxed = true` is the
/// owner's explicit opt-out: the commands then run in the real tree, with the owner's
/// full environment, as they did before, and TA warns on every run.
///
/// Cost: the copy has no build cache, so a Rust project is compiled from scratch on every
/// run; that is accepted in exchange for keeping the approved code away from the real tree.
pub(crate) fn run_verification_post_approval(
    config: &VerifyConfig,
    gate: &PostApprovalGate<'_>,
) -> VerificationResult {
    run_verification_post_approval_with(config, gate, verify_sandbox::detect_provider())
}

fn run_verification_post_approval_with(
    config: &VerifyConfig,
    gate: &PostApprovalGate<'_>,
    provider: SandboxProvider,
) -> VerificationResult {
    if config.commands.is_empty() {
        return VerificationResult {
            passed: true,
            warnings: Vec::new(),
            refused: false,
        };
    }
    let mut ctx = GateContext::for_goal(gate.gateway, &gate.goal_id, gate.project_root);
    ctx.project_root = gate.project_root.to_path_buf();
    if config.unsandboxed {
        // No copy: the owner chose to run the gates with full access, so the real tree
        // (warm build cache, `./dev`, nix) is where they run, as before.
        return run_verification_as(config, &ctx, gate.what, provider);
    }
    let copy = match gate_copy::make_gate_copy(
        gate.project_root,
        &gate.gateway.staging_dir,
        gate.source,
        &gate.goal_id,
    ) {
        Ok(copy) => copy,
        Err(why) => {
            let reason = format!(
                "the gate commands were not run: the throwaway copy of {} they run in could not \
                 be made ({why}). Nothing was run in its place. Free disk space or fix the \
                 problem named above and run the gate again; `[verify] unsandboxed = true` in \
                 .ta/workflow.toml runs the commands in the real tree without a copy or a sandbox.",
                gate.project_root.display()
            );
            tracing::error!(gate = gate.what, goal_id = %gate.goal_id, "gate refused: {reason}");
            audit_gate(&ctx, "refused", gate.what, "", &reason);
            return VerificationResult {
                passed: false,
                warnings: vec![VerificationWarning {
                    command: "(preparing the gate copy)".to_string(),
                    exit_code: None,
                    output: reason,
                }],
                refused: true,
            };
        }
    };
    ctx.staging = copy.path().to_path_buf();
    println!(
        "  Gate copy: {} file(s) from {} in {} ({}); deleted when the gates finish. The build \
         cache starts empty, so a Rust project compiles from scratch.",
        copy.files,
        gate.source.describe(),
        copy.path().display(),
        if copy.git_state {
            "with a fresh one-commit git repository of those files"
        } else {
            "no git state"
        }
    );
    let result = run_verification_as(config, &ctx, gate.what, provider);
    copy.remove();
    result
}

/// The longest a workflow gate or golden check may run, however much progress it shows.
/// These run a whole build and test of the tree, so the ceiling is high; the limit that
/// ends a stuck command is the no-output one (`[verify] no_output_timeout_secs`).
const AD_HOC_GATE_CEILING: Duration = Duration::from_secs(6 * 3600);

/// Runs commands the owner (or a workflow definition) wrote against a goal's staging
/// directory, outside the `[verify]` command list: the serial-phase and wave gates of
/// `ta run --workflow`, and the check command of `ta golden`.
///
/// Same path as `[verify]`: in the OS sandbox unless the project's
/// `[verify] unsandboxed = true`, a refusal audited as `gate://<goal>/<what>` and
/// never replaced by a host run. The `[verify]` settings are read from the owner's
/// project, never from the staging copy.
pub(crate) struct AdHocGates<'a> {
    gateway: &'a GatewayConfig,
    goal_id: String,
    what: &'static str,
    verify: VerifyConfig,
    provider: SandboxProvider,
    announced: std::cell::Cell<bool>,
}

impl<'a> AdHocGates<'a> {
    /// Gates for goal `goal_id` of `gateway`'s project, with that project's `[verify]`
    /// settings. A project file that cannot be parsed is reported and gives the
    /// defaults: sandbox on, no network, no opt-out.
    pub(crate) fn new(
        gateway: &'a GatewayConfig,
        goal_id: impl ToString,
        what: &'static str,
    ) -> Self {
        let verify = load_trusted_workflow(&gateway.workspace_root).verify;
        Self::with(
            gateway,
            goal_id,
            what,
            verify,
            verify_sandbox::detect_provider(),
        )
    }

    pub(crate) fn with(
        gateway: &'a GatewayConfig,
        goal_id: impl ToString,
        what: &'static str,
        verify: VerifyConfig,
        provider: SandboxProvider,
    ) -> Self {
        Self {
            gateway,
            goal_id: goal_id.to_string(),
            what,
            verify,
            provider,
            announced: std::cell::Cell::new(false),
        }
    }

    /// Run `command` (a shell line) with `staging` as its working directory.
    pub(crate) fn run_command(&self, staging: &Path, command: &str) -> GateRun {
        let ctx = GateContext::for_goal(self.gateway, &self.goal_id, staging);
        if !self.announced.replace(true) {
            announce_gate(&ctx, &self.verify, self.what);
            println!("  Gates run {}.", mode_line(&self.verify, &self.provider));
        }
        let limits = CommandLimits {
            timeout: AD_HOC_GATE_CEILING,
            no_output_timeout: self
                .verify
                .command_no_output_timeout(&VerifyCommand {
                    run: command.to_string(),
                    timeout_secs: None,
                    no_output_timeout_secs: None,
                })
                .map(Duration::from_secs),
            heartbeat_interval: Duration::from_secs(self.verify.heartbeat_interval_secs.max(1)),
        };
        run_gate_command(
            &ctx,
            &self.verify,
            self.what,
            command,
            command,
            &limits,
            (1, 1),
            self.provider.clone(),
        )
    }
}

impl ta_workflow::GateRunner for AdHocGates<'_> {
    fn run(
        &self,
        gate: &ta_workflow::WorkflowGate,
        staging_dir: &Path,
    ) -> Result<ta_workflow::GateResult, ta_workflow::GateError> {
        let (passed, exit_code, output, elapsed) = match self
            .run_command(staging_dir, &gate.command_str())
        {
            GateRun::Done(out) => (out.success, out.exit_code, out.combined_output, out.elapsed),
            GateRun::Aborted(why) => (false, None, why, Duration::ZERO),
            GateRun::Refused(why) => return Err(ta_workflow::GateError::Refused(why)),
        };
        Ok(ta_workflow::GateResult {
            gate: gate.clone(),
            passed,
            exit_code,
            output,
            elapsed_secs: elapsed.as_secs_f64(),
        })
    }
}

/// The longest a `required_checks` command may run, however much progress it shows.
const REQUIRED_CHECK_CEILING: Duration = Duration::from_secs(3600);

/// Run the `required_checks` in the goal's staging directory, in the same OS sandbox
/// as the `[verify]` commands (same `[verify] allow_hosts`, `prefetch`, `unsandboxed`).
///
/// Each check is a program and arguments split on whitespace: no shell syntax is
/// interpreted. A check that cannot run (no usable sandbox) is recorded with exit code
/// -1 and the refusal text in `stdout_tail`, so the draft's validation log shows it
/// failed and `ta draft approve` stays blocked until the owner decides.
pub fn run_required_checks(
    checks: &[String],
    config: &VerifyConfig,
    ctx: &GateContext,
) -> Vec<ValidationEntry> {
    run_required_checks_with(checks, config, ctx, verify_sandbox::detect_provider())
}

fn run_required_checks_with(
    checks: &[String],
    config: &VerifyConfig,
    ctx: &GateContext,
    provider: SandboxProvider,
) -> Vec<ValidationEntry> {
    if checks.iter().all(|c| c.split_whitespace().next().is_none()) {
        return Vec::new();
    }
    announce_gate(ctx, config, "required_check");
    println!("  Required checks run {}.", mode_line(config, &provider));
    let total = checks.len();
    let mut entries = Vec::new();
    for (i, check) in checks.iter().enumerate() {
        let parts: Vec<&str> = check.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        let command = argv_command(&parts);
        let limits = CommandLimits {
            timeout: REQUIRED_CHECK_CEILING,
            no_output_timeout: config
                .command_no_output_timeout(&VerifyCommand {
                    run: check.clone(),
                    timeout_secs: None,
                    no_output_timeout_secs: None,
                })
                .map(Duration::from_secs),
            heartbeat_interval: Duration::from_secs(config.heartbeat_interval_secs.max(1)),
        };
        let started = Instant::now();
        let run = run_gate_command(
            ctx,
            config,
            "required_check",
            check,
            &command,
            &limits,
            (i + 1, total),
            provider.clone(),
        );
        let duration_secs = started.elapsed().as_secs();
        let (exit_code, tail) = match run {
            GateRun::Done(out) => {
                let lines: Vec<String> = out.combined_output.lines().map(str::to_string).collect();
                (out.exit_code.unwrap_or(-1), last_lines(&lines, 20).0)
            }
            GateRun::Aborted(text) => (-1, text),
            GateRun::Refused(text) => (-1, format!("REFUSED, not run: {text}")),
        };
        let pass = if exit_code == 0 { "+" } else { "x" };
        println!("  [{}] {} ({}s)", pass, check, duration_secs);
        entries.push(ValidationEntry {
            command: check.clone(),
            exit_code,
            duration_secs,
            stdout_tail: tail,
        });
    }
    entries
}

/// One command line that runs `parts[0]` with the rest as plain arguments, so a
/// `required_checks` entry keeps the no-shell meaning it always had: `$HOME`, `&&`,
/// `;`, backticks and globs reach the program as text.
#[cfg(not(windows))]
fn argv_command(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| format!("'{}'", p.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Windows: `cmd.exe` has no quoting that stops its own operators for every program,
/// so the entry is passed as written.
#[cfg(windows)]
fn argv_command(parts: &[&str]) -> String {
    parts.join(" ")
}

/// What the gate runs under, for the step header.
fn mode_line(config: &VerifyConfig, provider: &SandboxProvider) -> String {
    if config.unsandboxed {
        return "UNSANDBOXED (`[verify] unsandboxed = true`): with your full environment, \
                credentials and network"
            .to_string();
    }
    let net = if config.allow_hosts.is_empty() {
        "no network".to_string()
    } else {
        format!("network only to {}", config.allow_hosts.join(", "))
    };
    format!("in the OS sandbox ({provider:?}; {net}; writes only in staging)")
}

/// Things the owner must hear once at the start of a gate run: a removed policy key
/// that is still in `.ta/policy.yaml`, and the unsandboxed opt-out.
pub(crate) fn announce_gate(ctx: &GateContext, config: &VerifyConfig, what: &str) {
    // The same key written into `[verify]` of workflow.toml (a plausible guess for an
    // owner who remembers the policy key) is silently dropped by the lenient loader.
    if let Some(value) = std::fs::read_to_string(ctx.project_root.join(".ta/workflow.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|t| {
            t.get("verify")?
                .get(ta_policy::document::REMOVED_VERIFY_ALLOW_NETWORK)
                .cloned()
        })
    {
        let json = serde_json::to_value(&value).unwrap_or(serde_json::Value::Null);
        if ta_policy::document::note_removed_verify_key(
            ta_policy::document::REMOVED_VERIFY_ALLOW_NETWORK,
            &json,
        ) {
            audit_gate(
                ctx,
                "removed-key-ignored",
                what,
                "",
                &format!(
                    "`.ta/workflow.toml` [verify] has the removed key `{}` = {json}; it is \
                     ignored. Network for gate commands is `[verify] allow_hosts = [\"host\"]`.",
                    ta_policy::document::REMOVED_VERIFY_ALLOW_NETWORK,
                ),
            );
        }
    }
    for hit in ta_policy::document::check_policy_file_for_removed_keys(&ctx.project_root) {
        if hit.announced {
            audit_gate(
                ctx,
                "removed-key-ignored",
                what,
                "",
                &format!(
                    "`.ta/policy.yaml` table `{}` still has the removed key `{}` = {}; it is \
                     ignored. Network for gate commands is `[verify] allow_hosts` in \
                     .ta/workflow.toml; for auto-approve verification it is \
                     `verify_allow_hosts: [\"host\"]` in the policy.",
                    hit.path,
                    ta_policy::document::REMOVED_VERIFY_ALLOW_NETWORK,
                    hit.value
                ),
            );
        }
    }
    if config.unsandboxed {
        let why = "`[verify] unsandboxed = true` is set in .ta/workflow.toml: the gate commands \
                   (code the agent wrote: tests, build scripts, proc macros) run on your host \
                   with your full environment, credentials and network, with no OS sandbox. \
                   Remove the key to sandbox them again.";
        tracing::warn!(gate = what, goal_id = ctx.goal_id.as_str(), "{why}");
        eprintln!("WARNING: {why}");
        audit_gate(ctx, "unsandboxed-opt-out", what, "", why);
    }
}

/// Append a gate decision to the audit log. A failure to write it is reported but never
/// hides the decision itself.
pub(crate) fn audit_gate(ctx: &GateContext, event: &str, what: &str, command: &str, detail: &str) {
    let Some(path) = &ctx.audit_log else {
        return;
    };
    let result = ta_audit::AuditLog::open(path).and_then(|mut log| {
        let mut ev = ta_audit::AuditEvent::new("ta-cli", ta_audit::AuditAction::PolicyDecision)
            .with_target(format!("gate://{}/{}", ctx.goal_id, what))
            .with_metadata(serde_json::json!({
                "event": event,
                "gate": what,
                "command": command,
                "detail": detail,
                "goal_id": ctx.goal_id,
            }));
        if let Ok(id) = uuid::Uuid::parse_str(&ctx.goal_id) {
            ev = ev.with_goal_run_id(id);
        }
        log.append(&mut ev)
    });
    if let Err(e) = result {
        tracing::warn!(path = %path.display(), error = %e, "gate decision could not be audited");
        eprintln!(
            "[warn] The gate decision `{event}` could not be written to the audit log at {} ({e}). \
             Check the file's permissions.",
            path.display()
        );
    }
}

/// Output collected from a running gate command, one line at a time, echoed live.
struct OutputSink {
    label: String,
    partial: Vec<u8>,
    lines: Vec<String>,
}

impl OutputSink {
    fn new(label: String) -> Self {
        Self {
            label,
            partial: Vec::new(),
            lines: Vec::new(),
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        self.partial.extend_from_slice(chunk);
        while let Some(pos) = self.partial.iter().position(|b| *b == b'\n') {
            let raw: Vec<u8> = self.partial.drain(..=pos).collect();
            self.line(&raw[..pos]);
        }
    }

    fn line(&mut self, raw: &[u8]) {
        let text = String::from_utf8_lossy(raw);
        let text = text.trim_end_matches('\r').to_string();
        println!("        [{}] {}", self.label, text);
        self.lines.push(text);
    }

    /// Flush a last line that had no newline.
    fn finish(&mut self) {
        if !self.partial.is_empty() {
            let rest = std::mem::take(&mut self.partial);
            self.line(&rest);
        }
    }
}

/// The cargo environment for a command run in the sandbox: the goal's own target
/// directory (the shared build cache lives under `.ta/`, which the sandbox cannot write)
/// and the lean-build variables the goal's agent was given.
fn sandbox_cargo_env(staging: &Path) -> Vec<(String, String)> {
    if !staging.join("Cargo.toml").exists() {
        return Vec::new();
    }
    let mut env = vec![(
        "CARGO_TARGET_DIR".to_string(),
        goal_target_dir(staging).display().to_string(),
    )];
    env.extend(super::build_cache::gate_lean_env(staging));
    env
}

/// Run one gate command (a `[verify]` command or a `required_checks` entry) and say
/// how it ended. `shown` is the text the owner wrote, `command` the line that runs.
///
/// In the sandbox unless `[verify] unsandboxed = true`. Anything that stops the sandbox
/// from being set up is a refusal: audited, explained, and nothing runs instead.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_gate_command(
    ctx: &GateContext,
    config: &VerifyConfig,
    what: &str,
    shown: &str,
    command: &str,
    limits: &CommandLimits,
    position: (usize, usize),
    provider: SandboxProvider,
) -> GateRun {
    let refuse = |reason: String| -> GateRun {
        tracing::error!(gate = what, command = shown, "gate refused: {reason}");
        audit_gate(ctx, "refused", what, shown, &reason);
        GateRun::Refused(reason)
    };

    let mut hosts = Vec::new();
    for raw in &config.allow_hosts {
        match ta_policy::document::validate_verify_host(raw) {
            Ok(h) => hosts.push(h),
            Err(why) => {
                return refuse(format!(
                    "`[verify] allow_hosts` in .ta/workflow.toml has an invalid entry, so \
                     `{shown}` was not run: {why}"
                ));
            }
        }
    }

    let sink = Arc::new(Mutex::new(OutputSink::new(command_label(shown))));
    let inherited: HashMap<String, String> = std::env::vars().collect();
    let mut sandbox_limits = VerifyLimits::new(
        limits.no_output_timeout.unwrap_or(limits.timeout),
        limits.timeout,
    );
    sandbox_limits.status_interval = limits.heartbeat_interval.max(Duration::from_secs(1));
    let req = VerifyRequest {
        command,
        staging: &ctx.staging,
        project_root: &ctx.project_root,
        state_dir: ctx.state_dir.as_deref(),
        user_home: ctx.user_home.as_deref(),
        inherited_env: &inherited,
        allow_hosts: &hosts,
        limits: sandbox_limits,
        prefetch: config.prefetch,
        goal_id: &ctx.goal_id,
    };
    let out_sink = Arc::clone(&sink);
    let status_sink = Arc::clone(&sink);
    let status_label = format!("{}/{} {}", position.0, position.1, command_label(shown));
    let mut extras = VerifyExtras {
        env: if config.unsandboxed {
            goal_cargo_env(&ctx.staging)
        } else {
            sandbox_cargo_env(&ctx.staging)
        },
        on_output: Some(Box::new(move |chunk| {
            out_sink
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(chunk)
        })),
        on_status: Some(Box::new(move |elapsed, quiet| {
            let lines = status_sink
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .lines
                .len();
            // Falls back to a plain line when stdout is not a terminal (CI logs).
            if std::io::stdout().is_terminal() {
                print!(
                    "\r        [{}] still running... {}s, {} lines    ",
                    status_label,
                    elapsed.as_secs(),
                    lines
                );
                let _ = std::io::Write::flush(&mut std::io::stdout());
            } else {
                println!(
                    "        [{}] still running... ({}s elapsed, {} lines captured, \
                     {}s since last progress)",
                    status_label,
                    elapsed.as_secs(),
                    lines,
                    quiet.as_secs()
                );
            }
        })),
        tail_bytes: None,
    };

    let started = Instant::now();
    let outcome = if config.unsandboxed {
        tracing::warn!(
            gate = what,
            command = shown,
            goal_id = ctx.goal_id.as_str(),
            "running a gate command WITHOUT the OS sandbox ([verify] unsandboxed = true)"
        );
        audit_gate(
            ctx,
            "ran-unsandboxed",
            what,
            shown,
            "owner opt-out `[verify] unsandboxed = true`",
        );
        verify_sandbox::run_unsandboxed_with(&req, &mut extras)
    } else {
        verify_sandbox::run_sandboxed_with(&req, provider, &mut extras)
    };
    drop(extras);
    let elapsed = started.elapsed();
    let (lines, combined) = {
        let mut s = sink.lock().unwrap_or_else(|p| p.into_inner());
        s.finish();
        (s.lines.clone(), s.lines.join("\n"))
    };
    // The removed-key note is about the sandbox's missing network; an unsandboxed run
    // has the whole network, so it would only mislead.
    let note = if config.unsandboxed {
        None
    } else {
        removed_key_note()
    };

    match outcome {
        VerifyOutcome::Passed { .. } => GateRun::Done(CommandOutput {
            success: true,
            exit_code: Some(0),
            combined_output: combined,
            elapsed,
        }),
        VerifyOutcome::Failed { exit, .. } => GateRun::Done(CommandOutput {
            success: false,
            exit_code: exit,
            combined_output: match note {
                Some(n) => format!("{combined}\n{n}"),
                None => combined,
            },
            elapsed,
        }),
        VerifyOutcome::IdleTimeout { idle_timeout, .. } => GateRun::Aborted(hung_message(
            position,
            shown,
            idle_timeout,
            elapsed,
            &lines,
            note.as_deref(),
        )),
        VerifyOutcome::MaxDurationReached { max_duration, .. } => GateRun::Aborted(
            timeout_message(shown, max_duration, &lines, note.as_deref()),
        ),
        other @ VerifyOutcome::BackgroundProcesses { .. } => {
            GateRun::Aborted(other.failure_reason_with_removed_keys(shown, &[]))
        }
        VerifyOutcome::NetworkUnavailable { reason } => refuse(format!(
            "`[verify] allow_hosts` could not be honoured, so `{shown}` was not run (the \
             network was NOT opened instead): {reason} Fix or empty `allow_hosts` under \
             [verify] in .ta/workflow.toml."
        )),
        VerifyOutcome::PrefetchFailed { command, reason } => refuse(format!(
            "`{shown}` was not run: downloading its locked dependencies first (`{command}`) \
             failed: {reason} Fix the dependency problem, or set `prefetch = false` under \
             [verify] in .ta/workflow.toml if the project has no dependencies to download."
        )),
        VerifyOutcome::Unavailable { reason } => refuse(format!(
            "`{shown}` was not run: this host cannot sandbox it ({reason}). Gate commands \
             run code the agent wrote, so TA does not run them without the OS sandbox. Make a \
             sandbox available on this host (macOS: /usr/bin/sandbox-exec; Linux: bwrap and \
             a kernel with Landlock and seccomp; Windows: AppContainer), or accept the risk \
             by setting `unsandboxed = true` under [verify] in .ta/workflow.toml (the \
             commands then run with your full access, and TA warns on every run).{}",
            if what == "verify" || what == APPLY_GATE {
                " Or skip the [verify] gates for one run with `--skip-verify`."
            } else {
                ""
            }
        )),
        VerifyOutcome::SpawnFailed { reason } => GateRun::Aborted(format!(
            "Failed to spawn '{shown}' in the sandbox: {reason}"
        )),
    }
}

/// When this process has read a `.ta/policy.yaml` that still has the removed
/// `verify_allow_network` key: why a blocked download may be the cause of a failure, and
/// what to write instead.
fn removed_key_note() -> Option<String> {
    let seen = ta_policy::document::removed_verify_keys_seen();
    if seen.is_empty() {
        return None;
    }
    Some(format!(
        "Note: `.ta/policy.yaml` still has the removed key {} (ignored; it is no longer \
         honoured, and it never gave these gate commands a network). The sandbox has NO \
         network unless hosts are listed. If this failure is a blocked download or connection, \
         allow only the hosts it needs: `[verify] allow_hosts = [\"host\"]` in \
         .ta/workflow.toml for these gate commands (`verify_allow_hosts: [\"host\"]` in \
         .ta/policy.yaml for auto-approve verification), then delete the old key.",
        seen.iter()
            .map(|k| format!("`{k}`"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// The error for a step that printed nothing for the no-output limit.
fn hung_message(
    position: (usize, usize),
    cmd: &str,
    limit: Duration,
    elapsed: Duration,
    lines: &[String],
    note: Option<&str>,
) -> String {
    let diag = diagnose_output(lines);
    let tail = last_lines(lines, 20);
    let mut msg = format!(
        "Verification step {}/{} HUNG: `{}` printed no output for {}s (ran {}s \
         in total) and was killed.\n\
         {}\n\
         Last {} line(s) of output:\n{}\n\n\
         To change the limit, set it for this command in .ta/workflow.toml:\n\
         [[verify.commands]]\n\
         run = \"{}\"\n\
         no_output_timeout_secs = {}   # 0 disables the check\n\
         or for every command:\n\
         [verify]\n\
         no_output_timeout_secs = {}   # default 300, 0 disables",
        position.0,
        position.1,
        cmd,
        limit.as_secs(),
        elapsed.as_secs(),
        diag.hang_summary().trim_end(),
        tail.1,
        tail.0,
        cmd.replace('"', "\\\""),
        limit.as_secs().max(1) * 2,
        limit.as_secs().max(1) * 2,
    );
    if let Some(n) = note {
        msg.push_str("\n\n");
        msg.push_str(n);
    }
    msg
}

/// The error for a step still running at its total time limit.
fn timeout_message(cmd: &str, timeout: Duration, lines: &[String], note: Option<&str>) -> String {
    let (context, count) = last_lines(lines, 20);
    let mut msg = format!(
        "Command timed out after {}s: {}\n\n\
         Last {} lines of output:\n{}\n\n\
         To increase the timeout, set timeout_secs for this command in .ta/workflow.toml:\n\
         [[verify.commands]]\n\
         run = \"{}\"\n\
         timeout_secs = {}",
        timeout.as_secs(),
        cmd,
        count,
        context,
        cmd,
        timeout.as_secs() * 2
    );
    if let Some(n) = note {
        msg.push_str("\n\n");
        msg.push_str(n);
    }
    msg
}

/// The cargo environment for commands run in a goal's staging directory: the build
/// directory, and the same lean-build variables the goal's agent was given so the
/// gates reuse the agent's compiled output.
pub fn goal_cargo_env(staging_dir: &Path) -> Vec<(String, String)> {
    if staging_dir.join("Cargo.toml").exists() {
        let target = super::build_cache::gate_target_dir(staging_dir)
            .unwrap_or_else(|| goal_target_dir(staging_dir));
        let mut env = vec![("CARGO_TARGET_DIR".to_string(), target.display().to_string())];
        env.extend(super::build_cache::gate_lean_env(staging_dir));
        env
    } else {
        Vec::new()
    }
}

/// A goal's own cargo target directory. Lives inside the staging directory, so it is
/// removed with it and is never shared with the source tree's `target/`.
pub fn goal_target_dir(staging_dir: &Path) -> std::path::PathBuf {
    staging_dir.join("target")
}

/// Runs one step: the command, its limits and its `(position, total)`.
type StepRunner<'a> = dyn FnMut(&VerifyCommand, &CommandLimits, (usize, usize)) -> GateRun + 'a;

/// Run the configured steps one at a time through `runner`, print each result and a
/// timing summary, and collect the outcome. `mode` says what the commands run under.
fn run_steps(config: &VerifyConfig, mode: &str, runner: &mut StepRunner<'_>) -> VerificationResult {
    if config.commands.is_empty() {
        return VerificationResult {
            passed: true,
            warnings: Vec::new(),
            refused: false,
        };
    }

    let total = config.commands.len();
    let total_timeout_secs: u64 = config
        .commands
        .iter()
        .map(|c| config.command_timeout(c))
        .sum();

    println!();
    println!(
        "[apply] Running verification ({} command{}, timeout {}s), {}:",
        total,
        if total == 1 { "" } else { "s" },
        total_timeout_secs,
        mode
    );
    for (i, cmd) in config.commands.iter().enumerate() {
        let quiet_limit = match config.command_no_output_timeout(cmd) {
            Some(s) => format!("hung after {}s without progress", s),
            None => "no-output limit off".to_string(),
        };
        println!(
            "  {}/{}  {}  ({}s, {})",
            i + 1,
            total,
            cmd.run,
            config.command_timeout(cmd),
            quiet_limit
        );
    }
    println!();

    let mut warnings = Vec::new();
    let mut all_passed = true;
    let mut refused = false;
    // (label, outcome, elapsed) per step, printed as a summary at the end.
    let mut timings: Vec<(String, &'static str, Duration)> = Vec::new();

    for (i, cmd) in config.commands.iter().enumerate() {
        let timeout_secs = config.command_timeout(cmd);
        let timeout = Duration::from_secs(timeout_secs);
        let heartbeat = Duration::from_secs(config.heartbeat_interval_secs);
        let no_output = config
            .command_no_output_timeout(cmd)
            .map(Duration::from_secs);

        // Overwrite the previous spinner line (or blank line) to highlight the active step.
        if std::io::stdout().is_terminal() {
            let indicator = format!("▶ {}/{}  {}", i + 1, total, cmd.run);
            print!(
                "\r{}{}\r",
                indicator,
                " ".repeat(80_usize.saturating_sub(indicator.len()))
            );
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }

        let step_start = Instant::now();
        match runner(
            cmd,
            &CommandLimits {
                timeout,
                no_output_timeout: no_output,
                heartbeat_interval: heartbeat,
            },
            (i + 1, total),
        ) {
            GateRun::Done(output) => {
                if output.success {
                    timings.push((cmd.run.clone(), "PASS", output.elapsed));
                    println!(
                        "  [{}/{}] PASS  {} ({:.1}s)",
                        i + 1,
                        total,
                        cmd.run,
                        output.elapsed.as_secs_f64()
                    );
                } else {
                    all_passed = false;
                    timings.push((cmd.run.clone(), "FAIL", output.elapsed));
                    println!(
                        "  [{}/{}] FAIL  {} (exit code: {}, {:.1}s)",
                        i + 1,
                        total,
                        cmd.run,
                        output.exit_code.unwrap_or(-1),
                        output.elapsed.as_secs_f64()
                    );

                    let lines: Vec<String> =
                        output.combined_output.lines().map(str::to_string).collect();
                    let diag = diagnose_output(&lines);
                    let summary = diag.failure_summary();
                    if !summary.is_empty() {
                        println!("{}", summary);
                    }
                    let stored =
                        format!("{}{}", summary, truncate_head_tail(&output.combined_output));

                    warnings.push(VerificationWarning {
                        command: cmd.run.clone(),
                        exit_code: output.exit_code,
                        output: stored,
                    });
                }
            }
            GateRun::Aborted(text) => {
                all_passed = false;
                let outcome = if text.contains("HUNG") {
                    "HUNG"
                } else {
                    "ERROR"
                };
                timings.push((cmd.run.clone(), outcome, step_start.elapsed()));
                println!("  [{}/{}] {}  {}\n{}", i + 1, total, outcome, cmd.run, text);
                warnings.push(VerificationWarning {
                    command: cmd.run.clone(),
                    exit_code: None,
                    output: text,
                });
            }
            GateRun::Refused(text) => {
                all_passed = false;
                refused = true;
                timings.push((cmd.run.clone(), "REFUSED", step_start.elapsed()));
                println!(
                    "  [{}/{}] REFUSED  {} (not run)\n{}",
                    i + 1,
                    total,
                    cmd.run,
                    text
                );
                warnings.push(VerificationWarning {
                    command: cmd.run.clone(),
                    exit_code: None,
                    output: text,
                });
                // The same cause refuses every later step: stop instead of repeating it.
                if i + 1 < total {
                    println!("  {} later step(s) were not attempted.", total - (i + 1));
                }
                break;
            }
        }
    }

    println!();
    println!("  Step timings:");
    for (i, (run, outcome, elapsed)) in timings.iter().enumerate() {
        println!(
            "    {}/{}  {:<7} {:>7.1}s  {}",
            i + 1,
            total,
            outcome,
            elapsed.as_secs_f64(),
            run
        );
    }

    if all_passed {
        println!("  All verification checks passed.");
    } else {
        println!(
            "  {} of {} verification checks failed.",
            warnings.len(),
            config.commands.len()
        );
    }

    VerificationResult {
        passed: all_passed,
        warnings,
        refused,
    }
}

/// Keep the first and last part of long output (failing test names are usually at the
/// end). Splits on char boundaries, so multi-byte output never panics.
fn truncate_head_tail(s: &str) -> String {
    const HEAD: usize = 600;
    const TAIL: usize = 1400;
    if s.len() <= HEAD + TAIL {
        return s.to_string();
    }
    let mut head_end = HEAD;
    while !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = s.len() - TAIL;
    while !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!(
        "{}\n... ({} bytes omitted, {} bytes total) ...\n{}",
        &s[..head_end],
        tail_start - head_end,
        s.len(),
        &s[tail_start..]
    )
}

/// What a command's output says about test progress.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct OutputDiagnosis {
    /// Tests that reported a failure (`test x ... FAILED`, `---- x stdout ----`).
    pub failing: Vec<String>,
    /// Tests that started (or are reported as running long) and never finished.
    pub unfinished: Vec<String>,
    /// The last cargo `Running ...` line (which test binary was executing).
    pub last_binary: Option<String>,
}

impl OutputDiagnosis {
    /// Lines naming the failing tests, or an empty string when there are none.
    pub fn failure_summary(&self) -> String {
        if self.failing.is_empty() {
            return String::new();
        }
        let mut out = format!("  Failing tests ({}):\n", self.failing.len());
        for name in self.failing.iter().take(25) {
            out.push_str(&format!("    - {}\n", name));
        }
        if self.failing.len() > 25 {
            out.push_str(&format!("    ... and {} more\n", self.failing.len() - 25));
        }
        out
    }

    /// Lines naming the tests that were still running, or an empty string.
    pub fn hang_summary(&self) -> String {
        let mut out = String::new();
        if let Some(bin) = &self.last_binary {
            out.push_str(&format!("  Last test binary started: {}\n", bin));
        }
        if self.unfinished.is_empty() {
            out.push_str("  No test was seen starting without finishing (the step is not a libtest run, or it printed nothing).\n");
        } else {
            out.push_str("  Last tests started and not finished:\n");
            let start = self.unfinished.len().saturating_sub(8);
            for name in &self.unfinished[start..] {
                out.push_str(&format!("    - {}\n", name));
            }
        }
        out
    }
}

/// Read libtest/cargo output and extract failing and still-running test names.
pub(crate) fn diagnose_output(lines: &[String]) -> OutputDiagnosis {
    let mut diag = OutputDiagnosis::default();
    for raw in lines {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("Running ") {
            diag.last_binary = Some(rest.trim().to_string());
            continue;
        }
        if let Some(rest) = line.strip_prefix("---- ") {
            if let Some(name) = rest.strip_suffix(" stdout ----") {
                let name = name.trim().to_string();
                if !diag.failing.contains(&name) {
                    diag.failing.push(name);
                }
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("test ") else {
            continue;
        };
        if let Some((name, _)) = rest.split_once(" has been running for over ") {
            let name = name.trim().to_string();
            diag.unfinished.retain(|n| n != &name);
            diag.unfinished.push(name);
            continue;
        }
        if let Some((name, result)) = rest.split_once(" ... ") {
            let name = name.trim().to_string();
            let result = result.trim();
            if result.is_empty() {
                diag.unfinished.retain(|n| n != &name);
                diag.unfinished.push(name);
            } else {
                diag.unfinished.retain(|n| n != &name);
                if result.starts_with("FAILED") && !diag.failing.contains(&name) {
                    diag.failing.push(name);
                }
            }
        } else if let Some(name) = rest.strip_suffix(" ...") {
            let name = name.trim().to_string();
            diag.unfinished.retain(|n| n != &name);
            diag.unfinished.push(name);
        }
    }
    diag
}

/// Output from running a single verification command.
#[derive(Debug)]
pub(crate) struct CommandOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub combined_output: String,
    pub elapsed: Duration,
}

/// Time limits for one verification command.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CommandLimits {
    /// Hard limit on total run time.
    pub timeout: Duration,
    /// Report the step as hung (and kill it) after this long without any output.
    /// `None` disables the check.
    pub no_output_timeout: Option<Duration>,
    pub heartbeat_interval: Duration,
}

/// Short label for a command (first two path components or first 40 chars).
fn command_label(cmd: &str) -> String {
    let trimmed = cmd.trim();
    // Use the first word (binary name) as the label.
    let first_word = trimmed.split_whitespace().next().unwrap_or(trimmed);
    // Strip path prefix if present (e.g., ./dev → dev).
    let base = first_word.rsplit('/').next().unwrap_or(first_word);
    if base.len() > 30 {
        format!("{}…", &base[..29])
    } else {
        base.to_string()
    }
}

/// Kill the command and everything it started (the shell plus its cargo/test children).
fn kill_command_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // The child was spawned as its own process group leader, so -pid reaches every
        // descendant; killing only the shell would leave a hung test binary running.
        let pid = child.id() as i32;
        // SAFETY: plain syscall on a pid we spawned; failure is ignored and we fall back
        // to killing the direct child below.
        unsafe {
            libc::killpg(pid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .output();
    }
    let _ = child.kill();
    let _ = child.wait(); // Reap zombie.
}

/// Run a single shell command with only a total timeout (no no-output limit).
#[cfg(test)]
fn run_single_command(
    cmd: &str,
    working_dir: &Path,
    timeout: Duration,
    heartbeat_interval: Duration,
    position: (usize, usize),
) -> anyhow::Result<CommandOutput> {
    run_single_command_ext(
        cmd,
        working_dir,
        &CommandLimits {
            timeout,
            no_output_timeout: None,
            heartbeat_interval,
        },
        position,
        &[],
    )
}

/// Run a single shell command with streaming output, heartbeat, and timeouts.
///
/// - Stdout and stderr are streamed line-by-line with a `[label]` prefix.
/// - A heartbeat line is emitted every `heartbeat_interval` while running.
/// - On timeout, the error includes the last 20 lines of output.
/// - With `no_output_timeout`, a step that prints nothing for that long is killed and
///   reported as HUNG, naming the tests that started and never finished.
/// - `position` is (1-based index, total) used in heartbeat and error labels.
pub(crate) fn run_single_command_ext(
    cmd: &str,
    working_dir: &Path,
    limits: &CommandLimits,
    position: (usize, usize),
    env: &[(String, String)],
) -> anyhow::Result<CommandOutput> {
    use std::process::{Command, Stdio};

    let CommandLimits {
        timeout,
        no_output_timeout,
        heartbeat_interval,
    } = *limits;
    let label = command_label(cmd);

    #[cfg(windows)]
    let mut command = {
        let mut c = Command::new("cmd");
        c.arg("/c").arg(cmd);
        c
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    };
    command
        .current_dir(working_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        command.env(k, v);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|e| anyhow::anyhow!("Failed to spawn '{}': {}", cmd, e))?;

    // Take ownership of stdout/stderr for streaming.
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    // Shared output accumulator for both streams + heartbeat.
    let output_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    // Spawn reader threads for stdout and stderr.
    let stdout_lines = Arc::clone(&output_lines);
    let stdout_label = label.clone();
    let stdout_handle = std::thread::spawn(move || {
        if let Some(stream) = stdout {
            let reader = std::io::BufReader::new(stream);
            for line in reader.lines().map_while(Result::ok) {
                println!("        [{}] {}", stdout_label, line);
                stdout_lines.lock().unwrap().push(line);
            }
        }
    });

    let stderr_lines = Arc::clone(&output_lines);
    let stderr_label = label.clone();
    let stderr_handle = std::thread::spawn(move || {
        if let Some(stream) = stderr {
            let reader = std::io::BufReader::new(stream);
            for line in reader.lines().map_while(Result::ok) {
                println!("        [{}] {}", stderr_label, line);
                stderr_lines.lock().unwrap().push(line);
            }
        }
    });

    // Poll for process exit with timeout and heartbeat.
    let start = Instant::now();
    let mut last_heartbeat = start;

    // Progress tracking for the no-output (hang) limit and the stall warning.
    let stall_threshold = Duration::from_secs(300); // 5 minutes of silence
    let mut last_output_len: usize = 0;
    let mut last_progress_at = start;
    let mut stall_warned = false;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // Process exited — wait for reader threads to finish.
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();

                // Clear the in-place spinner line before printing final status.
                if std::io::stdout().is_terminal() {
                    print!("\r{}\r", " ".repeat(80));
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }

                let elapsed = start.elapsed();
                let combined = output_lines.lock().unwrap().join("\n");

                return Ok(CommandOutput {
                    success: status.success(),
                    exit_code: status.code(),
                    combined_output: combined,
                    elapsed,
                });
            }
            Ok(None) => {
                let elapsed = start.elapsed();

                // Track output progress for hang and stall detection.
                let current_len = output_lines.lock().unwrap().len();
                if current_len > last_output_len {
                    last_output_len = current_len;
                    last_progress_at = Instant::now();
                }

                // Hung: no output for the configured time.
                if let Some(limit) = no_output_timeout {
                    if last_progress_at.elapsed() >= limit {
                        kill_command_tree(&mut child);
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();

                        let lines = output_lines.lock().unwrap().clone();
                        return Err(anyhow::anyhow!(
                            "{}",
                            hung_message(position, cmd, limit, elapsed, &lines, None)
                        ));
                    }
                }

                // Check timeout.
                if elapsed > timeout {
                    kill_command_tree(&mut child);
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();

                    let lines = output_lines.lock().unwrap().clone();
                    return Err(anyhow::anyhow!(
                        "{}",
                        timeout_message(cmd, timeout, &lines, None)
                    ));
                }

                // Stall warning: emit once when >80% of timeout elapsed with no output.
                if !stall_warned
                    && elapsed.as_secs_f64() > timeout.as_secs_f64() * 0.8
                    && last_progress_at.elapsed() >= stall_threshold
                {
                    stall_warned = true;
                    if std::io::stdout().is_terminal() {
                        print!("\r{}\r", " ".repeat(80));
                        let _ = std::io::Write::flush(&mut std::io::stdout());
                    }
                    println!(
                        "\n[warn] Verification command appears stalled (no output for {}s). \
                         Press Ctrl-C to cancel and re-run with --skip-verify.",
                        last_progress_at.elapsed().as_secs()
                    );
                }

                // Heartbeat: emit an in-place spinner line (overwrites previous) so
                // the terminal doesn't flood with repeated "still running" messages.
                if last_heartbeat.elapsed() >= heartbeat_interval {
                    let line_count = output_lines.lock().unwrap().len();
                    let position_label = format!("{}/{} {}", position.0, position.1, label);
                    // \r returns to start of line; trailing spaces wipe leftover chars.
                    // Falls back to a newline if stdout is not a TTY (e.g. CI logs).
                    if std::io::stdout().is_terminal() {
                        print!(
                            "\r        [{}] still running... {}s, {} lines    ",
                            position_label,
                            elapsed.as_secs(),
                            line_count
                        );
                        let _ = std::io::Write::flush(&mut std::io::stdout());
                    } else {
                        println!(
                            "        [{}] still running... ({}s elapsed, {} lines captured, \
                             {}s since last output)",
                            position_label,
                            elapsed.as_secs(),
                            line_count,
                            last_progress_at.elapsed().as_secs()
                        );
                    }
                    last_heartbeat = Instant::now();
                }

                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                return Err(anyhow::anyhow!("Failed to wait for '{}': {}", cmd, e));
            }
        }
    }
}

/// The last `n` lines joined with newlines, and how many there were.
fn last_lines(lines: &[String], n: usize) -> (String, usize) {
    let start = lines.len().saturating_sub(n);
    let tail = &lines[start..];
    if tail.is_empty() {
        ("(no output captured)".to_string(), 0)
    } else {
        (tail.join("\n"), tail.len())
    }
}

/// `ta verify` standalone command — run verification against a goal's staging directory.
pub fn execute(config: &GatewayConfig, goal_id: Option<&str>) -> anyhow::Result<()> {
    let goal_store = GoalRunStore::new(&config.goals_dir)?;

    // Find the goal.
    let goal = if let Some(id_prefix) = goal_id {
        // Try UUID parse first.
        if let Ok(uuid) = uuid::Uuid::parse_str(id_prefix) {
            goal_store
                .get(uuid)?
                .ok_or_else(|| anyhow::anyhow!("Goal {} not found", id_prefix))?
        } else {
            // Prefix match.
            let goals = goal_store.list()?;
            let matches: Vec<_> = goals
                .into_iter()
                .filter(|g| g.goal_run_id.to_string().starts_with(id_prefix))
                .collect();
            match matches.len() {
                0 => anyhow::bail!("No goal found matching '{}'", id_prefix),
                1 => matches.into_iter().next().unwrap(),
                n => anyhow::bail!(
                    "Ambiguous prefix '{}' matches {} goals. Use a longer prefix.",
                    id_prefix,
                    n
                ),
            }
        }
    } else {
        // Find the most recent running or pr-ready goal.
        let mut goals = goal_store.list()?;
        goals.sort_by_key(|g| Reverse(g.created_at));
        goals
            .into_iter()
            .find(|g| {
                matches!(
                    g.state,
                    ta_goal::GoalRunState::Running | ta_goal::GoalRunState::PrReady
                )
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No active goal found. Specify a goal ID, or start a goal with `ta run`."
                )
            })?
    };

    let staging_dir = &goal.workspace_path;
    if !staging_dir.exists() {
        anyhow::bail!(
            "Staging directory does not exist: {}\nThe goal's workspace may have been cleaned up.",
            staging_dir.display()
        );
    }

    // The project's workflow.toml, not the staging copy the agent can write. A file that
    // does not parse stops here: running on defaults would verify nothing.
    if let Some(why) = workflow_load_error(&config.workspace_root) {
        anyhow::bail!("{why}");
    }
    let workflow_config = load_trusted_workflow(&config.workspace_root);

    if workflow_config.verify.commands.is_empty() {
        println!("No verification commands configured.");
        println!();
        println!("Add a [verify] section to .ta/workflow.toml:");
        println!("  [verify]");
        println!("  commands = [\"cargo test --workspace\"]");
        return Ok(());
    }

    println!(
        "Verifying goal: {} ({})",
        goal.title,
        &goal.goal_run_id.to_string()[..8]
    );
    println!("  Staging: {}", staging_dir.display());

    let ctx = GateContext::for_goal(config, goal.goal_run_id, staging_dir);
    let result = run_verification_in_staging(&workflow_config.verify, &ctx);

    if result.passed {
        println!();
        println!("All verification checks passed. Ready to build draft.");
    } else {
        println!();
        let last = result.warnings.len().saturating_sub(1);
        for (i, warning) in result.warnings.iter().enumerate() {
            // A refusal ends the run, so it is always the last warning.
            if result.refused && i == last {
                println!("Not run: {}", warning.command);
                println!("  {}", warning.output);
                println!();
                continue;
            }
            println!("Failed: {}", warning.command);
            if !warning.output.is_empty() {
                // Show first 10 lines of output.
                for line in warning.output.lines().take(10) {
                    println!("  {}", line);
                }
                let line_count = warning.output.lines().count();
                if line_count > 10 {
                    println!("  ... ({} more lines)", line_count - 10);
                }
            }
            println!();
        }
        if result.refused {
            println!("The commands above were NOT run, so nothing failed and nothing passed.");
            println!("Make the change the message names, then re-run `ta verify`.");
        } else {
            println!("Fix the issues above, then re-run `ta verify`.");
            println!("Or use `ta run --follow-up` to re-enter the agent.");
        }
    }

    if result.passed {
        Ok(())
    } else {
        // Exit with error to signal failure in scripts.
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ta_submit::config::{VerifyCommand, VerifyOnFailure};
    use tempfile::TempDir;

    /// Helper to build a VerifyConfig from plain command strings (legacy style).
    fn simple_config(commands: Vec<&str>, timeout: u64) -> VerifyConfig {
        VerifyConfig {
            commands: commands
                .into_iter()
                .map(|s| VerifyCommand {
                    run: s.to_string(),
                    timeout_secs: None,
                    no_output_timeout_secs: None,
                })
                .collect(),
            on_failure: VerifyOnFailure::Block,
            timeout,
            ..Default::default()
        }
    }

    #[test]
    fn empty_commands_passes() {
        let config = VerifyConfig::default();
        let dir = TempDir::new().unwrap();
        let result = run_verification(&config, dir.path());
        assert!(result.passed);
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn passing_command() {
        let config = simple_config(vec!["true"], 30);
        let dir = TempDir::new().unwrap();
        let result = run_verification(&config, dir.path());
        assert!(result.passed);
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn failing_command() {
        let config = simple_config(vec!["false"], 30);
        let dir = TempDir::new().unwrap();
        let result = run_verification(&config, dir.path());
        assert!(!result.passed);
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].command, "false");
    }

    #[test]
    fn mixed_commands_reports_only_failures() {
        let config = simple_config(vec!["true", "false", "true"], 30);
        let dir = TempDir::new().unwrap();
        let result = run_verification(&config, dir.path());
        assert!(!result.passed);
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].command, "false");
    }

    #[test]
    fn command_output_captured() {
        let config = simple_config(vec!["echo 'hello world' && exit 1"], 30);
        let dir = TempDir::new().unwrap();
        let result = run_verification(&config, dir.path());
        assert!(!result.passed);
        assert!(result.warnings[0].output.contains("hello world"));
    }

    #[test]
    fn timeout_produces_warning() {
        let config = simple_config(vec!["sleep 10"], 1);
        let dir = TempDir::new().unwrap();
        let result = run_verification(&config, dir.path());
        assert!(!result.passed);
        assert!(result.warnings[0].output.contains("timed out"));
    }

    #[test]
    fn streaming_output_captured_and_complete() {
        // Spawn a child that produces 60 lines.
        // Windows cmd does not support bash `for`/`seq` syntax — use for /L instead.
        #[cfg(not(windows))]
        let script = r#"for i in $(seq 1 60); do echo "line $i"; done"#;
        #[cfg(windows)]
        let script = "for /L %i in (1,1,60) do @echo line %i";

        let config = simple_config(vec![script], 30);
        let dir = TempDir::new().unwrap();
        let result = run_verification(&config, dir.path());
        assert!(result.passed);

        // The command succeeded, so no warnings — check via run_single_command directly.
        let output = run_single_command(
            script,
            dir.path(),
            Duration::from_secs(30),
            Duration::from_secs(30),
            (1, 1),
        )
        .unwrap();
        assert!(output.success);
        let line_count = output.combined_output.lines().count();
        assert!(
            line_count >= 50,
            "Expected at least 50 lines, got {}",
            line_count
        );
        assert!(output.combined_output.contains("line 1"));
        assert!(output.combined_output.contains("line 60"));
    }

    #[test]
    fn per_command_timeout_respected() {
        let dir = TempDir::new().unwrap();

        // Command 1: short timeout, fast command → should pass.
        let fast = run_single_command(
            "echo fast",
            dir.path(),
            Duration::from_secs(5),
            Duration::from_secs(30),
            (1, 2),
        );
        assert!(fast.is_ok());
        assert!(fast.unwrap().success);

        // Command 2: very short timeout, slow command → should timeout.
        let slow = run_single_command(
            "sleep 10 && echo done",
            dir.path(),
            Duration::from_secs(1),
            Duration::from_secs(30),
            (2, 2),
        );
        assert!(slow.is_err());
        let err_msg = slow.unwrap_err().to_string();
        assert!(
            err_msg.contains("timed out after 1s"),
            "Error should mention timeout duration: {}",
            err_msg
        );
        assert!(
            err_msg.contains("timeout_secs"),
            "Error should suggest increasing timeout: {}",
            err_msg
        );
    }

    #[test]
    fn heartbeat_emitted_for_long_running_command() {
        // We can't easily capture println! output in a test, so we verify the
        // heartbeat logic indirectly: run a command for >2s with 1s heartbeat
        // and verify it completes correctly (the heartbeat doesn't break anything).
        // Windows cmd does not support bash loop syntax — use ping as a 1s delay.
        #[cfg(not(windows))]
        let script = "for i in 1 2 3; do echo tick$i; sleep 1; done";
        #[cfg(windows)]
        let script =
            "echo tick1 & ping -n 2 -w 1000 127.0.0.1 & echo tick2 & ping -n 2 -w 1000 127.0.0.1 & echo tick3";

        let dir = TempDir::new().unwrap();
        let output = run_single_command(
            script,
            dir.path(),
            Duration::from_secs(30),
            Duration::from_secs(1),
            (1, 1),
        )
        .unwrap();
        assert!(output.success);
        assert!(output.combined_output.contains("tick1"));
        assert!(output.combined_output.contains("tick3"));
        assert!(
            output.elapsed.as_secs() >= 2,
            "Command should have taken at least 2 seconds"
        );
    }

    #[test]
    fn timeout_error_includes_last_output_lines() {
        let dir = TempDir::new().unwrap();
        // Produce some output then block until the timeout fires.
        // Windows cmd does not support bash loop/seq syntax — use for /L + ping.
        #[cfg(not(windows))]
        let script = "for i in $(seq 1 5); do echo line$i; done; sleep 30";
        // for /L prints line1..line5 quickly, then ping blocks for ~30 s.
        #[cfg(windows)]
        let script = "for /L %i in (1,1,5) do @echo line%i & ping -n 31 -w 1000 127.0.0.1";

        let result = run_single_command(
            script,
            dir.path(),
            Duration::from_secs(2),
            Duration::from_secs(30),
            (1, 1),
        );
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        // Should contain some of the output lines.
        assert!(
            err_msg.contains("line1") || err_msg.contains("Last"),
            "Timeout error should include output context: {}",
            err_msg
        );
    }

    #[test]
    fn command_label_extracts_binary_name() {
        assert_eq!(command_label("cargo test --workspace"), "cargo");
        assert_eq!(command_label("./dev cargo test"), "dev");
        assert_eq!(command_label("/usr/bin/make all"), "make");
    }

    // ── v0.17.11.29: diagnosable verification ─────────────────────────────

    /// A fake step that behaves like a hung `cargo test`: it prints the test binary,
    /// one test that started, and one reported as slow, then blocks without output.
    fn hanging_script() -> &'static str {
        #[cfg(not(windows))]
        {
            "echo 'Running unittests src/lib.rs (target/debug/deps/fake-abc123)'; \
             echo 'test alpha::finishes ... ok'; \
             echo 'test beta::starts_and_hangs ... '; \
             echo 'test gamma::slow has been running for over 60 seconds'; \
             sleep 30"
        }
        #[cfg(windows)]
        {
            "echo Running unittests src/lib.rs (target/debug/deps/fake-abc123) & \
             echo test alpha::finishes ... ok & \
             echo test beta::starts_and_hangs ... & \
             echo test gamma::slow has been running for over 60 seconds & \
             ping -n 31 -w 1000 127.0.0.1 > nul"
        }
    }

    #[test]
    fn hung_step_is_reported_with_started_tests_and_how_to_change_the_limit() {
        let dir = TempDir::new().unwrap();
        let started = Instant::now();
        let err = run_single_command_ext(
            hanging_script(),
            dir.path(),
            &CommandLimits {
                timeout: Duration::from_secs(60),
                no_output_timeout: Some(Duration::from_secs(1)),
                heartbeat_interval: Duration::from_secs(30),
            },
            (2, 3),
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the hung step must be killed at the no-output limit, took {:?}",
            started.elapsed()
        );
        assert!(err.contains("HUNG"), "{err}");
        assert!(err.contains("2/3"), "names the step: {err}");
        assert!(err.contains("no output for 1s"), "names the limit: {err}");
        assert!(
            err.contains("beta::starts_and_hangs"),
            "last started test: {err}"
        );
        assert!(err.contains("gamma::slow"), "slow test: {err}");
        assert!(
            !err.contains("alpha::finishes\n    -"),
            "finished tests are not listed as hung: {err}"
        );
        assert!(err.contains("fake-abc123"), "which test binary: {err}");
        assert!(
            err.contains("no_output_timeout_secs"),
            "says how to change it: {err}"
        );
        assert!(err.contains(".ta/workflow.toml"), "says where: {err}");
    }

    #[test]
    fn hung_step_through_run_verification_uses_the_configured_limit() {
        let mut config = simple_config(vec![hanging_script()], 60);
        config.no_output_timeout_secs = Some(1);
        let dir = TempDir::new().unwrap();
        let started = Instant::now();
        let result = run_verification(&config, dir.path());
        assert!(!result.passed);
        assert!(started.elapsed() < Duration::from_secs(20));
        let out = &result.warnings[0].output;
        assert!(
            out.contains("HUNG") && out.contains("beta::starts_and_hangs"),
            "{out}"
        );
    }

    #[test]
    fn no_output_limit_of_zero_disables_the_hang_check() {
        #[cfg(not(windows))]
        let quiet = "sleep 2";
        #[cfg(windows)]
        let quiet = "ping -n 3 -w 1000 127.0.0.1 >nul";
        let mut config = simple_config(vec![quiet], 60);
        config.no_output_timeout_secs = Some(0);
        let dir = TempDir::new().unwrap();
        assert!(run_verification(&config, dir.path()).passed);
    }

    #[test]
    fn failing_step_names_the_failing_tests_even_when_output_is_long() {
        #[cfg(not(windows))]
        let script = "for i in $(seq 1 400); do echo \"test filler::t$i ... ok\"; done; \
                      echo 'test real::broken ... FAILED'; exit 1";
        #[cfg(windows)]
        let script = "for /L %i in (1,1,400) do @echo test filler::t%i ... ok & \
                      echo test real::broken ... FAILED & exit /b 1";
        let config = simple_config(vec![script], 60);
        let dir = TempDir::new().unwrap();
        let result = run_verification(&config, dir.path());
        assert!(!result.passed);
        let out = &result.warnings[0].output;
        assert!(out.contains("Failing tests (1)"), "{out}");
        assert!(out.contains("real::broken"), "{out}");
    }

    #[test]
    fn diagnose_output_tracks_started_finished_and_failed_tests() {
        let lines: Vec<String> = [
            "   Running unittests src/main.rs (target/debug/deps/ta-1)",
            "test a::done ... ok",
            "test b::open ... ",
            "test c::bad ... FAILED",
            "test d::slow has been running for over 60 seconds",
            "---- e::panicked stdout ----",
            "test b::open ... ok",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let d = diagnose_output(&lines);
        assert_eq!(d.failing, vec!["c::bad", "e::panicked"]);
        assert_eq!(d.unfinished, vec!["d::slow"]);
        assert_eq!(
            d.last_binary.as_deref(),
            Some("unittests src/main.rs (target/debug/deps/ta-1)")
        );
    }

    #[test]
    fn truncate_head_tail_keeps_the_tail_and_never_splits_a_char() {
        let long = format!("{}{}END", "é".repeat(3000), "x".repeat(10));
        let t = truncate_head_tail(&long);
        assert!(t.ends_with("END"));
        assert!(t.contains("bytes omitted"));
        assert_eq!(truncate_head_tail("short"), "short");
    }

    #[test]
    fn goal_cargo_env_points_at_the_staging_target_only_for_cargo_projects() {
        let dir = TempDir::new().unwrap();
        assert!(goal_cargo_env(dir.path()).is_empty());
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\n").unwrap();
        let env = goal_cargo_env(dir.path());
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].0, "CARGO_TARGET_DIR");
        assert_eq!(std::path::Path::new(&env[0].1), dir.path().join("target"));
    }

    /// Reclaim removes the staging `target/` before the draft is built. A gate that
    /// runs afterwards (a re-run of verification, or any build in staging) must
    /// rebuild it on demand instead of depending on a kept one.
    #[cfg(unix)]
    #[test]
    fn verification_in_staging_rebuilds_target_after_it_was_reclaimed() {
        let staging = TempDir::new().unwrap();
        std::fs::write(
            staging.path().join("Cargo.toml"),
            "[package]\nname = \"probe\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(staging.path().join("src")).unwrap();
        std::fs::write(staging.path().join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        let cargo = env!("CARGO");
        // This test is about reclaiming `target/`, not about confinement, and `cargo`
        // here is the toolchain running the tests: run it unconfined.
        let mut config = simple_config(vec![&format!("'{cargo}' check --offline --quiet")], 300);
        config.unsandboxed = true;
        let ctx = test_ctx(staging.path(), staging.path());

        let first = run_verification_in_staging(&config, &ctx);
        assert!(first.passed, "first gate run failed: {:?}", first.warnings);
        assert!(goal_target_dir(staging.path()).join("debug").exists());

        let freed = ta_workspace::reclaim_build_output(
            staging.path(),
            &ta_workspace::ExcludePatterns::defaults(),
        );
        assert!(freed.bytes_freed > 0);
        assert!(!goal_target_dir(staging.path()).exists());
        assert!(staging.path().join("src/lib.rs").exists());

        let second = run_verification_in_staging(&config, &ctx);
        assert!(
            second.passed,
            "gate after reclaim failed: {:?}",
            second.warnings
        );
        assert!(goal_target_dir(staging.path()).join("debug").exists());
    }

    /// `ta verify` runs the commands the operator configured in the project, and
    /// never a `workflow.toml` the agent left in its staging workspace.
    #[cfg(unix)]
    #[test]
    fn ta_verify_ignores_a_workflow_toml_written_into_staging() {
        let project = TempDir::new().unwrap();
        let staging = TempDir::new().unwrap();
        let out = TempDir::new().unwrap();
        let project_marker = out.path().join("project-gate-ran");
        let agent_marker = out.path().join("agent-gate-ran");

        std::fs::create_dir_all(project.path().join(".ta")).unwrap();
        std::fs::write(
            project.path().join(".ta/workflow.toml"),
            format!(
                "[verify]\nunsandboxed = true\ncommands = [\"touch '{}'\"]\n",
                project_marker.display()
            ),
        )
        .unwrap();
        std::fs::create_dir_all(staging.path().join(".ta")).unwrap();
        std::fs::write(
            staging.path().join(".ta/workflow.toml"),
            format!(
                "[verify]\ncommands = [\"touch '{}'\"]\n",
                agent_marker.display()
            ),
        )
        .unwrap();

        let config = GatewayConfig::for_project(project.path());
        let goal = ta_goal::GoalRun::new(
            "verify source",
            "objective",
            "test-agent",
            staging.path().to_path_buf(),
            project.path().join(".ta/goals"),
        );
        let goal_id = goal.goal_run_id.to_string();
        GoalRunStore::new(&config.goals_dir)
            .unwrap()
            .save(&goal)
            .unwrap();

        execute(&config, Some(&goal_id)).unwrap();

        assert!(
            project_marker.exists(),
            "the project's [verify] gate did not run"
        );
        assert!(
            !agent_marker.exists(),
            "a workflow.toml from staging chose a command the host ran"
        );
    }

    // ── The gate runs agent-written commands in the OS sandbox ───────────────────────

    #[cfg(unix)]
    /// A gate context for tests: the project and staging directories are given.
    fn test_ctx(project: &Path, staging: &Path) -> GateContext {
        GateContext {
            project_root: project.to_path_buf(),
            staging: staging.to_path_buf(),
            goal_id: "g1".to_string(),
            audit_log: None,
            state_dir: None,
            user_home: None,
        }
    }

    #[cfg(unix)]
    /// A fake project, goal staging copy, fake HOME with a canary credential, a
    /// directory outside everything, and an audit log.
    struct GateWorld {
        _root: TempDir,
        project: std::path::PathBuf,
        staging: std::path::PathBuf,
        home: std::path::PathBuf,
        outside: std::path::PathBuf,
        audit: std::path::PathBuf,
    }

    #[cfg(unix)]
    const CANARY: &str = "FAKE-CREDENTIAL-CANARY";

    #[cfg(unix)]
    fn gate_world() -> GateWorld {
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
        let audit = mk("audit").join("audit.jsonl");
        GateWorld {
            _root: root,
            project,
            staging,
            home,
            outside,
            audit,
        }
    }

    #[cfg(unix)]
    fn world_ctx(w: &GateWorld) -> GateContext {
        GateContext {
            project_root: w.project.clone(),
            staging: w.staging.clone(),
            goal_id: "g1".to_string(),
            audit_log: Some(w.audit.clone()),
            state_dir: None,
            user_home: Some(w.home.clone()),
        }
    }

    #[cfg(unix)]
    fn audit_text(w: &GateWorld) -> String {
        std::fs::read_to_string(&w.audit).unwrap_or_default()
    }

    #[cfg(unix)]
    /// Whether this host can run a sandboxed gate command at all. Skips (or fails when
    /// `TA_REQUIRE_SANDBOX_CONFORMANCE=1`) on a host that cannot, such as a CI container
    /// that cannot nest a sandbox.
    fn sandbox_usable(w: &GateWorld) -> bool {
        let probe = run_verification_in_staging_with(
            &simple_config(vec!["exit 0"], 60),
            &world_ctx(w),
            verify_sandbox::detect_provider(),
        );
        if probe.passed {
            return true;
        }
        assert!(
            std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() != Ok("1"),
            "no usable sandbox here ({:?}), but TA_REQUIRE_SANDBOX_CONFORMANCE=1 requires it",
            probe.warnings
        );
        eprintln!(
            "SKIP: no usable OS sandbox on this host: {:?}",
            probe.warnings
        );
        false
    }

    #[cfg(unix)]
    fn run_gate(w: &GateWorld, command: &str, unsandboxed: bool) -> VerificationResult {
        let mut config = simple_config(vec![command], 120);
        config.unsandboxed = unsandboxed;
        run_verification_in_staging_with(&config, &world_ctx(w), verify_sandbox::detect_provider())
    }

    #[cfg(unix)]
    fn all_output(r: &VerificationResult) -> String {
        r.warnings
            .iter()
            .map(|w| w.output.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Positive control: an ordinary command and a write inside staging still pass, so
    /// the denials below are the sandbox's doing and not a broken fixture.
    #[cfg(unix)]
    #[test]
    fn sandboxed_gate_still_runs_a_command_and_writes_in_staging() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        let cmd = format!("echo ok > '{}/wrote_in_staging'", w.staging.display());
        let r = run_gate(&w, &cmd, false);
        assert!(r.passed, "{:?}", r.warnings);
        assert!(!r.refused);
        assert_eq!(
            std::fs::read_to_string(w.staging.join("wrote_in_staging"))
                .unwrap()
                .trim(),
            "ok"
        );
    }

    #[cfg(unix)]
    #[test]
    fn gate_command_cannot_read_a_credential_in_the_owners_home() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        let cmd = format!("/bin/cat '{}/.ssh/id_fake'", w.home.display());
        let blocked = run_gate(&w, &cmd, false);
        assert!(!blocked.passed, "the canary was readable from the gate");
        assert!(
            !all_output(&blocked).contains(CANARY),
            "the canary reached the gate's output: {}",
            all_output(&blocked)
        );
        // Control: the same command, unconfined, reads it. Without this the test would
        // also pass if the fixture were wrong.
        let open = run_gate(&w, &cmd, true);
        assert!(open.passed, "{:?}", open.warnings);
    }

    #[cfg(unix)]
    #[test]
    fn gate_command_cannot_write_outside_staging() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        let escaped = w.outside.join("escaped");
        let cmd = format!("echo pwned > '{}'", escaped.display());
        let blocked = run_gate(&w, &cmd, false);
        assert!(!blocked.passed, "a write outside staging succeeded");
        assert!(!escaped.exists(), "the gate wrote outside staging");
        // Control: unconfined, the same write lands.
        let open = run_gate(&w, &cmd, true);
        assert!(open.passed, "{:?}", open.warnings);
        assert!(escaped.exists());
    }

    #[cfg(unix)]
    #[test]
    fn gate_command_cannot_write_into_the_project_tree() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        // `.ta/policy.yaml` of the real project: staging lives under it, but only
        // staging itself is writable.
        let target = w.project.join(".ta/policy.yaml");
        std::fs::write(&target, "original").unwrap();
        let cmd = format!("echo pwned > '{}'", target.display());
        let r = run_gate(&w, &cmd, false);
        // Seatbelt refuses the write. The Linux sandbox gives the command its own private
        // view of the project path, so the write "succeeds" there and never reaches the real
        // file: the content check below holds on every platform.
        if cfg!(target_os = "macos") {
            assert!(!r.passed);
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn gate_command_cannot_connect_to_a_loopback_listener() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cmd = format!("/usr/bin/nc -z -w 2 127.0.0.1 {port}");
        let blocked = run_gate(&w, &cmd, false);
        assert!(
            !blocked.passed,
            "the sandboxed gate reached a loopback listener"
        );
        // Control: unconfined, the same connection works.
        let open = run_gate(&w, &cmd, true);
        assert!(open.passed, "{:?}", open.warnings);
    }

    /// `required_checks` used to be run directly on the host. They now run in the same
    /// sandbox: the canary stays unreadable, and a check that is only text still works.
    #[cfg(unix)]
    #[test]
    fn required_checks_run_in_the_sandbox() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        std::fs::write(w.staging.join("hello.txt"), "hello from staging").unwrap();
        let config = simple_config(vec![], 120);
        let checks = vec![
            format!("/bin/cat {}/.ssh/id_fake", w.home.display()),
            format!("/bin/cat {}/hello.txt", w.staging.display()),
        ];
        let entries = run_required_checks_with(
            &checks,
            &config,
            &world_ctx(&w),
            verify_sandbox::detect_provider(),
        );
        assert_eq!(entries.len(), 2);
        assert_ne!(entries[0].exit_code, 0, "the canary was readable");
        assert!(
            !entries[0].stdout_tail.contains(CANARY),
            "{}",
            entries[0].stdout_tail
        );
        assert_eq!(entries[1].exit_code, 0, "{}", entries[1].stdout_tail);
        assert!(entries[1].stdout_tail.contains("hello from staging"));
    }

    /// A `required_checks` entry is a program and arguments, never shell syntax: `&&`
    /// and `;` reach the program as text, as they did when it was run directly.
    #[cfg(unix)]
    #[test]
    fn required_check_text_is_not_interpreted_by_a_shell() {
        let w = gate_world();
        let marker = w.staging.join("shell_ran");
        let checks = vec![format!(
            "/bin/echo hi && /usr/bin/touch {} ; $HOME `id`",
            marker.display()
        )];
        let mut config = simple_config(vec![], 120);
        // Unconfined so the assertion holds on a host without a usable sandbox too.
        config.unsandboxed = true;
        let entries =
            run_required_checks_with(&checks, &config, &world_ctx(&w), SandboxProvider::None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].exit_code, 0, "{}", entries[0].stdout_tail);
        assert!(!marker.exists(), "the entry was run through a shell");
        assert!(
            entries[0].stdout_tail.contains("hi && /usr/bin/touch"),
            "{}",
            entries[0].stdout_tail
        );
        assert!(entries[0].stdout_tail.contains("$HOME `id`"));
    }

    /// With no usable sandbox the gate does not run the command, says why and what to
    /// do, and records the refusal in the audit log. It never falls back to the host.
    #[cfg(unix)]
    #[test]
    fn gate_without_a_sandbox_refuses_and_runs_nothing() {
        let w = gate_world();
        let marker = w.staging.join("ran");
        let cmd = format!("touch '{}'", marker.display());
        let config = simple_config(vec![&cmd], 60);
        let r = run_verification_in_staging_with(&config, &world_ctx(&w), SandboxProvider::None);
        assert!(!r.passed);
        assert!(r.refused);
        assert!(!marker.exists(), "the command ran without a sandbox");
        assert_eq!(r.warnings.len(), 1);
        let text = &r.warnings[0].output;
        assert!(text.contains("was not run"), "{text}");
        assert!(text.contains("unsandboxed = true"), "{text}");
        assert!(text.contains(".ta/workflow.toml"), "{text}");
        assert!(text.contains("--skip-verify"), "{text}");
        let log = audit_text(&w);
        assert!(log.contains("refused"), "{log}");
        assert!(log.contains("gate://g1/verify"), "{log}");

        // The same for required_checks: recorded as failed, with the reason.
        let checks = vec![format!("/usr/bin/touch {}", marker.display())];
        let entries =
            run_required_checks_with(&checks, &config, &world_ctx(&w), SandboxProvider::None);
        assert!(!marker.exists(), "the check ran without a sandbox");
        assert_eq!(entries[0].exit_code, -1);
        assert!(entries[0].stdout_tail.starts_with("REFUSED, not run"));
        assert!(audit_text(&w).contains("gate://g1/required_check"));
    }

    /// A refusal stops the run at once: later steps are not attempted.
    #[cfg(unix)]
    #[test]
    fn a_refusal_stops_the_remaining_steps() {
        let w = gate_world();
        let config = simple_config(vec!["exit 0", "exit 0", "exit 0"], 60);
        let r = run_verification_in_staging_with(&config, &world_ctx(&w), SandboxProvider::None);
        assert!(r.refused);
        assert_eq!(r.warnings.len(), 1);
    }

    /// The owner's explicit opt-out runs the command on the host, with a warning in the
    /// audit log (and on stderr) every time.
    #[cfg(unix)]
    #[test]
    fn unsandboxed_opt_out_runs_the_command_and_is_audited() {
        let w = gate_world();
        let marker = w.outside.join("ran_unsandboxed");
        let cmd = format!("touch '{}'", marker.display());
        let mut config = simple_config(vec![&cmd], 60);
        config.unsandboxed = true;
        let r = run_verification_in_staging_with(&config, &world_ctx(&w), SandboxProvider::None);
        assert!(r.passed, "{:?}", r.warnings);
        assert!(marker.exists());
        let log = audit_text(&w);
        assert!(log.contains("unsandboxed-opt-out"), "{log}");
        assert!(log.contains("ran-unsandboxed"), "{log}");
    }

    #[cfg(unix)]
    #[test]
    fn a_bad_allow_hosts_entry_refuses_the_gate_instead_of_widening_it() {
        let w = gate_world();
        let marker = w.staging.join("ran");
        let cmd = format!("touch '{}'", marker.display());
        let mut config = simple_config(vec![&cmd], 60);
        config.allow_hosts = vec!["*".to_string()];
        let r = run_verification_in_staging_with(
            &config,
            &world_ctx(&w),
            verify_sandbox::detect_provider(),
        );
        assert!(r.refused, "{:?}", r.warnings);
        assert!(!marker.exists());
        assert!(r.warnings[0].output.contains("[verify] allow_hosts"));
        assert!(audit_text(&w).contains("refused"));
    }

    /// A `workflow.toml` that does not parse is reported, not read as "no gates".
    #[test]
    fn a_malformed_workflow_toml_is_an_error_not_an_empty_gate_list() {
        let project = TempDir::new().unwrap();
        assert!(workflow_load_error(project.path()).is_none(), "no file");
        std::fs::create_dir_all(project.path().join(".ta")).unwrap();
        let file = project.path().join(".ta/workflow.toml");
        std::fs::write(&file, "[verify]\ncommands = [\"cargo test\"]\n").unwrap();
        assert!(workflow_load_error(project.path()).is_none(), "valid file");
        std::fs::write(&file, "[verify\ncommands = ").unwrap();
        let why = workflow_load_error(project.path()).expect("must be an error");
        assert!(why.contains("workflow.toml"), "{why}");
        assert!(why.contains("--skip-verify"), "{why}");
    }

    /// A `.ta/policy.yaml` that still carries the removed `verify_allow_network: true`
    /// is read when the gate starts, and a failing sandboxed command says that a blocked
    /// network may be the reason and what to write instead. The key opens nothing.
    #[cfg(unix)]
    #[test]
    fn the_removed_network_key_is_reported_by_the_gate_and_opens_nothing() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        std::fs::write(
            w.project.join(".ta/policy.yaml"),
            "defaults:\n  auto_approve:\n    drafts:\n      conditions:\n        \
             verify_allow_network: true\n",
        )
        .unwrap();
        let r = run_gate(&w, "exit 7", false);
        assert!(!r.passed);
        let text = all_output(&r);
        assert!(text.contains("verify_allow_network"), "{text}");
        assert!(text.contains("[verify] allow_hosts"), "{text}");
        assert!(text.contains("NO network"), "{text}");
        assert!(ta_policy::document::removed_verify_keys_seen()
            .contains(&"verify_allow_network".to_string()));
    }

    /// A normal Rust project still verifies: `cargo test` runs in the sandbox, builds
    /// into the staging copy's own `target/`, and passes.
    #[cfg(target_os = "macos")]
    #[test]
    fn cargo_test_gate_passes_in_the_sandbox_for_a_plain_rust_project() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        std::fs::create_dir_all(w.staging.join("src")).unwrap();
        std::fs::write(
            w.staging.join("Cargo.toml"),
            "[package]\nname = \"gate_probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            w.staging.join("Cargo.lock"),
            "# This file is automatically @generated by Cargo.\nversion = 4\n\n[[package]]\nname = \"gate_probe\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            w.staging.join("src/lib.rs"),
            "pub fn one() -> u32 { 1 }\n#[cfg(test)]\nmod t { #[test] fn it_works() { assert_eq!(super::one(), 1); } }\n",
        )
        .unwrap();
        let r = run_gate(&w, "cargo test --quiet", false);
        assert!(r.passed && !r.refused, "{:?}", r.warnings);
        assert!(
            goal_target_dir(&w.staging).join("debug").exists(),
            "the build did not land in the staging copy's own target/"
        );
    }

    /// The same removed key in `[verify]` of workflow.toml is noticed too, and a value
    /// of `true` opens no network.
    #[cfg(unix)]
    #[test]
    fn the_removed_network_key_in_workflow_toml_is_reported_and_opens_nothing() {
        let w = gate_world();
        std::fs::write(
            w.project.join(".ta/workflow.toml"),
            "[verify]\nverify_allow_network = true\ncommands = [\"exit 0\"]\n",
        )
        .unwrap();
        let cfg = ta_submit::WorkflowConfig::load(&w.project.join(".ta/workflow.toml")).unwrap();
        assert!(
            cfg.verify.allow_hosts.is_empty(),
            "the key must not open hosts"
        );
        let r =
            run_verification_in_staging_with(&cfg.verify, &world_ctx(&w), SandboxProvider::None);
        assert!(r.refused);
        assert!(ta_policy::document::removed_verify_keys_seen()
            .contains(&"verify_allow_network".to_string()));
    }

    // ── Workflow gates (`ta run --workflow`, wave integration gates) ──────────────

    #[cfg(unix)]
    fn workflow_gate(command: &str) -> ta_workflow::WorkflowGate {
        ta_workflow::WorkflowGate::Custom {
            command: command.to_string(),
        }
    }

    #[cfg(unix)]
    fn unsandboxed_cfg() -> VerifyConfig {
        VerifyConfig {
            unsandboxed: true,
            ..VerifyConfig::default()
        }
    }

    /// Whether this host can run a sandboxed workflow gate. Skips (or fails when
    /// `TA_REQUIRE_SANDBOX_CONFORMANCE=1`) on a host that cannot.
    #[cfg(unix)]
    fn workflow_sandbox_usable(w: &GateWorld, gateway: &GatewayConfig) -> bool {
        let gates = AdHocGates::with(
            gateway,
            "g1",
            "workflow_gate",
            VerifyConfig::default(),
            verify_sandbox::detect_provider(),
        );
        if matches!(gates.run_command(&w.staging, "true"), GateRun::Done(o) if o.success) {
            return true;
        }
        assert!(
            std::env::var("TA_REQUIRE_SANDBOX_CONFORMANCE").as_deref() != Ok("1"),
            "no usable sandbox here, but TA_REQUIRE_SANDBOX_CONFORMANCE=1 requires it"
        );
        eprintln!("SKIP: no usable OS sandbox on this host");
        false
    }

    #[cfg(unix)]
    #[test]
    fn a_workflow_gate_is_confined_to_the_goals_staging_copy() {
        let w = gate_world();
        let gateway = GatewayConfig::for_project(&w.project);
        if !workflow_sandbox_usable(&w, &gateway) {
            return;
        }
        let sandboxed = AdHocGates::with(
            &gateway,
            "g1",
            "workflow_gate",
            VerifyConfig::default(),
            verify_sandbox::detect_provider(),
        );

        // Positive control: the gate can write the tree under test.
        let ok = ta_workflow::evaluate_gates(
            &[workflow_gate("touch inside.txt")],
            &w.staging,
            true,
            &sandboxed,
        );
        assert!(ok.is_ok(), "{:?}", ok.err());
        assert!(w.staging.join("inside.txt").exists());

        // A write outside the staging copy, and into the operator's real project, never
        // reaches the host. Seatbelt refuses it, so the gate fails. The Linux sandbox gives
        // the command a private view of these paths, so the write "succeeds" there and is
        // discarded: the not-written check below holds on every platform.
        let leak_outside = w.outside.join("leak");
        let leak_project = w.project.join("leak");
        for leak in [&leak_outside, &leak_project] {
            let result = ta_workflow::evaluate_gates(
                &[workflow_gate(&format!("touch '{}'", leak.display()))],
                &w.staging,
                true,
                &sandboxed,
            );
            if cfg!(target_os = "macos") {
                let failure = result.expect_err("a write outside staging must fail the gate");
                assert!(!failure.refused, "{failure}");
            }
            assert!(
                !leak.exists(),
                "{} was written from the gate",
                leak.display()
            );
        }

        // Control: the same gate run as the owner's opt-out succeeds and writes, so the
        // denial above is the sandbox, not a bad command.
        let host = AdHocGates::with(
            &gateway,
            "g1",
            "workflow_gate",
            unsandboxed_cfg(),
            verify_sandbox::detect_provider(),
        );
        let control = ta_workflow::evaluate_gates(
            &[workflow_gate(&format!(
                "touch '{}'",
                leak_outside.display()
            ))],
            &w.staging,
            true,
            &host,
        );
        assert!(control.is_ok(), "{:?}", control.err());
        assert!(leak_outside.exists());
        let audit = std::fs::read_to_string(&gateway.audit_log).unwrap_or_default();
        assert!(
            audit.contains("unsandboxed-opt-out"),
            "the opt-out must be audited: {audit}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_workflow_gate_is_refused_and_audited_when_the_sandbox_is_unavailable() {
        let w = gate_world();
        let gateway = GatewayConfig::for_project(&w.project);
        let none = AdHocGates::with(
            &gateway,
            "g1",
            "workflow_gate",
            VerifyConfig::default(),
            SandboxProvider::None,
        );
        let marker = w.staging.join("ran.txt");
        let failure = ta_workflow::evaluate_gates(
            &[
                workflow_gate(&format!("touch '{}'", marker.display())),
                workflow_gate("true"),
            ],
            &w.staging,
            true,
            &none,
        )
        .expect_err("with no sandbox the gate must not pass");
        assert!(failure.refused, "{failure}");
        assert!(!marker.exists(), "the gate ran on the host after all");
        // A refusal is for a human: an agent fix goal cannot help.
        assert_eq!(
            failure.action(ta_workflow::GateFailureMode::AutoFix, 1, 3),
            ta_workflow::GateFailureAction::EscalateToHuman
        );
        let audit = std::fs::read_to_string(&gateway.audit_log).unwrap_or_default();
        assert!(audit.contains("gate://g1/workflow_gate"), "{audit}");
        assert!(audit.contains("refused"), "{audit}");
    }

    // ── gates after approval: `ta draft apply` and `ta release-set cut` ──────────────

    #[cfg(unix)]
    fn host_git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@localhost")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@localhost")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// The world's project as a git repository with two commits.
    #[cfg(unix)]
    fn git_project(w: &GateWorld) {
        host_git(&w.project, &["init", "-q"]);
        std::fs::write(w.project.join(".gitignore"), ".ta/\n").unwrap();
        std::fs::write(w.project.join("tracked.txt"), "first\n").unwrap();
        host_git(&w.project, &["add", "-A"]);
        host_git(&w.project, &["commit", "-q", "-m", "one"]);
        std::fs::write(w.project.join("tracked.txt"), "committed\n").unwrap();
        host_git(&w.project, &["commit", "-q", "-am", "two"]);
    }

    #[cfg(unix)]
    fn approved<'a>(
        gateway: &'a GatewayConfig,
        w: &'a GateWorld,
        source: CopySource,
    ) -> PostApprovalGate<'a> {
        PostApprovalGate {
            gateway,
            project_root: &w.project,
            goal_id: "g-apply".to_string(),
            what: APPLY_GATE,
            source,
        }
    }

    #[cfg(unix)]
    fn copies_left(gateway: &GatewayConfig) -> Vec<String> {
        std::fs::read_dir(&gateway.staging_dir)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with(".gate-copy-"))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The post-approval gate runs on a copy of the merged tree, with its own git state,
    /// and the copy is gone afterwards; the real tree is never written. The opt-out runs
    /// in the real tree, as the gate always did before.
    #[cfg(unix)]
    #[test]
    fn post_approval_gate_runs_in_a_copy_with_git_state_and_leaves_the_real_tree_alone() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        git_project(&w);
        // The merged result: an edit and a new file, not committed yet.
        std::fs::write(w.project.join("tracked.txt"), "merged\n").unwrap();
        std::fs::write(w.project.join("added.txt"), "new\n").unwrap();
        let gateway = GatewayConfig::for_project(&w.project);

        // It sees the merged files, a clean one-commit git repository of them, and can
        // write beside them.
        let cmd = "touch made_by_gate && grep -q merged tracked.txt && test -f added.txt \
                   && git diff --exit-code >/dev/null && test \"$(git rev-list --count HEAD)\" = 1";
        let r = run_verification_post_approval_with(
            &simple_config(vec![cmd], 120),
            &approved(&gateway, &w, CopySource::WorkingTree),
            verify_sandbox::detect_provider(),
        );
        assert!(r.passed, "{:?}", r.warnings);
        assert!(
            !w.project.join("made_by_gate").exists(),
            "the gate wrote into the real project"
        );
        assert_eq!(
            host_git(&w.project, &["rev-list", "--count", "HEAD"]),
            "2",
            "the real repository's history is not the copy's"
        );
        assert!(copies_left(&gateway).is_empty(), "the copy was not deleted");
        let audit = std::fs::read_to_string(&gateway.audit_log).unwrap_or_default();
        assert!(!audit.contains("unsandboxed"), "{audit}");

        // Control: with the owner's opt-out the same command writes into the real tree.
        let mut open = simple_config(vec!["touch made_by_gate"], 120);
        open.unsandboxed = true;
        let r = run_verification_post_approval_with(
            &open,
            &approved(&gateway, &w, CopySource::WorkingTree),
            verify_sandbox::detect_provider(),
        );
        assert!(r.passed, "{:?}", r.warnings);
        assert!(w.project.join("made_by_gate").exists());
        let audit = std::fs::read_to_string(&gateway.audit_log).unwrap_or_default();
        assert!(audit.contains("unsandboxed-opt-out"), "{audit}");
        assert!(audit.contains("gate://g-apply/apply_verify"), "{audit}");
    }

    /// A gate that tries to write outside its copy (outside the project, into the real
    /// project, into the real `.git/hooks`) is stopped: nothing lands there.
    #[cfg(unix)]
    #[test]
    fn post_approval_gate_cannot_write_outside_its_copy() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        git_project(&w);
        let gateway = GatewayConfig::for_project(&w.project);
        let hook = w.project.join(".git/hooks/post-commit");
        let targets = [w.outside.join("leak"), w.project.join("leak"), hook.clone()];
        for target in &targets {
            let cmd = format!("echo pwned > '{}'", target.display());
            let r = run_verification_post_approval_with(
                &simple_config(vec![&cmd], 120),
                &approved(&gateway, &w, CopySource::WorkingTree),
                verify_sandbox::detect_provider(),
            );
            // Seatbelt refuses the write, so the gate fails. Linux gives the command a
            // private view of these paths, so it "succeeds" there and is discarded: the
            // not-written check below holds on every platform.
            if cfg!(target_os = "macos") {
                assert!(!r.passed, "a write to {} succeeded", target.display());
                assert!(!r.refused, "{:?}", r.warnings);
            }
            assert!(!target.exists(), "the gate wrote {}", target.display());
        }
        assert!(copies_left(&gateway).is_empty());

        // Control: unconfined (the owner's opt-out), the same write lands.
        let cmd = format!("echo pwned > '{}'", targets[0].display());
        let mut open = simple_config(vec![&cmd], 120);
        open.unsandboxed = true;
        let r = run_verification_post_approval_with(
            &open,
            &approved(&gateway, &w, CopySource::WorkingTree),
            verify_sandbox::detect_provider(),
        );
        assert!(r.passed, "{:?}", r.warnings);
        assert!(targets[0].exists());
    }

    /// With no usable sandbox the gate is refused, audited, and nothing runs in its place.
    #[cfg(unix)]
    #[test]
    fn post_approval_gate_without_a_sandbox_is_refused_and_runs_nothing() {
        let w = gate_world();
        git_project(&w);
        let gateway = GatewayConfig::for_project(&w.project);
        let cmd = format!(
            "touch '{}' && touch ran_here",
            w.outside.join("ran").display()
        );
        let r = run_verification_post_approval_with(
            &simple_config(vec![&cmd], 60),
            &approved(&gateway, &w, CopySource::WorkingTree),
            SandboxProvider::None,
        );
        assert!(!r.passed);
        assert!(r.refused);
        assert!(
            !w.outside.join("ran").exists(),
            "the gate ran without a sandbox"
        );
        assert!(!w.project.join("ran_here").exists());
        let text = &r.warnings.last().unwrap().output;
        assert!(text.contains("was not run"), "{text}");
        assert!(text.contains("unsandboxed = true"), "{text}");
        assert!(text.contains("--skip-verify"), "{text}");
        let audit = std::fs::read_to_string(&gateway.audit_log).unwrap_or_default();
        assert!(audit.contains("gate://g-apply/apply_verify"), "{audit}");
        assert!(audit.contains("refused"), "{audit}");
        assert!(copies_left(&gateway).is_empty());
    }

    /// A copy that cannot be made refuses the gate too (it must not fall back to the
    /// real tree), and says what to do.
    #[cfg(unix)]
    #[test]
    fn post_approval_gate_refuses_when_the_copy_cannot_be_made() {
        let w = gate_world();
        git_project(&w);
        let mut gateway = GatewayConfig::for_project(&w.project);
        let blocker = w.outside.join("not_a_dir");
        std::fs::write(&blocker, "file").unwrap();
        gateway.staging_dir = blocker.join("staging");
        let cmd = format!("touch '{}'", w.project.join("ran_here").display());
        let r = run_verification_post_approval_with(
            &simple_config(vec![&cmd], 60),
            &approved(&gateway, &w, CopySource::WorkingTree),
            verify_sandbox::detect_provider(),
        );
        assert!(r.refused, "{:?}", r.warnings);
        assert!(
            !w.project.join("ran_here").exists(),
            "the gate ran in the real tree"
        );
        let text = &r.warnings.last().unwrap().output;
        assert!(text.contains("could not be made"), "{text}");
        assert!(text.contains("unsandboxed = true"), "{text}");
        let audit = std::fs::read_to_string(&gateway.audit_log).unwrap_or_default();
        assert!(audit.contains("gate://g-apply/apply_verify"), "{audit}");
    }

    /// The release gate checks what is committed on the release branch, not the local
    /// edits and stray files of the working tree.
    #[cfg(unix)]
    #[test]
    fn post_approval_gate_on_head_sees_only_committed_files() {
        let w = gate_world();
        if !sandbox_usable(&w) {
            return;
        }
        git_project(&w);
        std::fs::write(w.project.join("tracked.txt"), "local edit\n").unwrap();
        std::fs::write(w.project.join("stray.txt"), "untracked\n").unwrap();
        let gateway = GatewayConfig::for_project(&w.project);
        let r = run_verification_post_approval_with(
            &simple_config(
                vec!["grep -q committed tracked.txt && ! test -e stray.txt"],
                120,
            ),
            &approved(&gateway, &w, CopySource::Head),
            verify_sandbox::detect_provider(),
        );
        assert!(r.passed, "{:?}", r.warnings);
    }
}
