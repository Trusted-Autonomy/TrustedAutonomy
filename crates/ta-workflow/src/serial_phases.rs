// serial_phases.rs — Serial phase chains workflow (v0.13.7).
//
// Implements the `serial-phases` built-in workflow:
//   - Runs each phase as a follow-up goal in the same staging directory.
//   - Evaluates configurable gates (build, test, clippy, custom) after each phase.
//   - Pauses with actionable error on gate failure, allowing the user to fix and resume.
//   - Persists workflow state to `.ta/serial-workflow-<id>.json` for resume support.
//
// Usage (via `ta run --workflow serial-phases --phases v0.13.7.1,v0.13.7.2`):
//   Phase 1 runs → gates evaluated → Phase 2 as follow-up → gates → final summary.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// ── Gate types ──────────────────────────────────────────────────────────────

/// A gate command evaluated after each phase step.
///
/// Gates are run in the staging directory. All must pass (exit 0) before the
/// next phase begins. On failure the workflow pauses, the step is marked
/// `GateFailed`, and the user is told how to resume.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum WorkflowGate {
    /// Run `cargo build --workspace` in the staging directory.
    Build,
    /// Run `cargo test --workspace` in the staging directory.
    Test,
    /// Run `cargo clippy --workspace --all-targets -- -D warnings`.
    Clippy,
    /// Arbitrary shell command run in the staging directory.
    Custom { command: String },
}

impl WorkflowGate {
    /// Shell command string for this gate.
    pub fn command_str(&self) -> String {
        match self {
            WorkflowGate::Build => "cargo build --workspace".to_string(),
            WorkflowGate::Test => "cargo test --workspace".to_string(),
            WorkflowGate::Clippy => {
                "cargo clippy --workspace --all-targets -- -D warnings".to_string()
            }
            WorkflowGate::Custom { command } => command.clone(),
        }
    }

    /// Short descriptive name for display.
    pub fn name(&self) -> &str {
        match self {
            WorkflowGate::Build => "build",
            WorkflowGate::Test => "test",
            WorkflowGate::Clippy => "clippy",
            WorkflowGate::Custom { .. } => "custom",
        }
    }

    /// Parse a gate from a string identifier.
    ///
    /// Accepts: "build", "test", "clippy", or any other string as a custom command.
    pub fn parse(s: &str) -> Self {
        match s {
            "build" => WorkflowGate::Build,
            "test" => WorkflowGate::Test,
            "clippy" => WorkflowGate::Clippy,
            cmd => WorkflowGate::Custom {
                command: cmd.to_string(),
            },
        }
    }
}

// ── Gate-failure handling mode (v0.17.0.12.31) ─────────────────────────────

/// How the workflow reacts to a gate failure.
///
/// `PauseAndTellHuman` is the long-standing default (and the only behavior
/// before v0.17.0.12.31): mark the step `GateFailed`, print resume
/// instructions, and stop. `AutoFix` is additive and opt-in
/// (`--on-gate-failure=auto-fix`) — it launches a follow-up goal whose
/// objective is the gate's own failure output, up to `retry_cap` times per
/// step, before falling back to `PauseAndTellHuman`'s escalation. A second
/// consecutive failure always escalates to a human — this never becomes an
/// infinite fix-loop on a genuinely unfixable failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GateFailureMode {
    #[default]
    PauseAndTellHuman,
    AutoFix,
}

impl GateFailureMode {
    /// Parse from the `--on-gate-failure` CLI flag value.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "pause" | "pause-and-tell-human" => Ok(GateFailureMode::PauseAndTellHuman),
            "auto-fix" => Ok(GateFailureMode::AutoFix),
            other => Err(format!(
                "unknown --on-gate-failure mode '{other}'. Valid values: pause, auto-fix"
            )),
        }
    }
}

/// What to do about one specific gate failure, decided by [`decide_gate_failure_action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateFailureAction {
    /// Launch a follow-up goal whose objective is the gate failure output,
    /// then re-evaluate gates.
    LaunchFollowUpFix,
    /// Mark the step failed and stop, with resume instructions for a human.
    EscalateToHuman,
}

/// Pure decision function for what to do about a gate failure — kept free of
/// subprocess/goal-store dependencies so it's unit-testable without either
/// (mirrors `evaluate_gates`, which runs commands only through an injected `GateRunner`).
///
/// `attempt` is 1-based: the attempt number about to be spent on this
/// failure (i.e. `existing_fix_attempts_for_this_step + 1`).
pub fn decide_gate_failure_action(
    mode: GateFailureMode,
    attempt: u32,
    retry_cap: u32,
) -> GateFailureAction {
    match mode {
        GateFailureMode::PauseAndTellHuman => GateFailureAction::EscalateToHuman,
        GateFailureMode::AutoFix => {
            if attempt <= retry_cap {
                GateFailureAction::LaunchFollowUpFix
            } else {
                GateFailureAction::EscalateToHuman
            }
        }
    }
}

// ── Step state ──────────────────────────────────────────────────────────────

/// Execution state of a single phase step.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StepState {
    /// Not yet started.
    Pending,
    /// Agent is running for this phase.
    Running { goal_id: String },
    /// Agent completed and all gates passed.
    Passed { goal_id: String },
    /// Agent completed but a gate failed.
    GateFailed {
        goal_id: String,
        failed_gate: String,
        error: String,
    },
    /// Agent itself returned a non-zero exit code.
    AgentFailed { error: String },
}

impl StepState {
    /// Returns the goal_id if this step has one.
    pub fn goal_id(&self) -> Option<&str> {
        match self {
            StepState::Running { goal_id }
            | StepState::Passed { goal_id }
            | StepState::GateFailed { goal_id, .. } => Some(goal_id.as_str()),
            _ => None,
        }
    }

    /// Returns true if this step completed successfully.
    pub fn is_passed(&self) -> bool {
        matches!(self, StepState::Passed { .. })
    }

    /// Returns true if this step failed in any way.
    pub fn is_failed(&self) -> bool {
        matches!(
            self,
            StepState::GateFailed { .. } | StepState::AgentFailed { .. }
        )
    }
}

// ── Workflow state ──────────────────────────────────────────────────────────

/// Persisted state for a serial-phases workflow run.
///
/// Stored in `.ta/serial-workflow-<id>.json`. Used to resume after gate failures.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerialPhasesState {
    /// Unique identifier for this workflow run.
    pub workflow_id: String,
    /// Ordered list of phase IDs to execute.
    pub phases: Vec<String>,
    /// Per-step execution states (parallel to `phases`).
    pub steps: Vec<StepState>,
    /// Index of the current step (0-based).
    pub current_step: usize,
    /// Staging directory path (set after the first phase creates it).
    pub staging_path: Option<PathBuf>,
    /// Goal ID of the most recently completed step (used as follow-up for next step).
    pub last_goal_id: Option<String>,
    /// Gate names that were configured for this workflow run.
    pub gates: Vec<String>,
    /// Per-step count of auto-fix follow-up goals launched so far (parallel
    /// to `phases`/`steps`). `#[serde(default)]` so state files saved before
    /// v0.17.0.12.31 still load correctly. Only meaningful with
    /// `GateFailureMode::AutoFix`.
    #[serde(default)]
    pub gate_fix_attempts: Vec<u32>,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl SerialPhasesState {
    /// Create a new workflow state for the given phases.
    pub fn new(workflow_id: &str, phases: Vec<String>, gates: Vec<String>) -> Self {
        let n = phases.len();
        Self {
            workflow_id: workflow_id.to_string(),
            phases,
            steps: vec![StepState::Pending; n],
            current_step: 0,
            staging_path: None,
            last_goal_id: None,
            gates,
            gate_fix_attempts: vec![0; n],
            started_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    /// Persist workflow state to disk.
    pub fn save(&mut self, dir: &Path) -> std::io::Result<()> {
        self.updated_at = Utc::now();
        let path = dir.join(format!("serial-workflow-{}.json", self.workflow_id));
        let json =
            serde_json::to_string_pretty(self).map_err(|e| std::io::Error::other(e.to_string()))?;
        std::fs::write(&path, json)?;
        Ok(())
    }

    /// Load a saved workflow state from disk.
    pub fn load(dir: &Path, workflow_id: &str) -> Option<Self> {
        let path = dir.join(format!("serial-workflow-{}.json", workflow_id));
        let content = std::fs::read_to_string(&path).ok()?;
        serde_json::from_str(&content).ok()
    }

    /// Find the latest serial-workflow state file, if any.
    pub fn load_latest(dir: &Path) -> Option<Self> {
        let entries = std::fs::read_dir(dir).ok()?;
        let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let name = p.file_name()?.to_str()?.to_string();
                if name.starts_with("serial-workflow-") && name.ends_with(".json") {
                    let mtime = p.metadata().ok()?.modified().ok()?;
                    Some((mtime, p))
                } else {
                    None
                }
            })
            .collect();
        candidates.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        let (_, path) = candidates.first()?;
        let content = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&content).ok()
    }

    /// Returns the number of phases that have been passed.
    pub fn passed_count(&self) -> usize {
        self.steps.iter().filter(|s| s.is_passed()).count()
    }

    /// Returns the first failed step index, if any.
    pub fn failed_step(&self) -> Option<usize> {
        self.steps.iter().position(|s| s.is_failed())
    }

    /// Returns the next step to run (first Pending after all Passed steps).
    pub fn next_pending_step(&self) -> Option<usize> {
        self.steps
            .iter()
            .position(|s| matches!(s, StepState::Pending))
    }
}

// ── Gate evaluation ─────────────────────────────────────────────────────────

/// Result of evaluating a single gate command.
#[derive(Debug)]
pub struct GateResult {
    pub gate: WorkflowGate,
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub elapsed_secs: f64,
}

/// Why a gate command was not run to a verdict.
#[derive(Debug)]
pub enum GateError {
    /// The runner declined to run the command and ran nothing in its place (for
    /// example the OS sandbox is unavailable). The text says why and what to do.
    /// Retrying, or asking an agent to fix the code, cannot help.
    Refused(String),
    /// The command could not be started.
    Spawn(std::io::Error),
}

impl std::fmt::Display for GateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GateError::Refused(why) => write!(f, "{why}"),
            GateError::Spawn(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for GateError {}

/// Runs one gate command for [`evaluate_gates`].
///
/// The commands are things like `cargo test` in a directory an agent has just
/// written, so running them is the caller's decision: this crate has no way to run
/// a gate itself. The CLI passes a runner that confines the command in the OS
/// sandbox, audits refusals and honours the owner's opt-out.
pub trait GateRunner {
    /// Run `gate` with `staging_dir` as its working directory. `Ok` with
    /// `passed = false` means the command ran and failed; `Err` means it did not
    /// run to a verdict.
    fn run(&self, gate: &WorkflowGate, staging_dir: &Path) -> Result<GateResult, GateError>;
}

/// Evaluate all gates in sequence through `runner`. Returns Ok(()) if all pass, Err
/// with detail on first failure. A gate the runner refuses to run is a failure
/// (`GateFailure::refused`), never a pass.
pub fn evaluate_gates(
    gates: &[WorkflowGate],
    staging_dir: &Path,
    quiet: bool,
    runner: &dyn GateRunner,
) -> Result<(), GateFailure> {
    for gate in gates {
        if !quiet {
            print!("  Gate [{}]: {} ... ", gate.name(), gate.command_str());
        }
        match runner.run(gate, staging_dir) {
            Ok(result) => {
                if result.passed {
                    if !quiet {
                        println!("PASS ({:.1}s)", result.elapsed_secs);
                    }
                } else {
                    if !quiet {
                        println!(
                            "FAIL (exit {}, {:.1}s)",
                            result.exit_code.unwrap_or(-1),
                            result.elapsed_secs
                        );
                        // Print last 2000 chars of output.
                        let out = if result.output.len() > 2000 {
                            format!("...{}", tail_on_char_boundary(&result.output, 2000))
                        } else {
                            result.output.clone()
                        };
                        if !out.trim().is_empty() {
                            println!("{}", out);
                        }
                    }
                    return Err(GateFailure {
                        gate_name: gate.name().to_string(),
                        command: gate.command_str(),
                        exit_code: result.exit_code,
                        output: result.output,
                        refused: false,
                    });
                }
            }
            Err(e) => {
                if !quiet {
                    match &e {
                        GateError::Refused(why) => println!("REFUSED: {why}"),
                        GateError::Spawn(e) => println!("ERROR: {e}"),
                    }
                }
                return Err(GateFailure {
                    gate_name: gate.name().to_string(),
                    command: gate.command_str(),
                    exit_code: None,
                    output: e.to_string(),
                    refused: matches!(e, GateError::Refused(_)),
                });
            }
        }
    }
    Ok(())
}

/// The last `max` bytes of `s`, moved forward to a character boundary.
fn tail_on_char_boundary(s: &str, max: usize) -> &str {
    let mut start = s.len().saturating_sub(max);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// Details about a gate failure.
#[derive(Debug)]
pub struct GateFailure {
    pub gate_name: String,
    pub command: String,
    pub exit_code: Option<i32>,
    pub output: String,
    /// The gate did not run (see [`GateError::Refused`]); `output` says why.
    pub refused: bool,
}

impl GateFailure {
    /// What to do about this failure. A refusal is always escalated: the code is not
    /// at fault, so a follow-up agent goal cannot fix it, and retrying changes nothing.
    /// Anything else follows [`decide_gate_failure_action`].
    pub fn action(&self, mode: GateFailureMode, attempt: u32, retry_cap: u32) -> GateFailureAction {
        if self.refused {
            return GateFailureAction::EscalateToHuman;
        }
        decide_gate_failure_action(mode, attempt, retry_cap)
    }
}

impl std::fmt::Display for GateFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.refused {
            return write!(
                f,
                "gate '{}' ({}) was refused and not run: {}",
                self.gate_name, self.command, self.output
            );
        }
        write!(
            f,
            "gate '{}' ({}) failed with exit code {:?}",
            self.gate_name, self.command, self.exit_code
        )
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn workflow_gate_command_strings() {
        assert_eq!(WorkflowGate::Build.command_str(), "cargo build --workspace");
        assert_eq!(WorkflowGate::Test.command_str(), "cargo test --workspace");
        assert!(WorkflowGate::Clippy.command_str().contains("clippy"));
        let custom = WorkflowGate::Custom {
            command: "make check".to_string(),
        };
        assert_eq!(custom.command_str(), "make check");
    }

    #[test]
    fn workflow_gate_parse() {
        assert_eq!(WorkflowGate::parse("build"), WorkflowGate::Build);
        assert_eq!(WorkflowGate::parse("test"), WorkflowGate::Test);
        assert_eq!(WorkflowGate::parse("clippy"), WorkflowGate::Clippy);
        assert_eq!(
            WorkflowGate::parse("make check"),
            WorkflowGate::Custom {
                command: "make check".to_string()
            }
        );
    }

    #[test]
    fn workflow_gate_names() {
        assert_eq!(WorkflowGate::Build.name(), "build");
        assert_eq!(WorkflowGate::Test.name(), "test");
        assert_eq!(WorkflowGate::Clippy.name(), "clippy");
        assert_eq!(
            WorkflowGate::Custom {
                command: "x".to_string()
            }
            .name(),
            "custom"
        );
    }

    #[test]
    fn step_state_is_passed_and_failed() {
        let passed = StepState::Passed {
            goal_id: "abc".to_string(),
        };
        assert!(passed.is_passed());
        assert!(!passed.is_failed());

        let failed = StepState::GateFailed {
            goal_id: "abc".to_string(),
            failed_gate: "build".to_string(),
            error: "fail".to_string(),
        };
        assert!(!failed.is_passed());
        assert!(failed.is_failed());

        let agent_fail = StepState::AgentFailed {
            error: "exit 1".to_string(),
        };
        assert!(agent_fail.is_failed());
    }

    #[test]
    fn step_state_goal_id() {
        let s = StepState::Passed {
            goal_id: "gid-1".to_string(),
        };
        assert_eq!(s.goal_id(), Some("gid-1"));
        assert_eq!(StepState::Pending.goal_id(), None);
    }

    #[test]
    fn serial_phases_state_save_and_load() {
        let dir = tempdir().unwrap();
        let mut state = SerialPhasesState::new(
            "wf-1",
            vec!["v0.13.7.1".to_string(), "v0.13.7.2".to_string()],
            vec!["build".to_string(), "test".to_string()],
        );
        state.steps[0] = StepState::Passed {
            goal_id: "goal-abc".to_string(),
        };
        state.last_goal_id = Some("goal-abc".to_string());
        state.current_step = 1;

        state.save(dir.path()).unwrap();

        let loaded = SerialPhasesState::load(dir.path(), "wf-1").unwrap();
        assert_eq!(loaded.workflow_id, "wf-1");
        assert_eq!(loaded.phases.len(), 2);
        assert_eq!(loaded.current_step, 1);
        assert!(loaded.steps[0].is_passed());
        assert_eq!(loaded.last_goal_id.as_deref(), Some("goal-abc"));
    }

    #[test]
    fn serial_phases_state_load_latest() {
        let dir = tempdir().unwrap();

        let mut s1 = SerialPhasesState::new("wf-1", vec!["p1".to_string()], vec![]);
        s1.save(dir.path()).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(10));

        let mut s2 = SerialPhasesState::new("wf-2", vec!["p2".to_string()], vec![]);
        s2.save(dir.path()).unwrap();

        let latest = SerialPhasesState::load_latest(dir.path()).unwrap();
        assert_eq!(latest.workflow_id, "wf-2");
    }

    #[test]
    fn serial_phases_state_passed_count_and_failed_step() {
        let mut state = SerialPhasesState::new(
            "wf-3",
            vec!["p1".to_string(), "p2".to_string(), "p3".to_string()],
            vec![],
        );
        state.steps[0] = StepState::Passed {
            goal_id: "g1".to_string(),
        };
        state.steps[1] = StepState::GateFailed {
            goal_id: "g2".to_string(),
            failed_gate: "build".to_string(),
            error: "fail".to_string(),
        };

        assert_eq!(state.passed_count(), 1);
        assert_eq!(state.failed_step(), Some(1));
        assert_eq!(state.next_pending_step(), Some(2));
    }

    /// A runner that answers from a script and records what it was asked to run, so the
    /// tests need no host process.
    struct Scripted {
        answers: std::cell::RefCell<Vec<Result<GateResult, GateError>>>,
        asked: std::cell::RefCell<Vec<String>>,
    }

    impl Scripted {
        fn new(answers: Vec<Result<GateResult, GateError>>) -> Self {
            Self {
                answers: std::cell::RefCell::new(answers),
                asked: Default::default(),
            }
        }
    }

    impl GateRunner for Scripted {
        fn run(&self, gate: &WorkflowGate, _staging: &Path) -> Result<GateResult, GateError> {
            self.asked.borrow_mut().push(gate.command_str());
            self.answers.borrow_mut().remove(0)
        }
    }

    fn answer(gate: &WorkflowGate, passed: bool) -> Result<GateResult, GateError> {
        Ok(GateResult {
            gate: gate.clone(),
            passed,
            exit_code: Some(if passed { 0 } else { 1 }),
            output: String::new(),
            elapsed_secs: 0.0,
        })
    }

    fn custom(command: &str) -> WorkflowGate {
        WorkflowGate::Custom {
            command: command.to_string(),
        }
    }

    #[test]
    fn evaluate_gates_all_pass() {
        let dir = tempdir().unwrap();
        let gates = vec![custom("one"), custom("two")];
        let runner = Scripted::new(vec![answer(&gates[0], true), answer(&gates[1], true)]);
        assert!(evaluate_gates(&gates, dir.path(), true, &runner).is_ok());
        assert_eq!(*runner.asked.borrow(), ["one", "two"]);
    }

    #[test]
    fn evaluate_gates_first_failure_stops() {
        let dir = tempdir().unwrap();
        let gates = vec![custom("one"), custom("two")];
        let runner = Scripted::new(vec![answer(&gates[0], false)]);
        let failure = evaluate_gates(&gates, dir.path(), true, &runner).unwrap_err();
        assert_eq!(failure.gate_name, "custom");
        assert!(!failure.refused);
        assert_eq!(*runner.asked.borrow(), ["one"], "gate two must not run");
    }

    #[test]
    fn a_refused_gate_fails_the_run_and_is_never_fixed_by_an_agent() {
        let dir = tempdir().unwrap();
        let gates = vec![custom("one"), custom("two")];
        let runner = Scripted::new(vec![Err(GateError::Refused("no sandbox here".into()))]);
        let failure = evaluate_gates(&gates, dir.path(), true, &runner).unwrap_err();
        assert!(failure.refused);
        assert!(failure.output.contains("no sandbox here"));
        assert_eq!(*runner.asked.borrow(), ["one"], "gate two must not run");
        // Even in auto-fix mode with attempts left, an agent cannot fix a refusal.
        assert_eq!(
            failure.action(GateFailureMode::AutoFix, 1, 5),
            GateFailureAction::EscalateToHuman
        );
        // A failing gate is still fixable.
        let failed = GateFailure {
            refused: false,
            ..failure
        };
        assert_eq!(
            failed.action(GateFailureMode::AutoFix, 1, 5),
            GateFailureAction::LaunchFollowUpFix
        );
    }

    #[test]
    fn a_gate_that_could_not_start_is_a_failure_not_a_pass() {
        let dir = tempdir().unwrap();
        let gates = vec![custom("one")];
        let runner = Scripted::new(vec![Err(GateError::Spawn(std::io::Error::other("boom")))]);
        let failure = evaluate_gates(&gates, dir.path(), true, &runner).unwrap_err();
        assert!(!failure.refused);
        assert!(failure.output.contains("boom"));
    }

    #[test]
    fn long_multibyte_output_is_tailed_without_panicking() {
        let dir = tempdir().unwrap();
        let gates = vec![custom("one")];
        let mut failing = answer(&gates[0], false).unwrap();
        failing.output = "é".repeat(3000);
        let runner = Scripted::new(vec![Ok(failing)]);
        // Not quiet, so the tail is cut and printed: byte 2000 from the end is inside an `é`.
        assert!(evaluate_gates(&gates, dir.path(), false, &runner).is_err());
    }

    #[test]
    fn gate_failure_mode_parse() {
        assert_eq!(
            GateFailureMode::parse("pause").unwrap(),
            GateFailureMode::PauseAndTellHuman
        );
        assert_eq!(
            GateFailureMode::parse("auto-fix").unwrap(),
            GateFailureMode::AutoFix
        );
        assert!(GateFailureMode::parse("nonsense").is_err());
    }

    #[test]
    fn gate_failure_mode_default_is_pause() {
        assert_eq!(
            GateFailureMode::default(),
            GateFailureMode::PauseAndTellHuman
        );
    }

    #[test]
    fn decide_gate_failure_action_pause_mode_always_escalates() {
        // Today's long-standing default behavior must be unchanged.
        assert_eq!(
            decide_gate_failure_action(GateFailureMode::PauseAndTellHuman, 1, 1),
            GateFailureAction::EscalateToHuman
        );
        assert_eq!(
            decide_gate_failure_action(GateFailureMode::PauseAndTellHuman, 1, 5),
            GateFailureAction::EscalateToHuman
        );
    }

    #[test]
    fn decide_gate_failure_action_auto_fix_launches_within_cap() {
        assert_eq!(
            decide_gate_failure_action(GateFailureMode::AutoFix, 1, 1),
            GateFailureAction::LaunchFollowUpFix
        );
    }

    #[test]
    fn decide_gate_failure_action_auto_fix_escalates_after_cap_exhausted() {
        // A second consecutive failure (attempt 2) with the default cap (1)
        // must always escalate, never retry silently forever.
        assert_eq!(
            decide_gate_failure_action(GateFailureMode::AutoFix, 2, 1),
            GateFailureAction::EscalateToHuman
        );
    }

    #[test]
    fn decide_gate_failure_action_auto_fix_respects_higher_cap() {
        assert_eq!(
            decide_gate_failure_action(GateFailureMode::AutoFix, 2, 3),
            GateFailureAction::LaunchFollowUpFix
        );
        assert_eq!(
            decide_gate_failure_action(GateFailureMode::AutoFix, 4, 3),
            GateFailureAction::EscalateToHuman
        );
    }

    #[test]
    fn serial_phases_state_new_initializes_gate_fix_attempts() {
        let state =
            SerialPhasesState::new("wf-4", vec!["p1".to_string(), "p2".to_string()], vec![]);
        assert_eq!(state.gate_fix_attempts, vec![0, 0]);
    }

    #[test]
    fn serial_phases_state_load_defaults_gate_fix_attempts_for_old_files() {
        // Simulate a state file saved before v0.17.0.12.31 (no
        // gate_fix_attempts field) still loading correctly.
        let dir = tempdir().unwrap();
        let json = r#"{
            "workflow_id": "wf-old",
            "phases": ["p1"],
            "steps": [{"status": "pending"}],
            "current_step": 0,
            "staging_path": null,
            "last_goal_id": null,
            "gates": [],
            "started_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z"
        }"#;
        std::fs::write(dir.path().join("serial-workflow-wf-old.json"), json).unwrap();
        let loaded = SerialPhasesState::load(dir.path(), "wf-old").unwrap();
        assert_eq!(loaded.gate_fix_attempts, Vec::<u32>::new());
    }
}
