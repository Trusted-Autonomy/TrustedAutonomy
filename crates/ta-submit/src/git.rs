//! Git adapter for branch-based workflows with GitHub/GitLab PR creation

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use ta_changeset::DraftPackage;
use ta_goal::CommitContext;

use crate::adapter::{
    BranchReviewInfo, CheckFailure, CommitResult, CommitSummary, MergeResult, PushResult, Result,
    ReviewBranchUpdate, ReviewResult, ReviewStatus, SavedVcsState, SourceAdapter, SubmitError,
    SyncResult,
};
use crate::config::SubmitConfig;
use crate::config::SyncConfig;
use crate::remote_fetch::{self, RemoteFetchLimits, RemoteFileFetch};

/// Environment variables that make `git` operate on a repository other than
/// the one in its working directory; removed for read-only history queries.
const GIT_REPO_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];

/// Deadline for `changed_paths_since` (the trait gives the caller no timeout
/// knob for it; a name-only tree diff is cheap even on large repos).
const GIT_CHANGED_PATHS_TIMEOUT: Duration = Duration::from_secs(60);

/// Git adapter implementing branch-based workflow
///
/// Features:
/// - Automatic feature branch creation
/// - Git commit with PR metadata
/// - Push to remote
/// - GitHub/GitLab PR creation via gh/glab CLI
pub struct GitAdapter {
    /// Working directory for git operations
    work_dir: std::path::PathBuf,
    /// Submit configuration (co-author, branch prefix, etc.)
    config: SubmitConfig,
    /// Sync configuration (strategy, remote, branch)
    sync_config: SyncConfig,
    /// Plan file name relative to workspace root (default: "PLAN.md").
    plan_file: String,
    /// Program used for GitHub CLI calls. `gh` (resolved through `PATH`) in
    /// production; tests point it at a stub or a nonexistent path so they
    /// never reach the real `gh` (see [`GitAdapter::with_gh_program`]).
    gh_program: std::ffi::OsString,
}

/// Strip ANSI escape sequences and ASCII control characters from a string.
///
/// Goal titles can be contaminated with terminal escape codes when an agent
/// runs a TUI command (e.g. `ta onboard`) and its output leaks into metadata.
/// This must be applied before using any title in branch names or PR titles.
fn strip_ansi_controls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI sequence: ESC [ <params> <final>  (final byte 0x40–0x7E)
            // OSC sequence: ESC ] ... ST/BEL
            // Other two-char sequences: skip next char
            match chars.peek().copied() {
                Some('[') | Some('(') | Some(')') => {
                    chars.next(); // consume '[' / '(' / ')'
                    for ch in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next(); // consume ']'
                    for ch in chars.by_ref() {
                        if ch == '\x07' || ch == '\u{9C}' {
                            break;
                        }
                        if ch == '\x1b' {
                            chars.next(); // consume '\\' of ST
                            break;
                        }
                    }
                }
                _ => {
                    chars.next(); // skip next char for unknown two-char sequences
                }
            }
        } else if c.is_control() && !matches!(c, '\t' | '\n' | '\r') {
            // Drop other ASCII control chars (BEL, BS, DEL, etc.)
        } else {
            out.push(c);
        }
    }
    out
}

/// Extract the numeric Actions run ID from a `gh pr checks --json link`
/// URL, e.g. `https://github.com/OWNER/REPO/actions/runs/1234567890/job/999`.
/// Kept as a pure function (no `Command` dependency) so it's unit-testable
/// without `gh` installed.
fn extract_run_id(link: &str) -> Option<String> {
    let idx = link.find("/runs/")?;
    let rest = &link[idx + "/runs/".len()..];
    let run_id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if run_id.is_empty() {
        None
    } else {
        Some(run_id)
    }
}

/// Cap on how many trailing lines of a failed-run log to keep — `gh run view
/// --log-failed` can return megabytes for a busy job, and this excerpt gets
/// injected directly into a follow-up goal's objective (`CorrectiveGoalAction`,
/// v0.17.7.2).
const MAX_LOG_EXCERPT_LINES: usize = 200;

/// Keep only the last `MAX_LOG_EXCERPT_LINES` lines of `full`, noting how
/// many were dropped. Pure function, unit-testable without `gh`.
fn truncate_log_excerpt(full: &str) -> String {
    let lines: Vec<&str> = full.lines().collect();
    if lines.len() <= MAX_LOG_EXCERPT_LINES {
        full.to_string()
    } else {
        let start = lines.len() - MAX_LOG_EXCERPT_LINES;
        format!(
            "... ({} earlier line(s) truncated) ...\n{}",
            start,
            lines[start..].join("\n")
        )
    }
}

/// Backoff before each spawn attempt when the kernel answers `ETXTBSY`
/// ("Text file busy", os error 26): a short, fixed, bounded ladder.
///
/// Linux refuses to `exec` a file that any process still holds open for
/// writing. When a script was just written (a freshly installed `gh`, a test
/// stub), another thread that forked while our write handle was open keeps a
/// copy of that descriptor until its own `exec`, so the exec of the new file
/// fails for a few milliseconds. That is a brief race, not contention, so the
/// ladder does not grow or jitter. Same ladder as `ta-plugin`'s
/// `transport.rs`, `ta-memory`'s `external_adapter.rs` and `ta-session`'s
/// `advisor_agent.rs` (`ta-session` extends it); those helpers are private to
/// their crates and spawn differently, so this crate keeps its own copy.
const ETXTBSY_BACKOFF_MS: [u64; 4] = [0, 20, 80, 200];

/// True for `ETXTBSY`. Only Linux/Unix report it; on Windows raw error 26 is
/// an unrelated code, so it is never treated as busy there.
fn is_etxtbsy(e: &std::io::Error) -> bool {
    cfg!(unix) && e.raw_os_error() == Some(26)
}

/// Run `attempt` (a process spawn), retrying only on `ETXTBSY` along
/// [`ETXTBSY_BACKOFF_MS`]. Any other error returns at once; if the file is
/// still busy after the last attempt the final `ETXTBSY` error is returned.
fn retry_etxtbsy<T>(mut attempt: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut last = None;
    for delay_ms in ETXTBSY_BACKOFF_MS {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        match attempt() {
            Err(e) if is_etxtbsy(&e) => last = Some(e),
            other => return other,
        }
    }
    Err(last.expect("the ladder is non-empty and only falls through on ETXTBSY"))
}

/// Run `program args` in `cwd` to completion and capture its output
/// (stdin closed), waiting out a transient `ETXTBSY` on spawn.
fn run_gh(
    program: &std::ffi::OsStr,
    args: &[std::ffi::OsString],
    cwd: &Path,
) -> std::io::Result<std::process::Output> {
    retry_etxtbsy(|| Command::new(program).args(args).current_dir(cwd).output())
}

/// Runs a `gh` subcommand with a hard wall-clock deadline, never blocking
/// indefinitely. `gh` can hang (slow/unreachable network, or -- on Windows,
/// where GitHub-hosted runners preinstall `gh` -- interaction with a
/// `gh`-named credential shim v0.17.6.7 can put on `PATH`) and
/// `check_failures()`/`fetch_failed_run_log()` are both best-effort,
/// read-only diagnostic paths that must never let a hung subprocess block
/// the caller. Output is drained concurrently on reader threads while
/// polling for the deadline, which also avoids a full-pipe-buffer deadlock
/// if `gh` produces enough output before the process exits (a real risk for
/// `--log-failed`, which can be many KB).
///
/// `Err` is a spawn failure (after waiting out `ETXTBSY`) with the real OS
/// error, so the caller can tell "no `gh`" (`NotFound`) from a `gh` that is
/// there but cannot be started. `Ok(None)` means the process was started but
/// timed out (the child is killed) or could not be waited on.
fn run_gh_bounded(
    program: &std::ffi::OsStr,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> std::io::Result<Option<std::process::Output>> {
    use std::io::Read;

    let mut child = retry_etxtbsy(|| {
        Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_pipe {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_pipe {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    ta_goal::process::kill_process_tree(&mut child);
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return Ok(None),
        }
    };

    Ok(Some(std::process::Output {
        status,
        stdout: stdout_handle.join().unwrap_or_default(),
        stderr: stderr_handle.join().unwrap_or_default(),
    }))
}

/// Collapse a bounded `gh` run to `Option` for the best-effort diagnostic
/// paths, logging (not hiding) a spawn failure.
fn best_effort_gh(
    result: std::io::Result<Option<std::process::Output>>,
    what: &str,
) -> Option<std::process::Output> {
    result.unwrap_or_else(|e| {
        tracing::warn!(operation = what, error = %e, "GitAdapter: could not run gh");
        None
    })
}

/// Truncate `s` to at most `max_chars` Unicode scalar values.
///
/// Trims trailing whitespace and dashes after truncation to avoid ugly endings.
fn truncate_title(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    s.chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end_matches(|c: char| c == '-' || c.is_whitespace())
        .to_string()
}

impl GitAdapter {
    /// Create a new GitAdapter for the given working directory
    pub fn new(work_dir: impl Into<std::path::PathBuf>) -> Self {
        Self {
            work_dir: work_dir.into(),
            config: SubmitConfig::default(),
            sync_config: SyncConfig::default(),
            plan_file: "PLAN.md".to_string(),
            gh_program: std::ffi::OsString::from("gh"),
        }
    }

    /// Create a new GitAdapter with explicit configuration
    pub fn with_config(work_dir: impl Into<std::path::PathBuf>, config: SubmitConfig) -> Self {
        Self {
            work_dir: work_dir.into(),
            config,
            sync_config: SyncConfig::default(),
            plan_file: "PLAN.md".to_string(),
            gh_program: std::ffi::OsString::from("gh"),
        }
    }

    /// Create a new GitAdapter with submit and sync configuration
    pub fn with_full_config(
        work_dir: impl Into<std::path::PathBuf>,
        config: SubmitConfig,
        sync_config: SyncConfig,
    ) -> Self {
        Self {
            work_dir: work_dir.into(),
            config,
            sync_config,
            plan_file: "PLAN.md".to_string(),
            gh_program: std::ffi::OsString::from("gh"),
        }
    }

    /// Set the plan file name (relative to work_dir). Default: "PLAN.md".
    pub fn with_plan_file(mut self, plan_file: impl Into<String>) -> Self {
        self.plan_file = plan_file.into();
        self
    }

    /// Use `program` instead of `gh` for GitHub CLI calls. Hermetic tests
    /// pass a stub script or a path that does not exist (the adapter then
    /// behaves as on a machine without `gh`).
    pub fn with_gh_program(mut self, program: impl Into<std::ffi::OsString>) -> Self {
        self.gh_program = program.into();
        self
    }

    /// Run a git command in the working directory
    fn git_cmd(&self, args: &[&str]) -> Result<String> {
        // Clear TA agent VCS isolation env vars so git operates on the
        // work_dir's own repo, not the staging directory's repo (v0.13.17.3
        // sets GIT_DIR/GIT_WORK_TREE/GIT_CEILING_DIRECTORIES for agents).
        // -c safe.directory=* bypasses ownership checks in CI environments
        // where temp dirs may be owned by a different user than the git process.
        let output = Command::new("git")
            .args(["-c", "safe.directory=*"])
            .args(args)
            .current_dir(&self.work_dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // On Windows, GIT_REDIRECT_STDERR may send git's error output to
            // stdout instead of stderr — fall back to stdout for the message.
            let stdout = String::from_utf8_lossy(&output.stdout);
            let msg = if stderr.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                stderr.trim().to_string()
            };
            return Err(SubmitError::VcsError(format!(
                "git {} failed: {}",
                args.join(" "),
                msg
            )));
        }

        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Run a `git checkout` (or `checkout -b`) command that may move HEAD to a
    /// different commit than the one currently checked out, while preserving
    /// uncommitted working-tree changes (v0.17.10.3 item 2).
    ///
    /// `ta draft apply` writes the apply's file output — including the PLAN.md
    /// 3-way merge result — directly into the working tree *before* `prepare()`
    /// creates the feature branch. A plain `git checkout` only does a blob-level
    /// equality check per file, not a real content merge: if a file both changed
    /// between the currently-checked-out commit and the checkout target (e.g. a
    /// concurrent commit landed on `main` while the goal ran) *and* has
    /// uncommitted local modifications, git refuses outright ("local changes
    /// would be overwritten by checkout") instead of merging — leaving the
    /// apply's file writes stranded with no branch to commit them on. Stashing
    /// before the checkout and popping after routes the reconciliation through
    /// `git stash pop`'s real (line-level) 3-way merge instead, which correctly
    /// combines the uncommitted apply output with the new branch's content.
    fn checkout_preserving_worktree(&self, args: &[&str]) -> Result<()> {
        let status = self.git_cmd(&["status", "--porcelain"])?;
        if status.trim().is_empty() {
            self.git_cmd(args)?;
            return Ok(());
        }

        self.git_cmd(&["stash", "push", "-u", "-m", "ta-draft-apply-prepare"])?;

        if let Err(e) = self.git_cmd(args) {
            // Checkout itself failed — restore the stash before propagating so
            // the working tree isn't left in a "changes stashed, branch not
            // created" state that later steps (or a human) would have to
            // untangle blind.
            let _ = self.git_cmd(&["stash", "pop"]);
            return Err(e);
        }

        self.git_cmd(&["stash", "pop"]).map_err(|e| {
            SubmitError::VcsError(format!(
                "checkout succeeded but restoring the apply's stashed working-tree \
                 changes failed: {}. The changes are not lost — run `git stash pop` \
                 manually in {} to recover them, resolving any conflicts.",
                e,
                self.work_dir.display()
            ))
        })?;

        Ok(())
    }

    /// Whether the GitHub CLI can be used.
    ///
    /// `Ok(false)` means "gh is not available": the program does not exist
    /// (`NotFound`), exited non-zero for `--version`, or hung past the probe
    /// deadline. Any other failure to start it (a `gh` that exists but is not
    /// executable, an exhausted `ETXTBSY`, ...) is NOT "not installed": it
    /// is returned as an error carrying the real OS error, so a broken `gh`
    /// is reported instead of being silently treated as absent.
    fn gh_available(&self) -> Result<bool> {
        match run_gh_bounded(
            &self.gh_program,
            &["--version"],
            &self.work_dir,
            Duration::from_secs(5),
        ) {
            Ok(Some(o)) => Ok(o.status.success()),
            Ok(None) => {
                tracing::warn!(
                    gh = %self.gh_program.to_string_lossy(),
                    "GitAdapter: `gh --version` timed out after 5s; treating gh as unavailable"
                );
                Ok(false)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(self.gh_spawn_error("gh --version", &e)),
        }
    }

    /// Error for a `gh` invocation that could not be started although the
    /// program was found (anything but `NotFound`), naming the OS error.
    fn gh_spawn_error(&self, what: &str, e: &std::io::Error) -> SubmitError {
        SubmitError::VcsError(format!(
            "could not start `{}` for `{}`: {} (kind {:?}). This is not the same as gh \
             being missing: check that it is an executable file (e.g. `chmod +x`) or \
             reinstall the GitHub CLI, then retry.",
            self.gh_program.to_string_lossy(),
            what,
            e,
            e.kind()
        ))
    }

    /// Run `gh <args>` in the work dir, capturing output, waiting out a
    /// transient `ETXTBSY`. The `Err` is the raw spawn error.
    fn gh_output<I, S>(&self, args: I) -> std::io::Result<std::process::Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let args: Vec<std::ffi::OsString> = args
            .into_iter()
            .map(|a| a.as_ref().to_os_string())
            .collect();
        run_gh(&self.gh_program, &args, &self.work_dir)
    }

    /// Fetch and truncate the failed-step log for one Actions run, used by
    /// `check_failures()`. Returns `None` on any failure — the caller
    /// degrades to a manual-lookup hint rather than propagating an error.
    fn fetch_failed_run_log(&self, run_id: &str) -> Option<String> {
        let output = best_effort_gh(
            run_gh_bounded(
                &self.gh_program,
                &["run", "view", run_id, "--log-failed"],
                &self.work_dir,
                Duration::from_secs(10),
            ),
            "gh run view --log-failed",
        )?;
        if !output.status.success() {
            return None;
        }
        Some(truncate_log_excerpt(&String::from_utf8_lossy(
            &output.stdout,
        )))
    }

    /// Get current branch name
    pub fn current_branch(&self) -> Result<String> {
        self.git_cmd(&["rev-parse", "--abbrev-ref", "HEAD"])
    }

    /// Generate a safe git branch name from the goal title.
    ///
    /// Sanitization steps (item 28):
    /// 1. Lowercase and map all non-alphanumeric chars to `-`
    /// 2. Collapse consecutive dashes into a single `-`
    /// 3. Trim leading and trailing dashes (fixes titles like `` `ta sync` ``)
    /// 4. Truncate to 50 chars and trim any trailing dashes from truncation
    ///
    /// All characters are passed directly to git as command arguments, not
    /// through shell interpolation, so no shell-escaping is needed.
    fn branch_name(&self, ctx: &CommitContext, config: &SubmitConfig) -> String {
        // A release is open (`ta release-set`): every goal commits onto the
        // release branch, there is no per-goal branch.
        if let Some(release_branch) = &config.git.release_branch {
            return release_branch.clone();
        }
        let prefix = &config.git.branch_prefix;

        // Step 1: lowercase + replace non-alphanumeric/dash with dash.
        // Strip ANSI escapes first — titles can be contaminated by TUI output.
        let raw: String = strip_ansi_controls(&ctx.title)
            .to_lowercase()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();

        // Step 2: collapse consecutive dashes.
        let mut collapsed = String::with_capacity(raw.len());
        let mut prev_dash = false;
        for c in raw.chars() {
            if c == '-' {
                if !prev_dash {
                    collapsed.push(c);
                }
                prev_dash = true;
            } else {
                collapsed.push(c);
                prev_dash = false;
            }
        }

        // Step 3: trim leading/trailing dashes.
        let trimmed = collapsed.trim_matches('-');

        // Fallback if trimming produced an empty string (e.g. title was "!!!").
        let slug = if trimmed.is_empty() { "goal" } else { trimmed };

        // Step 4: truncate to 50 chars, then trim any trailing dash from truncation.
        let truncated = if slug.len() > 50 {
            slug[..50].trim_end_matches('-')
        } else {
            slug
        };

        // v0.14.7.3: Prefix branch with goal shortref for traceability.
        // e.g. ta/2159d87e-v0-14-7-1-shell-ux-fixes
        let shortref = ctx.shortref();
        format!("{}{}-{}", prefix, shortref, truncated)
    }

    /// Auto-detect whether this is a git repository.
    pub fn detect(project_root: &Path) -> bool {
        project_root.join(".git").exists()
    }

    /// Built-in lock files that are always auto-staged when modified (v0.14.3.7).
    ///
    /// These are deterministic outputs of the build process — when a version
    /// bump or dependency change occurs, the lock file regenerates and must be
    /// committed together with the source change to keep the tree self-consistent.
    pub const BUILTIN_LOCK_FILES: &'static [&'static str] = &[
        "Cargo.lock",
        "package-lock.json",
        "go.sum",
        "Pipfile.lock",
        "poetry.lock",
        "yarn.lock",
        "bun.lockb",
        "flake.lock",
    ];

    /// Auto-stage critical files that should always accompany a draft apply commit.
    ///
    /// Stages each file in `candidates` that (a) exists in the working tree and
    /// (b) is dirty according to `git status --porcelain`. Logs each auto-staged
    /// path to stdout with the `ℹ️  auto-staged` prefix.
    fn auto_stage_critical_files(&self, candidates: &[&str]) {
        for path in candidates {
            let full = self.work_dir.join(path);
            if !full.exists() {
                continue;
            }
            // Check if modified (both unstaged and staged changes).
            let dirty = Command::new("git")
                .args(["status", "--porcelain", path])
                .current_dir(&self.work_dir)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR")
                .env_remove("GIT_CEILING_DIRECTORIES")
                .output()
                .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
                .unwrap_or(false);
            if dirty {
                if let Ok(()) = self.git_cmd(&["add", path]).map(|_| ()) {
                    println!("  ℹ️  auto-staged: {}", path);
                    tracing::info!(path = %path, "auto-staged critical file");
                }
            }
        }
    }

    /// Build the full list of auto-stage candidates from built-in + user config.
    fn auto_stage_candidates(work_dir: &std::path::Path) -> Vec<String> {
        let mut candidates: Vec<String> = Self::BUILTIN_LOCK_FILES
            .iter()
            .map(|s| s.to_string())
            .collect();
        // Always include TA state files.
        candidates.push(".ta/plan_history.jsonl".to_string());
        candidates.push(".ta/goal-audit.jsonl".to_string());
        candidates.push(".ta/velocity-history.jsonl".to_string());
        // v0.15.13.3: Include project-memory directory (VCS-committed shared knowledge).
        candidates.push(".ta/project-memory".to_string());
        // Merge user-configured entries from [commit] auto_stage.
        let workflow_path = work_dir.join(".ta/workflow.toml");
        let workflow = crate::config::WorkflowConfig::load_or_default(&workflow_path);
        for entry in workflow.commit.auto_stage {
            if !candidates.contains(&entry) {
                candidates.push(entry);
            }
        }
        candidates
    }

    /// Known-safe artifact patterns that are silently dropped from `git add`
    /// when gitignored (v0.13.17.5). These are TA infrastructure files that
    /// should never reach a commit.
    fn is_known_safe_ignored(path: &str) -> bool {
        // Exact filename matches
        if path == ".mcp.json" || path == "daemon.toml" {
            return true;
        }
        // *.local.toml files anywhere
        if path.ends_with(".local.toml") {
            return true;
        }
        // .ta/ runtime state files
        if let Some(rest) = path.strip_prefix(".ta/") {
            if rest.ends_with(".pid") || rest.ends_with(".lock") || rest == "daemon.toml" {
                return true;
            }
        }
        false
    }

    /// Filter artifact paths using `git check-ignore --stdin` (v0.13.17.5).
    ///
    /// Returns `(to_add, ignored)` where:
    /// - `to_add`: paths not gitignored — pass these to `git add`
    /// - `ignored`: paths that are gitignored, with `known_safe` classified
    fn filter_gitignored_artifacts(
        &self,
        paths: &[String],
    ) -> (Vec<String>, Vec<ta_changeset::IgnoredArtifact>) {
        if paths.is_empty() {
            return (vec![], vec![]);
        }

        // Run `git check-ignore --stdin` — prints only the ignored paths.
        // Clear TA agent VCS isolation env vars so the check uses the work_dir
        // repo, not the staging workspace repo (v0.13.17.3).
        let input = paths.join("\n");
        let output = Command::new("git")
            .args(["check-ignore", "--stdin"])
            .current_dir(&self.work_dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                if let Some(stdin) = child.stdin.take() {
                    let mut stdin = stdin;
                    let _ = stdin.write_all(input.as_bytes());
                }
                child.wait_with_output()
            });

        let ignored_set: std::collections::HashSet<String> = match output {
            Ok(out) => std::str::from_utf8(&out.stdout)
                .unwrap_or("")
                .lines()
                .map(|l| l.trim().replace('\\', "/"))
                .filter(|l| !l.is_empty())
                .collect(),
            Err(_) => {
                // If git check-ignore fails (e.g., not a git repo), assume nothing is ignored.
                tracing::debug!("git check-ignore failed — assuming no artifacts are gitignored");
                std::collections::HashSet::new()
            }
        };

        let mut to_add = Vec::new();
        let mut ignored = Vec::new();

        for path in paths {
            if ignored_set.contains(path.as_str()) {
                let known_safe = Self::is_known_safe_ignored(path);
                if known_safe {
                    tracing::debug!(path = %path, "dropping known-safe gitignored artifact from git add");
                } else {
                    eprintln!(
                        "Warning: artifact '{}' is gitignored — dropping from git add. \
                         Was this intentional?",
                        path
                    );
                }
                ignored.push(ta_changeset::IgnoredArtifact {
                    path: path.clone(),
                    known_safe,
                });
            } else {
                to_add.push(path.clone());
            }
        }

        (to_add, ignored)
    }
}

impl SourceAdapter for GitAdapter {
    fn prepare(&self, ctx: &CommitContext, config: &SubmitConfig) -> Result<()> {
        let branch_name = self.branch_name(ctx, config);

        // Release routing: check out the existing release branch. It is created by
        // `ta release-set start`; creating it here from origin/main would silently
        // start a second, unrelated line of history.
        if let Some(release_branch) = &config.git.release_branch {
            let exists = !self
                .git_cmd(&["branch", "--list", release_branch])?
                .trim()
                .is_empty();
            if !exists {
                return Err(SubmitError::InvalidState(format!(
                    "release branch '{release_branch}' does not exist in this repository. \
                     The open release (.ta/release-set.json) expects it. Recreate it with \
                     `git branch {release_branch} <commit>` from the release's base commit \
                     (see `ta release-set status`), or start over with \
                     `ta release-set start`."
                )));
            }
            tracing::info!("GitAdapter: switching to release branch {}", release_branch);
            self.checkout_preserving_worktree(&["checkout", release_branch])?;
            return Ok(());
        }
        tracing::info!("GitAdapter: creating branch {}", branch_name);

        // Check if branch already exists — if so, just switch to it.
        let branches = self.git_cmd(&["branch", "--list", &branch_name])?;
        if !branches.is_empty() {
            self.checkout_preserving_worktree(&["checkout", &branch_name])?;
            return Ok(());
        }

        // Fetch from origin before creating the feature branch so the branch
        // starts from the current remote state rather than a potentially stale
        // local HEAD. This prevents PLAN.md rebase conflicts that arise when
        // `ta run` writes an `in_progress` marker to the local source tree and
        // another PR merges to origin/main during the goal run — without this
        // fetch the feature branch diverges from origin/main, causing conflicts
        // on `git pull --rebase` after the PR merges.
        //
        // v0.17.10.3 item 2: staged and unstaged working-tree changes do NOT
        // reliably carry over to the new branch when the start point differs
        // from the currently-checked-out commit — see checkout_preserving_worktree.
        //
        // If the fetch fails (offline, no remote configured), fall back to
        // branching from local HEAD with a warning.
        let remote = &self.config.git.remote;
        let target_branch = &self.config.git.target_branch;
        match self.git_cmd(&["fetch", remote]) {
            Ok(_) => {
                let start_point = format!("{}/{}", remote, target_branch);
                tracing::info!(
                    "GitAdapter: branching {} from {} (fetched)",
                    branch_name,
                    start_point
                );
                self.checkout_preserving_worktree(&["checkout", "-b", &branch_name, &start_point])?;
            }
            Err(e) => {
                tracing::warn!(
                    remote = %remote,
                    error = %e,
                    "GitAdapter: fetch failed — branching from local HEAD instead"
                );
                self.checkout_preserving_worktree(&["checkout", "-b", &branch_name])?;
            }
        }

        Ok(())
    }

    fn commit(
        &self,
        ctx: &CommitContext,
        pr: &DraftPackage,
        message: &str,
    ) -> Result<CommitResult> {
        tracing::info!("GitAdapter: committing changes");

        // Build list of explicit artifact paths from draft package.
        // Using explicit paths avoids accidentally staging unrelated files.
        // Non-fs URIs (mailto://, drive://, etc.) are excluded — only real
        // filesystem paths are staged.
        // Deduplicate: a follow-up draft or combined parent+child diff can
        // produce the same path more than once in the artifact list.
        let mut seen = std::collections::HashSet::new();
        let artifact_paths: Vec<String> = pr
            .changes
            .artifacts
            .iter()
            .filter_map(|a| {
                a.resource_uri
                    .strip_prefix("fs://workspace/")
                    .map(|p| p.to_string())
            })
            .filter(|p| seen.insert(p.clone()))
            .collect();

        // Filter out gitignored paths before calling git add (v0.13.17.5).
        // Known-safe paths (.mcp.json, *.local.toml, .ta/ runtime files) are
        // silently dropped. Unexpected-ignored paths emit a warning.
        let ignored_artifacts = if artifact_paths.is_empty() {
            vec![]
        } else {
            let (to_add, ignored) = self.filter_gitignored_artifacts(&artifact_paths);
            if to_add.is_empty() {
                // All artifacts were gitignored — complete with warning, not an error.
                if !ignored.is_empty() {
                    let unknown_count = ignored.iter().filter(|a| !a.known_safe).count();
                    if unknown_count > 0 {
                        eprintln!(
                            "Warning: all {} artifact(s) were gitignored — nothing was committed.",
                            ignored.len()
                        );
                    }
                }
                // Still attempt to stage the plan file and critical files even when all
                // draft artifacts were gitignored, then check if there's anything to commit.
                if self.work_dir.join(&self.plan_file).exists() {
                    let _ = self.git_cmd(&["add", &self.plan_file]);
                }
                let candidates = Self::auto_stage_candidates(&self.work_dir);
                let candidate_refs: Vec<&str> = candidates.iter().map(|s| s.as_str()).collect();
                self.auto_stage_critical_files(&candidate_refs);
                return Ok(CommitResult {
                    commit_id: String::new(),
                    message: "All artifacts were gitignored — nothing was committed.".to_string(),
                    metadata: std::collections::HashMap::new(),
                    ignored_artifacts: ignored,
                });
            } else {
                // Split paths into those that exist on disk (git add) and those
                // that don't (deleted by the agent — git rm --cached).
                // This handles the case where an agent renames or deletes a file:
                // the artifact is still in the draft package but is absent from
                // the working tree after apply copies files from staging.
                let (existing, deleted): (Vec<_>, Vec<_>) = to_add
                    .iter()
                    .partition(|p| self.work_dir.join(p.as_str()).exists());

                if !existing.is_empty() {
                    let mut add_args = vec!["add"];
                    for p in &existing {
                        add_args.push(p.as_str());
                    }
                    self.git_cmd(&add_args)?;
                }

                if !deleted.is_empty() {
                    // --cached: remove from index only (file is already gone from disk).
                    // --ignore-unmatch: don't error if the path was never tracked.
                    let mut rm_args = vec!["rm", "--cached", "--ignore-unmatch"];
                    for p in &deleted {
                        rm_args.push(p.as_str());
                    }
                    tracing::info!(
                        count = deleted.len(),
                        paths = ?deleted,
                        "git rm --cached for deleted artifacts"
                    );
                    self.git_cmd(&rm_args)?;
                }

                // Auto-stage lock files, .ta/plan_history.jsonl, and user-configured
                // files that are modified but were not in the draft artifact list.
                // The plan file is always staged if it exists (may have been updated by apply).
                if self.work_dir.join(&self.plan_file).exists() {
                    let _ = self.git_cmd(&["add", &self.plan_file]);
                }
                let candidates = Self::auto_stage_candidates(&self.work_dir);
                let candidate_refs: Vec<&str> = candidates.iter().map(|s| s.as_str()).collect();
                self.auto_stage_critical_files(&candidate_refs);
            }
            ignored
        };

        if artifact_paths.is_empty() {
            // Fall back to `git add .` when there are no fs:// artifacts
            // (e.g. all artifacts are external URIs like mailto://).
            self.git_cmd(&["add", "."])?;
        }

        // Check if there are changes to commit
        let status = self.git_cmd(&["status", "--porcelain"])?;
        if status.trim().is_empty() {
            return Err(SubmitError::InvalidState(
                "No changes to commit".to_string(),
            ));
        }

        // Append metadata trailers to the caller-provided message.
        let phase_line = ctx
            .plan_phase
            .as_ref()
            .map(|p| format!("\nPhase: {}", p))
            .unwrap_or_default();
        let co_author_line = if self.config.co_author.is_empty() {
            String::new()
        } else {
            format!("\n\nCo-Authored-By: {}", self.config.co_author)
        };
        let commit_msg = format!(
            "{}\n\nGoal-ID: {}\nPR-ID: {}{}{}",
            message, ctx.goal_run_id, pr.package_id, phase_line, co_author_line
        );

        // Commit
        self.git_cmd(&["commit", "-m", &commit_msg])?;

        // Get commit hash
        let commit_id = self.git_cmd(&["rev-parse", "HEAD"])?;

        Ok(CommitResult {
            commit_id: commit_id.clone(),
            message: format!("Committed as {}", &commit_id[..8]),
            metadata: [("full_hash".to_string(), commit_id)].into_iter().collect(),
            ignored_artifacts,
        })
    }

    fn push(&self, ctx: &CommitContext) -> Result<PushResult> {
        let branch_name = self.branch_name(ctx, &self.config);
        let remote = &self.config.git.remote;

        tracing::info!("GitAdapter: pushing branch {} to {}", branch_name, remote);

        // Push with --set-upstream
        self.git_cmd(&["push", "-u", remote, &branch_name])?;

        Ok(PushResult {
            remote_ref: format!("{}/{}", remote, branch_name),
            message: format!("Pushed to {}/{}", remote, branch_name),
            metadata: [
                ("branch".to_string(), branch_name),
                ("remote".to_string(), remote.clone()),
            ]
            .into_iter()
            .collect(),
        })
    }

    fn open_review(&self, ctx: &CommitContext, pr: &DraftPackage) -> Result<ReviewResult> {
        if !self.gh_available()? {
            return Err(SubmitError::ReviewError(
                "gh CLI not found - install GitHub CLI to create PRs".to_string(),
            ));
        }

        // Use self.config (not SubmitConfig::default()) so target_branch and
        // other git settings from workflow.toml are respected.
        let target_branch = &self.config.git.target_branch;
        let head_branch = self.branch_name(ctx, &self.config);

        // Build PR body
        let body = self.build_pr_body(ctx, pr, &self.config)?;

        tracing::info!(
            "GitAdapter: creating PR {} → {}",
            head_branch,
            target_branch
        );

        // Idempotency check: if a PR already exists for this branch (e.g., from
        // a prior apply attempt that failed after push), return the existing URL
        // rather than failing with "already exists".
        let existing = self.gh_output([
            "pr",
            "list",
            "--head",
            &head_branch,
            "--state",
            "open",
            "--json",
            "url,number",
            "--limit",
            "1",
        ]);
        if let Ok(out) = existing {
            if out.status.success() {
                let json = String::from_utf8_lossy(&out.stdout);
                if let Ok(prs) = serde_json::from_str::<Vec<serde_json::Value>>(json.trim()) {
                    if let Some(existing_pr) = prs.into_iter().next() {
                        let url = existing_pr
                            .get("url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let number = existing_pr
                            .get("number")
                            .and_then(|v| v.as_u64())
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| {
                                url.split('/').next_back().unwrap_or("unknown").to_string()
                            });
                        if !url.is_empty() {
                            tracing::info!(
                                "GitAdapter: PR already exists for branch {}: {}",
                                head_branch,
                                url
                            );
                            // Still attempt auto-merge in case it wasn't enabled before.
                            if self.config.git.auto_merge {
                                let merge_strategy = &self.config.git.merge_strategy;
                                let merge_flag = match merge_strategy.as_str() {
                                    "rebase" => "--rebase",
                                    "merge" => "--merge",
                                    _ => "--squash",
                                };
                                let _ =
                                    self.gh_output(["pr", "merge", "--auto", merge_flag, &number]);
                            }
                            return Ok(ReviewResult {
                                review_url: url.clone(),
                                review_id: number,
                                message: format!("PR already open (reused): {}", url),
                                metadata: [("pr_url".to_string(), url)].into_iter().collect(),
                            });
                        }
                    }
                }
            }
        }

        // Create PR using gh CLI. Pass --head explicitly so the correct branch
        // is targeted even if the working tree HEAD has drifted (e.g. daemon
        // restart between push and PR creation).
        // v0.14.7.3: Prefix PR title with [<shortref>] for goal traceability.
        // Strip ANSI escapes and truncate so the full title stays within GitHub's
        // 256-character limit (prefix is 12 chars, leaving 240 for the body).
        let clean = truncate_title(&strip_ansi_controls(&ctx.title), 240);
        let pr_title = format!("[{}] {}", ctx.shortref(), clean);
        let output = self
            .gh_output([
                "pr",
                "create",
                "--head",
                &head_branch,
                "--base",
                target_branch,
                "--title",
                &pr_title,
                "--body",
                &body,
            ])
            .map_err(|e| self.gh_spawn_error("gh pr create", &e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(SubmitError::ReviewError(format!(
                "gh pr create failed: {}",
                stderr
            )));
        }

        let pr_url = String::from_utf8_lossy(&output.stdout).trim().to_string();

        // Extract PR number from URL (e.g., https://github.com/owner/repo/pull/123)
        let pr_number = pr_url
            .split('/')
            .next_back()
            .unwrap_or("unknown")
            .to_string();

        // Apply the build-milestone label if configured (v0.17.0.12.31).
        // Explicit per-project opt-in (`.ta/workflow.toml`'s
        // `[git] build_milestone_label`) — this is the structured marker
        // `ta-intake`'s `webhook` trigger type requires before a merged PR
        // can trigger autonomous phase continuation, so a human's unrelated
        // PR (unlabeled) never accidentally fires it. Best-effort: a label
        // failure must not fail PR creation itself.
        if let Some(label) = &self.config.git.build_milestone_label {
            // `--force` makes label creation idempotent (updates color/desc
            // if it already exists instead of erroring).
            let _ = self.gh_output([
                "label",
                "create",
                label,
                "--color",
                "0E8A16",
                "--description",
                "Applied by TA build-milestone automation",
                "--force",
            ]);
            match self.gh_output(["pr", "edit", &pr_number, "--add-label", label]) {
                Ok(o) if o.status.success() => {
                    tracing::info!("GitAdapter: applied label '{}' to PR #{}", label, pr_number);
                }
                Ok(o) => {
                    let stderr = String::from_utf8_lossy(&o.stderr);
                    eprintln!(
                        "[warn] Could not apply label '{}' to PR #{}: {}",
                        label, pr_number, stderr
                    );
                    tracing::warn!(
                        "GitAdapter: failed to apply label '{}' to PR #{}: {}",
                        label,
                        pr_number,
                        stderr
                    );
                }
                Err(e) => {
                    eprintln!(
                        "[warn] Could not apply label '{}' to PR #{}: {}",
                        label, pr_number, e
                    );
                }
            }
        }

        // Enable auto-merge if configured (v0.11.2.3).
        let auto_merge_active;
        // The PR already exists at this point, so a gh that cannot be started
        // must not lose its URL: report it and skip auto-merge.
        let gh_ready = self.config.git.auto_merge
            && match self.gh_available() {
                Ok(ready) => ready,
                Err(e) => {
                    eprintln!(
                        "[warn] PR #{} was created but auto-merge was not enabled: {}",
                        pr_number, e
                    );
                    tracing::warn!(
                        error = %e,
                        pr = %pr_number,
                        "GitAdapter: gh unusable, auto-merge skipped"
                    );
                    false
                }
            };
        if gh_ready {
            let merge_strategy = &self.config.git.merge_strategy;
            let merge_flag = match merge_strategy.as_str() {
                "rebase" => "--rebase",
                "merge" => "--merge",
                _ => "--squash",
            };
            // Warn loudly before enabling auto-merge. This bypasses the normal human
            // review gate and merges to main as soon as CI passes (or immediately if
            // there are no required checks). The user must see this — silent auto-merge
            // was the root cause of the v0.14.10 direct-to-main incident.
            eprintln!(
                "\n[!] AUTO-MERGE ENABLED (workflow.toml: auto_merge = true)\n\
                 [!] PR #{pr_number} will be merged to '{target}' automatically when CI passes.\n\
                 [!] There is NO human review gate. Disable with: auto_merge = false in .ta/workflow.toml\n",
                pr_number = pr_number,
                target = target_branch,
            );
            let auto_merge_output =
                self.gh_output(["pr", "merge", "--auto", merge_flag, &pr_number]);
            match auto_merge_output {
                Ok(o) if o.status.success() => {
                    eprintln!(
                        "[!] Auto-merge queued for PR #{} ({} into {}).",
                        pr_number, merge_flag, target_branch
                    );
                    tracing::info!("GitAdapter: auto-merge enabled for PR #{}", pr_number);
                    auto_merge_active = true;
                    // Auto-merge waits for an up-to-date branch. If the target
                    // already moved, bring the branch up to date now; later
                    // moves are handled by `ta draft watch`.
                    match self.update_review_branch_if_behind(&pr_number) {
                        Ok(ReviewBranchUpdate::Updated) => eprintln!(
                            "[!] PR #{} was behind '{}': branch updated so auto-merge can proceed.",
                            pr_number, target_branch
                        ),
                        Ok(ReviewBranchUpdate::Failed(why)) => eprintln!(
                            "[warn] PR #{} is behind '{}' and updating its branch failed: {}. \
                             Run `gh pr update-branch {}` or `ta draft watch` to retry.",
                            pr_number, target_branch, why, pr_number
                        ),
                        _ => {}
                    }
                }
                Ok(o) => {
                    let stderr = String::from_utf8_lossy(&o.stderr);
                    eprintln!(
                        "[warn] Auto-merge request failed for PR #{}: {}",
                        pr_number, stderr
                    );
                    tracing::warn!(
                        "GitAdapter: auto-merge failed for PR #{}: {}",
                        pr_number,
                        stderr
                    );
                    auto_merge_active = false;
                }
                Err(e) => {
                    eprintln!(
                        "[warn] Could not enable auto-merge for PR #{}: {}",
                        pr_number, e
                    );
                    tracing::warn!(
                        "GitAdapter: could not enable auto-merge for PR #{}: {}",
                        pr_number,
                        e
                    );
                    auto_merge_active = false;
                }
            }
        } else {
            auto_merge_active = false;
        }

        let message = if auto_merge_active {
            format!(
                "Created PR: {} [AUTO-MERGE ENABLED — will merge when CI passes]",
                pr_url
            )
        } else {
            format!("Created PR: {}", pr_url)
        };

        let mut meta: std::collections::HashMap<String, String> =
            [("pr_url".to_string(), pr_url.clone())]
                .into_iter()
                .collect();
        if auto_merge_active {
            meta.insert("auto_merge".to_string(), "true".to_string());
        }

        Ok(ReviewResult {
            review_url: pr_url,
            review_id: pr_number,
            message,
            metadata: meta,
        })
    }

    fn name(&self) -> &str {
        "git"
    }

    fn exclude_patterns(&self) -> Vec<String> {
        vec![".git/".to_string()]
    }

    fn commit_diff(&self) -> Option<String> {
        match self.git_cmd(&["diff", "HEAD^..HEAD"]) {
            Ok(diff) => Some(diff),
            Err(e) => {
                tracing::warn!(
                    "GitAdapter: commit_diff failed ({}); HEAD may have no parent (first commit)",
                    e
                );
                None
            }
        }
    }

    fn sync_upstream(&self) -> Result<SyncResult> {
        let remote = &self.sync_config.remote;
        let branch = &self.sync_config.branch;
        let strategy = &self.sync_config.strategy;

        tracing::info!(
            remote = %remote,
            branch = %branch,
            strategy = %strategy,
            "GitAdapter: syncing upstream"
        );

        // Fetch from remote.
        self.git_cmd(&["fetch", remote])?;

        // Count new commits on remote that we don't have locally.
        let remote_ref = format!("{}/{}", remote, branch);
        let count_output = self
            .git_cmd(&["rev-list", "--count", &format!("HEAD..{}", remote_ref)])
            .unwrap_or_else(|_| "0".to_string());
        let new_commits: u32 = count_output.trim().parse().unwrap_or(0);

        if new_commits == 0 {
            return Ok(SyncResult {
                updated: false,
                conflicts: vec![],
                new_commits: 0,
                message: format!("Already up to date with {}/{}.", remote, branch),
                metadata: [
                    ("remote".to_string(), remote.clone()),
                    ("branch".to_string(), branch.clone()),
                ]
                .into_iter()
                .collect(),
            });
        }

        // Apply the upstream changes using the configured strategy.
        let merge_result = match strategy.as_str() {
            "rebase" => self.git_cmd(&["rebase", &remote_ref]),
            "ff-only" => self.git_cmd(&["merge", "--ff-only", &remote_ref]),
            _ => self.git_cmd(&["merge", &remote_ref]),
        };

        match merge_result {
            Ok(output) => Ok(SyncResult {
                updated: true,
                conflicts: vec![],
                new_commits,
                message: format!(
                    "Synced {} new commit(s) from {}/{} (strategy: {}). {}",
                    new_commits, remote, branch, strategy, output
                ),
                metadata: [
                    ("remote".to_string(), remote.clone()),
                    ("branch".to_string(), branch.clone()),
                    ("strategy".to_string(), strategy.clone()),
                ]
                .into_iter()
                .collect(),
            }),
            Err(e) => {
                // Check for merge conflicts.
                let conflict_output = self
                    .git_cmd(&["diff", "--name-only", "--diff-filter=U"])
                    .unwrap_or_default();
                let conflicts: Vec<String> = conflict_output
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(|l| l.to_string())
                    .collect();

                if conflicts.is_empty() {
                    // Not a conflict — infrastructure failure.
                    Err(SubmitError::SyncError(format!(
                        "Failed to sync {}/{} using strategy '{}': {}",
                        remote, branch, strategy, e
                    )))
                } else {
                    // Conflicts detected — return Ok with conflict info.
                    // The caller decides whether to abort the merge.
                    Ok(SyncResult {
                        updated: true,
                        conflicts: conflicts.clone(),
                        new_commits,
                        message: format!(
                            "Synced {} new commit(s) from {}/{} but {} file(s) have conflicts. \
                             Resolve conflicts manually, then `git add` and `git commit`.",
                            new_commits,
                            remote,
                            branch,
                            conflicts.len()
                        ),
                        metadata: [
                            ("remote".to_string(), remote.clone()),
                            ("branch".to_string(), branch.clone()),
                            ("strategy".to_string(), strategy.clone()),
                        ]
                        .into_iter()
                        .collect(),
                    })
                }
            }
        }
    }

    fn save_state(&self) -> Result<Option<SavedVcsState>> {
        let branch = self.current_branch()?;
        tracing::debug!(branch = %branch, "GitAdapter: saved branch state");
        Ok(Some(SavedVcsState {
            adapter: "git".to_string(),
            data: Box::new(branch),
        }))
    }

    fn restore_state(&self, state: Option<SavedVcsState>) -> Result<()> {
        let state = match state {
            Some(s) => s,
            None => return Ok(()),
        };

        if state.adapter != "git" {
            return Err(SubmitError::InvalidState(format!(
                "Cannot restore state from adapter '{}' in GitAdapter",
                state.adapter
            )));
        }

        let original_branch = state
            .data
            .downcast::<String>()
            .map_err(|_| SubmitError::InvalidState("Invalid saved state type".to_string()))?;

        let current = self.current_branch()?;
        if current != *original_branch {
            match self.git_cmd(&["checkout", &original_branch]) {
                Ok(_) => {
                    tracing::info!(
                        branch = %original_branch,
                        "GitAdapter: restored to original branch"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        branch = %original_branch,
                        current = %current,
                        error = %e,
                        "GitAdapter: could not restore branch. Run: git checkout {}",
                        original_branch
                    );
                }
            }
        }
        Ok(())
    }

    fn current_branch(&self) -> Result<String> {
        self.git_cmd(&["rev-parse", "--abbrev-ref", "HEAD"])
    }

    fn revision_id(&self) -> Result<String> {
        let hash = self.git_cmd(&["rev-parse", "--short", "HEAD"])?;

        // Check for uncommitted changes
        let status = self.git_cmd(&["status", "--porcelain"])?;
        if status.is_empty() {
            Ok(hash)
        } else {
            Ok(format!("{}-dirty", hash))
        }
    }

    fn is_dirty(&self) -> Result<bool> {
        // Check both staged and unstaged changes.
        let status = self.git_cmd(&["status", "--porcelain"])?;
        Ok(!status.trim().is_empty())
    }

    fn list_tracked_files(&self) -> Result<Vec<std::path::PathBuf>> {
        let output = self.git_cmd(&["ls-files"])?;
        Ok(output
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| self.work_dir.join(l))
            .collect())
    }

    fn head_sha(&self) -> Option<String> {
        self.git_cmd(&["rev-parse", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
    }

    fn log_since(&self, ref_: &str) -> Result<Vec<CommitSummary>> {
        let range = if ref_.is_empty() {
            "HEAD".to_string()
        } else {
            format!("{}..HEAD", ref_)
        };
        let output = self.git_cmd(&["log", &range, "--pretty=format:%H %s", "--no-merges"])?;
        let entries = output
            .lines()
            .filter(|l| !l.is_empty())
            .filter_map(|l| {
                let (sha, subject) = l.split_once(' ')?;
                Some(CommitSummary {
                    sha: sha.to_string(),
                    subject: subject.to_string(),
                })
            })
            .collect();
        Ok(entries)
    }

    fn checkout_branch(&self, branch: &str) -> Result<()> {
        match self.git_cmd(&["checkout", branch]) {
            Ok(_) => Ok(()),
            Err(e) => {
                tracing::warn!(
                    branch = %branch,
                    error = %e,
                    "GitAdapter: checkout_branch failed — continuing"
                );
                Ok(()) // Non-fatal: callers handle the result of sync_upstream
            }
        }
    }

    fn create_tag(&self, tag: &str, message: &str) -> Result<()> {
        self.git_cmd(&["tag", "-a", tag, "-m", message]).map(|_| ())
    }

    fn tag_exists(&self, tag: &str) -> Result<bool> {
        let output = self.git_cmd(&["tag", "-l", tag]).unwrap_or_default();
        Ok(!output.trim().is_empty())
    }

    fn push_tag(&self, tag: &str) -> Result<()> {
        let remote = &self.sync_config.remote;
        self.git_cmd(&["push", remote, tag]).map(|_| ())
    }

    fn protected_submit_targets(&self) -> Vec<String> {
        // Configured protected branches (from submit config), or the well-known defaults.
        let custom = &self.config.git.protected_branches;
        if !custom.is_empty() {
            return custom.clone();
        }
        vec![
            "main".to_string(),
            "master".to_string(),
            "trunk".to_string(),
            "dev".to_string(),
        ]
    }

    fn verify_not_on_protected_target(&self) -> Result<()> {
        let current = self.current_branch()?;
        let protected = self.protected_submit_targets();
        if protected.iter().any(|b| b == &current) {
            return Err(SubmitError::InvalidState(format!(
                "Refusing to commit: still on protected branch '{}' after prepare(). \
                 This would bypass the feature branch + PR workflow. \
                 Check that the VCS adapter created a feature branch, then \
                 re-run `ta draft apply --submit`.",
                current
            )));
        }
        Ok(())
    }

    fn stage_env(
        &self,
        staging_dir: &Path,
        config: &crate::config::VcsAgentConfig,
    ) -> Result<std::collections::HashMap<String, String>> {
        let mut env = std::collections::HashMap::new();

        // Always set author identity so the agent's git commits are clearly labeled.
        env.insert("GIT_AUTHOR_NAME".to_string(), "TA Agent".to_string());
        env.insert("GIT_COMMITTER_NAME".to_string(), "TA Agent".to_string());
        env.insert("GIT_AUTHOR_EMAIL".to_string(), "ta-agent@local".to_string());
        env.insert(
            "GIT_COMMITTER_EMAIL".to_string(),
            "ta-agent@local".to_string(),
        );

        match config.git_mode.as_str() {
            "none" => {
                // Block all git operations.
                env.insert("GIT_DIR".to_string(), "/dev/null".to_string());
            }
            "inherit-read" => {
                // Allow reading from the parent repo but block writes via ceiling.
                if config.ceiling_always {
                    if let Some(parent) = staging_dir.parent() {
                        env.insert(
                            "GIT_CEILING_DIRECTORIES".to_string(),
                            parent.to_string_lossy().to_string(),
                        );
                    }
                }
            }
            _ => {
                // "isolated" (default): init a fresh git repo in the staging dir.
                // Clear TA agent VCS env vars so git init creates .git in staging_dir,
                // not the workspace repo (GIT_DIR may be set by the outer agent env).
                let git_dir = staging_dir.join(".git");
                if !git_dir.exists() {
                    // Init the repo — try with -b main first, fall back without it
                    // for older git versions.
                    let init_output = std::process::Command::new("git")
                        .args(["-c", "safe.directory=*", "init", "-b", "main"])
                        .current_dir(staging_dir)
                        .env_remove("GIT_DIR")
                        .env_remove("GIT_WORK_TREE")
                        .env_remove("GIT_INDEX_FILE")
                        .env_remove("GIT_COMMON_DIR")
                        .env_remove("GIT_CEILING_DIRECTORIES")
                        .output()
                        .map_err(|e| SubmitError::VcsError(format!("git init failed: {}", e)))?;
                    if !init_output.status.success() {
                        let init2 = std::process::Command::new("git")
                            .args(["-c", "safe.directory=*", "init"])
                            .current_dir(staging_dir)
                            .env_remove("GIT_DIR")
                            .env_remove("GIT_WORK_TREE")
                            .env_remove("GIT_INDEX_FILE")
                            .env_remove("GIT_COMMON_DIR")
                            .env_remove("GIT_CEILING_DIRECTORIES")
                            .output()
                            .map_err(|e| {
                                SubmitError::VcsError(format!("git init failed: {}", e))
                            })?;
                        if !init2.status.success() {
                            let stderr = String::from_utf8_lossy(&init2.stderr);
                            return Err(SubmitError::VcsError(format!(
                                "git init in staging dir failed: {}",
                                stderr
                            )));
                        }
                    }
                    // Configure local identity so commits work without global config.
                    let _ = std::process::Command::new("git")
                        .args(["config", "user.name", "TA Agent"])
                        .current_dir(staging_dir)
                        .env_remove("GIT_DIR")
                        .env_remove("GIT_WORK_TREE")
                        .env_remove("GIT_INDEX_FILE")
                        .env_remove("GIT_COMMON_DIR")
                        .env_remove("GIT_CEILING_DIRECTORIES")
                        .output();
                    let _ = std::process::Command::new("git")
                        .args(["config", "user.email", "ta-agent@local"])
                        .current_dir(staging_dir)
                        .env_remove("GIT_DIR")
                        .env_remove("GIT_WORK_TREE")
                        .env_remove("GIT_INDEX_FILE")
                        .env_remove("GIT_COMMON_DIR")
                        .env_remove("GIT_CEILING_DIRECTORIES")
                        .output();

                    if config.init_baseline_commit {
                        // Create a baseline commit so `git diff` has something to compare
                        // against. Use -A to add all files (staging .taignore excludes .ta/).
                        let _ = std::process::Command::new("git")
                            .args(["add", "-A"])
                            .current_dir(staging_dir)
                            .env_remove("GIT_DIR")
                            .env_remove("GIT_WORK_TREE")
                            .env_remove("GIT_INDEX_FILE")
                            .env_remove("GIT_COMMON_DIR")
                            .env_remove("GIT_CEILING_DIRECTORIES")
                            .output();
                        let _ = std::process::Command::new("git")
                            .args(["commit", "--allow-empty", "-m", "pre-agent baseline"])
                            .current_dir(staging_dir)
                            .env_remove("GIT_DIR")
                            .env_remove("GIT_WORK_TREE")
                            .env_remove("GIT_INDEX_FILE")
                            .env_remove("GIT_COMMON_DIR")
                            .env_remove("GIT_CEILING_DIRECTORIES")
                            .env("GIT_AUTHOR_NAME", "TA Agent")
                            .env("GIT_AUTHOR_EMAIL", "ta-agent@local")
                            .env("GIT_COMMITTER_NAME", "TA Agent")
                            .env("GIT_COMMITTER_EMAIL", "ta-agent@local")
                            .output();
                    }
                }

                // Pin the agent to the staging repo.
                env.insert("GIT_DIR".to_string(), git_dir.to_string_lossy().to_string());
                env.insert(
                    "GIT_WORK_TREE".to_string(),
                    staging_dir.to_string_lossy().to_string(),
                );
                // Ceiling prevents git from looking outside staging_dir.
                if config.ceiling_always {
                    if let Some(parent) = staging_dir.parent() {
                        env.insert(
                            "GIT_CEILING_DIRECTORIES".to_string(),
                            parent.to_string_lossy().to_string(),
                        );
                    }
                }
            }
        }

        Ok(env)
    }

    fn check_review(&self, review_id: &str) -> Result<Option<ReviewStatus>> {
        if !self.gh_available()? {
            return Ok(None);
        }

        let output = self.gh_output(["pr", "view", review_id, "--json", "state,statusCheckRollup"]);

        match output {
            Ok(o) if o.status.success() => {
                let stdout = String::from_utf8_lossy(&o.stdout);
                let json: serde_json::Value = serde_json::from_str(&stdout).map_err(|e| {
                    SubmitError::VcsError(format!("Failed to parse gh pr view output: {}", e))
                })?;

                let state = json
                    .get("state")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_lowercase();

                let checks_passing = json.get("statusCheckRollup").and_then(|v| {
                    v.as_array().map(|checks| {
                        checks.iter().all(|c| {
                            c.get("conclusion").and_then(|v| v.as_str()) == Some("SUCCESS")
                        })
                    })
                });

                Ok(Some(ReviewStatus {
                    state,
                    checks_passing,
                }))
            }
            Ok(_) => Ok(None),
            Err(e) => Err(self.gh_spawn_error("gh pr view", &e)),
        }
    }

    fn update_review_branch_if_behind(&self, review_id: &str) -> Result<ReviewBranchUpdate> {
        if !self.gh_available()? {
            return Ok(ReviewBranchUpdate::Unsupported);
        }
        let view = self.gh_output(["pr", "view", review_id, "--json", "state,mergeStateStatus"]);
        let json: serde_json::Value = match view {
            Ok(o) if o.status.success() => serde_json::from_slice(&o.stdout).map_err(|e| {
                SubmitError::VcsError(format!("Failed to parse gh pr view output: {}", e))
            })?,
            // gh ran but `pr view` failed (unauthenticated, unknown PR, ...).
            Ok(_) => return Ok(ReviewBranchUpdate::Unsupported),
            // gh could not be started: that is a failure, not "unsupported".
            Err(e) => return Err(self.gh_spawn_error("gh pr view", &e)),
        };
        let state = json.get("state").and_then(|v| v.as_str()).unwrap_or("");
        let merge_state = json
            .get("mergeStateStatus")
            .and_then(|v| v.as_str())
            .unwrap_or("UNKNOWN");
        if !state.eq_ignore_ascii_case("open") || merge_state != "BEHIND" {
            return Ok(ReviewBranchUpdate::NotBehind(merge_state.to_string()));
        }
        match self.gh_output(["pr", "update-branch", review_id]) {
            Ok(o) if o.status.success() => {
                tracing::info!(
                    pr = review_id,
                    "GitAdapter: updated PR branch that was BEHIND"
                );
                Ok(ReviewBranchUpdate::Updated)
            }
            Ok(o) => {
                let reason = String::from_utf8_lossy(&o.stderr).trim().to_string();
                tracing::warn!(pr = review_id, error = %reason, "GitAdapter: gh pr update-branch failed");
                Ok(ReviewBranchUpdate::Failed(reason))
            }
            Err(e) => Ok(ReviewBranchUpdate::Failed(e.to_string())),
        }
    }

    fn reviews_for_branch(&self, branch: &str) -> Result<Option<Vec<BranchReviewInfo>>> {
        if !self.gh_available()? {
            return Ok(None);
        }
        let output = self.gh_output([
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            "all",
            "--limit",
            "30",
            "--json",
            "number,state,headRefOid",
        ]);
        match output {
            Ok(o) if o.status.success() => {
                let json: serde_json::Value = serde_json::from_slice(&o.stdout).map_err(|e| {
                    SubmitError::VcsError(format!("Failed to parse gh pr list output: {}", e))
                })?;
                let list = json.as_array().cloned().unwrap_or_default();
                Ok(Some(
                    list.iter()
                        .map(|pr| BranchReviewInfo {
                            review_id: pr
                                .get("number")
                                .map(|n| n.to_string().trim_matches('"').to_string())
                                .unwrap_or_default(),
                            state: pr
                                .get("state")
                                .and_then(|v| v.as_str())
                                .unwrap_or("unknown")
                                .to_lowercase(),
                            head_sha: pr
                                .get("headRefOid")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .map(str::to_string),
                        })
                        .collect(),
                ))
            }
            Ok(_) => Ok(None),
            Err(e) => Err(self.gh_spawn_error("gh pr list", &e)),
        }
    }

    fn closed_unmerged_branches(&self) -> Result<Option<Vec<String>>> {
        if !self.gh_available()? {
            return Ok(None);
        }
        let output = self.gh_output([
            "pr",
            "list",
            "--state",
            "closed",
            "--limit",
            "200",
            "--json",
            "headRefName,mergedAt",
        ]);
        match output {
            Ok(o) if o.status.success() => {
                let json: serde_json::Value = serde_json::from_slice(&o.stdout).map_err(|e| {
                    SubmitError::VcsError(format!("Failed to parse gh pr list output: {}", e))
                })?;
                let list = json.as_array().cloned().unwrap_or_default();
                Ok(Some(
                    list.iter()
                        .filter(|pr| pr.get("mergedAt").is_none_or(|m| m.is_null()))
                        .filter_map(|pr| pr.get("headRefName").and_then(|v| v.as_str()))
                        .map(str::to_string)
                        .collect(),
                ))
            }
            Ok(_) => Ok(None),
            Err(e) => Err(self.gh_spawn_error("gh pr list", &e)),
        }
    }

    fn merge_review(&self, review_id: &str) -> Result<MergeResult> {
        if !self.gh_available()? {
            return Err(SubmitError::ReviewError(
                "gh CLI not found — install GitHub CLI to merge PRs automatically. \
                 Merge manually at the PR URL, then run `ta sync`."
                    .to_string(),
            ));
        }

        let merge_strategy = &self.config.git.merge_strategy;
        let merge_flag = match merge_strategy.as_str() {
            "rebase" => "--rebase",
            "merge" => "--merge",
            _ => "--squash",
        };

        tracing::info!(
            review_id = %review_id,
            strategy = %merge_strategy,
            "GitAdapter: merging PR"
        );

        let output = self
            .gh_output(["pr", "merge", review_id, "--auto", merge_flag])
            .map_err(|e| self.gh_spawn_error("gh pr merge", &e))?;

        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            // Check if merged immediately or queued for auto-merge.
            let merged =
                !stdout.contains("auto-merge") && !stdout.is_empty() || stdout.contains("Merged");

            Ok(MergeResult {
                merged,
                merge_commit: None,
                message: if merged {
                    format!("PR #{} merged ({}).", review_id, merge_strategy)
                } else {
                    format!(
                        "Auto-merge enabled for PR #{} — will merge when CI passes.",
                        review_id
                    )
                },
                metadata: [
                    ("review_id".to_string(), review_id.to_string()),
                    ("strategy".to_string(), merge_strategy.clone()),
                ]
                .into_iter()
                .collect(),
            })
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            // "Pull request #N is not mergeable" — auto-merge may still be set.
            if stderr.contains("not mergeable") || stderr.contains("auto-merge") {
                Ok(MergeResult {
                    merged: false,
                    merge_commit: None,
                    message: format!(
                        "PR #{} is not yet mergeable (CI may be pending). \
                         Auto-merge is set — it will merge when checks pass. \
                         Run `ta draft watch <id>` to monitor.",
                        review_id
                    ),
                    metadata: [("review_id".to_string(), review_id.to_string())]
                        .into_iter()
                        .collect(),
                })
            } else {
                Err(SubmitError::ReviewError(format!(
                    "gh pr merge failed for PR #{}: {}",
                    review_id, stderr
                )))
            }
        }
    }

    fn check_failures(&self, review_id: &str) -> Result<Vec<CheckFailure>> {
        match self.gh_available() {
            Ok(true) => {}
            Ok(false) => return Ok(vec![]),
            // Read-only diagnostic: never a hard error (see below), but a gh
            // that exists yet cannot be started is logged, not hidden.
            Err(e) => {
                tracing::warn!(review = review_id, error = %e, "GitAdapter: check_failures skipped");
                return Ok(vec![]);
            }
        }

        // Step 1: list this PR's checks with their pass/fail bucket + a link
        // we can pull an Actions run ID out of. Degrades to an empty vec on
        // any failure here (best-effort, matching check_review's style) —
        // check_failures is read-only diagnostic detail, never a hard error.
        let output = best_effort_gh(
            run_gh_bounded(
                &self.gh_program,
                &["pr", "checks", review_id, "--json", "name,bucket,link"],
                &self.work_dir,
                Duration::from_secs(10),
            ),
            "gh pr checks",
        );
        let checks: Vec<serde_json::Value> = match output {
            Some(o) if o.status.success() => match serde_json::from_slice(&o.stdout) {
                Ok(v) => v,
                Err(_) => return Ok(vec![]),
            },
            _ => return Ok(vec![]),
        };

        let mut failures = Vec::new();
        for check in checks
            .iter()
            .filter(|c| c.get("bucket").and_then(|v| v.as_str()) == Some("fail"))
        {
            let check_name = check
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();

            // Step 2: pull the failing job's log via the run ID embedded in
            // its link. Falls back to a manual-lookup hint if the link can't
            // be parsed or `gh run view` itself fails — never blocks the
            // overall check_failures() call on one bad check.
            let log_excerpt = check
                .get("link")
                .and_then(|v| v.as_str())
                .and_then(extract_run_id)
                .and_then(|run_id| self.fetch_failed_run_log(&run_id))
                .unwrap_or_else(|| {
                    format!(
                        "Log unavailable — run `gh run view --log-failed` for the failing \
                         run, or `gh pr checks {} --web` to inspect in the browser.",
                        review_id
                    )
                });

            failures.push(CheckFailure {
                check_name,
                log_excerpt,
            });
        }

        Ok(failures)
    }

    fn file_at_head(&self, repo_root: &Path, rel_path: &str) -> Option<Vec<u8>> {
        let out = Command::new("git")
            .args(["show", &format!("HEAD:{}", rel_path)])
            .current_dir(repo_root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .ok()?;
        if out.status.success() {
            Some(out.stdout)
        } else {
            None
        }
    }

    fn head_rev_id(&self, repo_root: &Path) -> Option<String> {
        let out = Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .current_dir(repo_root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            None
        }
    }

    fn is_path_ignored(&self, project_root: &Path, ta_rel_path: &str) -> Result<bool> {
        ta_workspace::partitioning::git_is_ignored(project_root, ta_rel_path)
            .map_err(SubmitError::VcsError)
    }

    fn fetch_remote_file(
        &self,
        remote: &str,
        rel_path: &str,
        limits: &RemoteFetchLimits,
    ) -> Result<RemoteFileFetch> {
        let remote = if remote_fetch::is_repo_slug(remote) {
            // `owner/repo`: same host and style as this project's own remote.
            let origin = self.git_cmd(&["remote", "get-url", &self.sync_config.remote])?;
            remote_fetch::git_remote_from_origin(&origin, remote)?
        } else {
            remote_fetch::parse_git_remote(remote)?
        };
        remote_fetch::git_fetch_file(&remote, rel_path, limits)
    }

    fn changed_paths_since(
        &self,
        project_root: &Path,
        since_rev: &str,
    ) -> Result<Option<Vec<String>>> {
        crate::bounded_cmd::check_rev_arg(since_rev, "git")?;
        let range = format!("{}..HEAD", since_rev.trim());
        // `-z`: NUL-separated, never quoted. `--relative`: paths relative to
        // (and limited to) `project_root` even when it is a repo subdirectory.
        let out = crate::bounded_cmd::run_bounded(
            "git",
            &[
                "--literal-pathspecs",
                "diff",
                "--name-only",
                "-z",
                "--no-color",
                "--no-ext-diff",
                "--no-renames",
                "--relative",
                &range,
                "--",
            ],
            project_root,
            GIT_REPO_ENV_VARS,
            GIT_CHANGED_PATHS_TIMEOUT,
        )?;
        let paths = out
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect();
        Ok(Some(paths))
    }

    fn diff_since(
        &self,
        project_root: &Path,
        since_rev: &str,
        rel_path: &str,
        timeout: Duration,
    ) -> Result<Option<String>> {
        crate::bounded_cmd::check_rev_arg(since_rev, "git")?;
        crate::bounded_cmd::check_rel_path(rel_path)?;
        let range = format!("{}..HEAD", since_rev.trim());
        let out = crate::bounded_cmd::run_bounded(
            "git",
            &[
                "--literal-pathspecs",
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--unified=0",
                "--relative",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                &range,
                "--",
                rel_path,
            ],
            project_root,
            GIT_REPO_ENV_VARS,
            timeout,
        )?;
        String::from_utf8(out).map(Some).map_err(|_| {
            SubmitError::VcsError(format!(
                "git diff of {} over {}..HEAD in {} is not valid UTF-8 (binary or non-UTF-8 \
                 content); cannot return it as text",
                rel_path,
                since_rev.trim(),
                project_root.display()
            ))
        })
    }
}

impl GitAdapter {
    /// Build PR body from template or default format.
    ///
    /// Template resolution order:
    /// 1. Explicit `config.git.pr_template` path
    /// 2. `.ta/pr-template.md` in the working directory
    /// 3. Built-in default format with per-artifact detail
    fn build_pr_body(
        &self,
        ctx: &CommitContext,
        pr: &DraftPackage,
        config: &SubmitConfig,
    ) -> Result<String> {
        // Try explicit config path first.
        if let Some(template_path) = &config.git.pr_template {
            if template_path.exists() {
                let template = std::fs::read_to_string(template_path)?;
                return Ok(self.substitute_template(&template, ctx, pr));
            }
        }

        // Try .ta/pr-template.md in the working directory.
        let convention_path = self.work_dir.join(".ta/pr-template.md");
        if convention_path.exists() {
            if let Ok(template) = std::fs::read_to_string(&convention_path) {
                return Ok(self.substitute_template(&template, ctx, pr));
            }
        }

        // Default PR body with per-artifact detail (matches ta draft view medium).
        let artifact_detail = Self::format_artifacts_detail(pr);
        Ok(format!(
            "## Summary\n\n\
             {}\n\n\
             **Why**: {}\n\n\
             **Impact**: {}\n\n\
             ## Changes ({} artifacts)\n\n\
             {}\n\n\
             ## Goal Context\n\n\
             - **Goal ID**: `{}`\n\
             - **PR ID**: `{}`\n\
             {}\n\n\
             ---\n\n\
             Generated by [Trusted Autonomy](https://github.com/trustedautonomy/ta)",
            pr.summary.what_changed,
            pr.summary.why,
            pr.summary.impact,
            pr.changes.artifacts.len(),
            artifact_detail,
            ctx.goal_run_id,
            pr.package_id,
            ctx.plan_phase
                .as_ref()
                .map(|p| format!("- **Plan Phase**: `{}`", p))
                .unwrap_or_default()
        ))
    }

    /// Format artifacts with summaries and explanations for PR body (markdown).
    fn format_artifacts_detail(pr: &DraftPackage) -> String {
        pr.changes
            .artifacts
            .iter()
            .map(|a| {
                let change_icon = match a.change_type {
                    ta_changeset::draft_package::ChangeType::Add => "+",
                    ta_changeset::draft_package::ChangeType::Modify => "~",
                    ta_changeset::draft_package::ChangeType::Delete => "-",
                    ta_changeset::draft_package::ChangeType::Rename => ">",
                };
                let summary = a
                    .explanation_tiers
                    .as_ref()
                    .map(|t| t.summary.as_str())
                    .or(a.rationale.as_deref())
                    .unwrap_or("");

                let mut line = if summary.is_empty() {
                    format!("- `{change_icon}` `{}`", a.resource_uri)
                } else {
                    format!("- `{change_icon}` `{}` — {}", a.resource_uri, summary)
                };

                // Add explanation as sub-bullet if present and different from summary.
                if let Some(tiers) = &a.explanation_tiers {
                    if !tiers.explanation.is_empty() && tiers.explanation != tiers.summary {
                        line.push_str(&format!("\n  - {}", tiers.explanation));
                    }
                }

                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Substitute template variables.
    ///
    /// Available variables:
    ///   {title}          -- goal title
    ///   {summary}        -- what changed (from change_summary.json)
    ///   {why}            -- why it changed
    ///   {impact}         -- impact assessment
    ///   {objective}      -- full goal objective text
    ///   {artifact_count} -- number of files changed
    ///   {artifacts}      -- per-artifact detail with summaries and explanations
    ///   {goal_id}        -- goal UUID
    ///   {pr_id}          -- PR package UUID
    ///   {plan_phase}     -- plan phase (or "N/A")
    fn substitute_template(
        &self,
        template: &str,
        ctx: &CommitContext,
        pr: &DraftPackage,
    ) -> String {
        let artifact_lines = Self::format_artifacts_detail(pr);

        template
            .replace("{summary}", &pr.summary.what_changed)
            .replace("{why}", &pr.summary.why)
            .replace("{impact}", &pr.summary.impact)
            .replace("{goal_id}", &ctx.goal_run_id.to_string())
            .replace("{pr_id}", &pr.package_id.to_string())
            .replace("{title}", &ctx.title)
            .replace("{objective}", &ctx.objective)
            .replace("{plan_phase}", ctx.plan_phase.as_deref().unwrap_or("N/A"))
            .replace("{artifact_count}", &pr.changes.artifacts.len().to_string())
            .replace("{artifacts}", &artifact_lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ta_goal::GoalRun;
    use tempfile::tempdir;

    fn init_git_repo(dir: &Path) -> Result<()> {
        // Clear TA agent VCS isolation env vars so test git operations target
        // the temp dir, not the staging directory's repo.
        let clear_git_env = |cmd: &mut Command| {
            cmd.env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR")
                .env_remove("GIT_CEILING_DIRECTORIES");
        };

        let mut cmd = Command::new("git");
        cmd.args(["-c", "safe.directory=*", "init"])
            .current_dir(dir);
        clear_git_env(&mut cmd);
        let out = cmd.output()?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(SubmitError::VcsError(format!(
                "git init failed in test helper: {}",
                stderr
            )));
        }

        let mut cmd = Command::new("git");
        cmd.args(["config", "user.name", "Test User"])
            .current_dir(dir);
        clear_git_env(&mut cmd);
        cmd.output()?;

        let mut cmd = Command::new("git");
        cmd.args(["config", "user.email", "test@example.com"])
            .current_dir(dir);
        clear_git_env(&mut cmd);
        cmd.output()?;

        // Create initial commit
        std::fs::write(dir.join("README.md"), "# Test\n")?;

        let mut cmd = Command::new("git");
        cmd.args(["add", "."]).current_dir(dir);
        clear_git_env(&mut cmd);
        cmd.output()?;

        let mut cmd = Command::new("git");
        cmd.args(["commit", "-m", "Initial commit"])
            .current_dir(dir);
        clear_git_env(&mut cmd);
        cmd.output()?;

        Ok(())
    }

    #[test]
    fn test_git_adapter_protected_targets_default() {
        let dir = tempdir().unwrap();
        let adapter = GitAdapter::new(dir.path());
        let targets = adapter.protected_submit_targets();
        assert!(targets.contains(&"main".to_string()));
        assert!(targets.contains(&"master".to_string()));
        assert!(targets.contains(&"trunk".to_string()));
        assert!(targets.contains(&"dev".to_string()));
    }

    #[test]
    fn test_git_adapter_protected_targets_custom() {
        let dir = tempdir().unwrap();
        let config = SubmitConfig {
            git: crate::config::GitConfig {
                protected_branches: vec!["release".to_string(), "staging".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let adapter = GitAdapter::with_config(dir.path(), config);
        let targets = adapter.protected_submit_targets();
        assert_eq!(targets, vec!["release", "staging"]);
    }

    #[test]
    fn test_verify_not_on_protected_target_feature_branch() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let adapter = GitAdapter::new(dir.path());
        let goal = GoalRun::new(
            "Test Goal",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );

        // Create a feature branch
        let config = SubmitConfig::default();
        adapter
            .prepare(&CommitContext::from(&goal), &config)
            .unwrap();

        // On a feature branch: verify should pass
        assert!(adapter.verify_not_on_protected_target().is_ok());
    }

    #[test]
    fn test_verify_not_on_protected_target_on_main() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let adapter = GitAdapter::new(dir.path());

        // On main/master (initial branch after init): verify should fail
        let current = adapter.current_branch().unwrap();
        // Only test if we're on a protected branch
        if ["main", "master", "trunk", "dev"].contains(&current.as_str()) {
            assert!(adapter.verify_not_on_protected_target().is_err());
        }
    }

    #[test]
    fn test_git_adapter_branch_name() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let adapter = GitAdapter::new(dir.path());
        let goal = GoalRun::new(
            "Add New Feature",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );

        let config = SubmitConfig::default();
        let branch = adapter.branch_name(&CommitContext::from(&goal), &config);

        assert!(branch.starts_with("ta/"));
        assert!(branch.contains("add-new-feature"));
    }

    #[test]
    fn test_branch_name_backtick_title() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = SubmitConfig::default();

        // "`ta sync`" → should become "ta/ta-sync" (no leading/trailing dashes)
        let goal = GoalRun::new(
            "`ta sync`",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );
        let branch = adapter.branch_name(&CommitContext::from(&goal), &config);
        assert!(
            !branch.contains("--"),
            "consecutive dashes should be collapsed: {}",
            branch
        );
        assert!(
            !branch.ends_with('-'),
            "branch should not end with dash: {}",
            branch
        );
        let slug = branch.strip_prefix("ta/").unwrap_or(&branch);
        assert!(
            !slug.starts_with('-'),
            "slug should not start with dash: {}",
            branch
        );
    }

    #[test]
    fn test_branch_name_all_special_chars() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = SubmitConfig::default();

        // All special chars → should fall back to "goal"
        let goal = GoalRun::new(
            "!!! ???",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );
        let branch = adapter.branch_name(&CommitContext::from(&goal), &config);
        assert!(
            branch.ends_with("goal"),
            "fallback should be 'goal': {}",
            branch
        );
    }

    #[test]
    fn test_branch_name_single_quotes_and_spaces() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = SubmitConfig::default();

        // "Fix 'ta run' timeout" → "ta/fix-ta-run-timeout"
        let goal = GoalRun::new(
            "Fix 'ta run' timeout",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );
        let branch = adapter.branch_name(&CommitContext::from(&goal), &config);
        assert!(!branch.contains("--"), "no consecutive dashes: {}", branch);
        assert!(branch.contains("fix"), "should contain 'fix': {}", branch);
    }

    #[test]
    fn test_strip_ansi_controls_removes_csi_sequences() {
        let ansi = "\x1b[38;5;6;49mcolored text\x1b[0m normal";
        assert_eq!(strip_ansi_controls(ansi), "colored text normal");
    }

    #[test]
    fn test_strip_ansi_controls_removes_cursor_positioning() {
        let ansi = "\x1b[1;1HHello\x1b[2;1HWorld";
        assert_eq!(strip_ansi_controls(ansi), "HelloWorld");
    }

    #[test]
    fn test_strip_ansi_controls_removes_mode_toggles() {
        // ?1049h (alternate screen), ?25l (hide cursor)
        let ansi = "\x1b[?1049h\x1b[?25ltext\x1b[?25h\x1b[?1049l";
        assert_eq!(strip_ansi_controls(ansi), "text");
    }

    #[test]
    fn test_strip_ansi_controls_preserves_plain_text() {
        let plain = "v0.16.4.1 — Windows ProjFS: MSI Checkbox + ta onboard Step";
        assert_eq!(strip_ansi_controls(plain), plain);
    }

    #[test]
    fn test_truncate_title_under_limit() {
        assert_eq!(truncate_title("short title", 240), "short title");
    }

    #[test]
    fn test_truncate_title_at_limit_trims_trailing_dash() {
        let long = "a".repeat(238) + "-b";
        let result = truncate_title(&long, 240);
        assert!(result.len() <= 240);
        assert!(!result.ends_with('-'));
    }

    #[test]
    fn test_branch_name_strips_ansi_from_title() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = SubmitConfig::default();

        // Title contaminated with ANSI escape codes (simulates TUI output leak)
        let ansi_title = "v0.16.4.1 \x1b[?1049h\x1b[1;1H\x1b[38;5;6;49mta onboard Step";
        let goal = GoalRun::new(
            ansi_title,
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );
        let branch = adapter.branch_name(&CommitContext::from(&goal), &config);
        assert!(
            !branch.contains('\x1b'),
            "branch must not contain ESC: {branch}"
        );
        assert!(
            branch.contains("v0"),
            "should contain title content: {branch}"
        );
    }

    #[test]
    fn test_git_adapter_prepare() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let adapter = GitAdapter::new(dir.path());
        let goal = GoalRun::new(
            "Test Goal",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );

        let config = SubmitConfig::default();
        assert!(adapter
            .prepare(&CommitContext::from(&goal), &config)
            .is_ok());

        // Verify we're on the new branch
        let current = adapter.current_branch().unwrap();
        assert!(current.starts_with("ta/"));
    }

    #[test]
    fn test_git_adapter_exclude_patterns() {
        let dir = tempdir().unwrap();
        let adapter = GitAdapter::new(dir.path());
        let patterns = adapter.exclude_patterns();
        assert_eq!(patterns, vec![".git/"]);
    }

    #[test]
    fn test_git_adapter_detect() {
        let dir = tempdir().unwrap();

        // No .git directory — should not detect
        assert!(!GitAdapter::detect(dir.path()));

        // Create .git directory — should detect
        init_git_repo(dir.path()).unwrap();
        assert!(GitAdapter::detect(dir.path()));
    }

    #[test]
    fn test_git_adapter_save_restore_state() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let adapter = GitAdapter::new(dir.path());

        // Save state on main/master
        let original_branch = adapter.current_branch().unwrap();
        let state = adapter.save_state().unwrap();
        assert!(state.is_some());

        // Create and switch to a new branch
        let goal = GoalRun::new(
            "Test Goal",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );
        let config = SubmitConfig::default();
        adapter
            .prepare(&CommitContext::from(&goal), &config)
            .unwrap();

        // Verify we're on a different branch
        let current = adapter.current_branch().unwrap();
        assert_ne!(current, original_branch);

        // Restore state
        adapter.restore_state(state).unwrap();
        let restored = adapter.current_branch().unwrap();
        assert_eq!(restored, original_branch);
    }

    #[test]
    fn test_git_adapter_sync_upstream_already_up_to_date() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let adapter = GitAdapter::new(dir.path());
        // No remote configured, so sync should fail gracefully or show up-to-date.
        // Since there's no remote "origin", fetch will fail.
        let result = adapter.sync_upstream();
        // Without a remote, this will return an error (VCS operation failed).
        assert!(result.is_err());
    }

    #[test]
    #[cfg_attr(windows, ignore)] // local-path git clone is unreliable on Windows CI
    fn test_git_adapter_sync_upstream_with_local_remote() {
        // Create a "remote" repo and a "local" clone to test sync.
        let remote_dir = tempdir().unwrap();
        init_git_repo(remote_dir.path()).unwrap();

        // Clone it to create a local repo with origin pointing to remote.
        let local_dir = tempdir().unwrap();
        Command::new("git")
            .args(["clone", &remote_dir.path().to_string_lossy(), "."])
            .current_dir(local_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();

        // Detect the actual default branch name (may be "main" or "master").
        let branch_output = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(local_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();
        let branch_name = String::from_utf8_lossy(&branch_output.stdout)
            .trim()
            .to_string();

        // Configure the sync adapter with the correct branch.
        let sync_config = crate::config::SyncConfig {
            branch: branch_name,
            ..Default::default()
        };
        let adapter =
            GitAdapter::with_full_config(local_dir.path(), SubmitConfig::default(), sync_config);

        // At this point local is up to date with remote.
        let result = adapter.sync_upstream().unwrap();
        assert!(!result.updated);
        assert_eq!(result.new_commits, 0);
        assert!(result.is_clean());

        // Now add a commit to the remote.
        std::fs::write(remote_dir.path().join("new_file.txt"), "hello\n").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(remote_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "Remote commit"])
            .current_dir(remote_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();

        // Sync should pick up the new commit.
        let result = adapter.sync_upstream().unwrap();
        assert!(result.updated);
        assert_eq!(result.new_commits, 1);
        assert!(result.is_clean());

        // Verify the file is now present locally.
        assert!(local_dir.path().join("new_file.txt").exists());
    }

    /// Commit all changes in `dir` with the given message (test helper).
    fn commit_all(dir: &Path, message: &str) {
        let clear_git_env = |cmd: &mut Command| {
            cmd.env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR")
                .env_remove("GIT_CEILING_DIRECTORIES");
        };
        let mut cmd = Command::new("git");
        cmd.args(["add", "."]).current_dir(dir);
        clear_git_env(&mut cmd);
        assert!(cmd.output().unwrap().status.success());

        let mut cmd = Command::new("git");
        cmd.args(["commit", "-m", message]).current_dir(dir);
        clear_git_env(&mut cmd);
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "commit failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    #[cfg_attr(windows, ignore)] // local-path git clone is unreliable on Windows CI
    fn test_prepare_preserves_uncommitted_changes_when_local_head_is_stale() {
        // Reproduces the v0.17.10.2 live incident (v0.17.10.3 item 2): while a
        // goal ran, someone committed directly to origin's target branch,
        // concurrently advancing PLAN.md with an unrelated new phase. By the
        // time `ta draft apply --git-commit` runs, local HEAD is stale
        // relative to the fetched remote target branch, and the apply
        // pipeline has already written its own uncommitted PLAN.md changes
        // (the agent's checked-off items) into the working tree — this
        // happens in draft.rs's artifact-apply loop, which runs before
        // `prepare()`. `prepare()` must not lose those uncommitted changes
        // when it fetches and branches from the target branch.
        let remote_dir = tempdir().unwrap();
        let mut cmd = Command::new("git");
        cmd.args(["-c", "safe.directory=*", "init", "-b", "main"])
            .current_dir(remote_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES");
        assert!(cmd.output().unwrap().status.success());
        Command::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(remote_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(remote_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();
        std::fs::write(
            remote_dir.path().join("PLAN.md"),
            "### v0.1.0 — Title\n<!-- status: in_progress -->\n- [ ] item a\n\n---\n",
        )
        .unwrap();
        commit_all(remote_dir.path(), "add PLAN.md");

        let local_dir = tempdir().unwrap();
        Command::new("git")
            .args(["clone", &remote_dir.path().to_string_lossy(), "."])
            .current_dir(local_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(local_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(local_dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .unwrap();

        // Someone commits directly to the remote's target branch while the
        // goal is running — local HEAD does not yet know about this.
        std::fs::write(
            remote_dir.path().join("PLAN.md"),
            "### v0.1.0 — Title\n<!-- status: in_progress -->\n- [ ] item a\n\n---\n\
             ### v0.1.1 — New phase\n<!-- status: pending -->\n- [ ] new phase item\n\n---\n",
        )
        .unwrap();
        commit_all(remote_dir.path(), "add v0.1.1 phase directly to main");

        // Apply pipeline writes its own uncommitted merge output to the
        // working tree BEFORE prepare() runs (matches draft.rs's actual
        // write order — see build_package's artifact-apply loop).
        std::fs::write(
            local_dir.path().join("PLAN.md"),
            "### v0.1.0 — Title\n<!-- status: in_progress -->\n- [x] item a\n\n---\n",
        )
        .unwrap();

        let adapter = GitAdapter::new(local_dir.path());
        let goal = GoalRun::new(
            "Test Goal",
            "Test",
            "test-agent",
            local_dir.path().to_path_buf(),
            local_dir.path().join("store"),
        );
        let config = SubmitConfig::default();

        adapter
            .prepare(&CommitContext::from(&goal), &config)
            .expect(
                "prepare() must not fail when local HEAD is stale relative to the fetched \
                 target branch and uncommitted apply changes exist",
            );

        let final_content = std::fs::read_to_string(local_dir.path().join("PLAN.md")).unwrap();
        assert!(
            final_content.contains("- [x] item a"),
            "uncommitted checked item must survive prepare(): {}",
            final_content
        );
        assert!(
            final_content.contains("v0.1.1"),
            "concurrently-added phase from the remote must survive prepare(): {}",
            final_content
        );
    }

    #[test]
    fn test_git_adapter_revision_id() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let adapter = GitAdapter::new(dir.path());
        let rev = adapter.revision_id().unwrap();

        // Should be a short hash (7+ chars)
        assert!(!rev.is_empty());
        assert_ne!(rev, "unknown");
    }

    // ── VCS isolation tests (v0.13.17.3) ─────────────────────────────────────

    #[test]
    fn test_git_none_mode_sets_dev_null() {
        let dir = tempdir().unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = crate::config::VcsAgentConfig {
            git_mode: "none".to_string(),
            ..Default::default()
        };
        let env = adapter.stage_env(dir.path(), &config).unwrap();
        assert_eq!(env.get("GIT_DIR").map(|s| s.as_str()), Some("/dev/null"));
        assert!(!env.contains_key("GIT_WORK_TREE"));
    }

    #[test]
    fn test_git_inherit_read_sets_ceiling() {
        let dir = tempdir().unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = crate::config::VcsAgentConfig {
            git_mode: "inherit-read".to_string(),
            ceiling_always: true,
            ..Default::default()
        };
        let env = adapter.stage_env(dir.path(), &config).unwrap();
        assert!(env.contains_key("GIT_CEILING_DIRECTORIES"));
        let ceiling = env.get("GIT_CEILING_DIRECTORIES").unwrap();
        assert_eq!(ceiling, dir.path().parent().unwrap().to_str().unwrap());
    }

    #[test]
    fn test_git_isolated_inits_repo() {
        let dir = tempdir().unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = crate::config::VcsAgentConfig {
            git_mode: "isolated".to_string(),
            init_baseline_commit: false, // skip commit for speed
            ..Default::default()
        };
        let env = adapter.stage_env(dir.path(), &config).unwrap();
        // A .git directory should now exist in the staging dir.
        assert!(
            dir.path().join(".git").exists(),
            ".git should be created by isolated mode"
        );
        // GIT_DIR should point to the staging .git.
        let git_dir = env.get("GIT_DIR").unwrap();
        assert!(
            git_dir.contains(".git"),
            "GIT_DIR should point to staging .git"
        );
        // GIT_WORK_TREE should be the staging dir.
        let work_tree = env.get("GIT_WORK_TREE").unwrap();
        assert_eq!(work_tree, dir.path().to_str().unwrap());
    }

    #[test]
    fn test_git_isolated_sets_ceiling() {
        let dir = tempdir().unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = crate::config::VcsAgentConfig {
            git_mode: "isolated".to_string(),
            ceiling_always: true,
            init_baseline_commit: false,
            ..Default::default()
        };
        let env = adapter.stage_env(dir.path(), &config).unwrap();
        assert!(
            env.contains_key("GIT_CEILING_DIRECTORIES"),
            "GIT_CEILING_DIRECTORIES should be set in isolated mode"
        );
    }

    #[test]
    fn test_git_ceiling_prevents_upward_traversal() {
        let dir = tempdir().unwrap();
        let adapter = GitAdapter::new(dir.path());
        let config = crate::config::VcsAgentConfig {
            git_mode: "isolated".to_string(),
            ceiling_always: true,
            init_baseline_commit: false,
            ..Default::default()
        };
        let env = adapter.stage_env(dir.path(), &config).unwrap();
        let ceiling = env.get("GIT_CEILING_DIRECTORIES").unwrap();
        // The ceiling must be above the staging dir (its parent), not the staging
        // dir itself — otherwise git could still discover the developer's .git above.
        let staging_path = dir.path().to_str().unwrap();
        assert_ne!(
            ceiling.as_str(),
            staging_path,
            "GIT_CEILING_DIRECTORIES should be parent of staging dir, not staging dir itself"
        );
    }

    #[test]
    fn test_artifact_path_extraction_from_uris() {
        // Verify the logic for extracting fs:// artifact paths used in commit().
        // Non-fs URIs should be excluded so we only add real filesystem paths.
        let uris = [
            "fs://workspace/src/main.rs",
            "fs://workspace/Cargo.toml",
            "mailto://nowhere",         // non-fs, should be excluded
            "fs://workspace/README.md", // fs, should be included
        ];
        let fs_paths: Vec<String> = uris
            .iter()
            .filter_map(|uri| uri.strip_prefix("fs://workspace/").map(|p| p.to_string()))
            .collect();
        assert_eq!(fs_paths.len(), 3);
        assert!(fs_paths.contains(&"src/main.rs".to_string()));
        assert!(fs_paths.contains(&"Cargo.toml".to_string()));
        assert!(fs_paths.contains(&"README.md".to_string()));
        // non-fs URI is filtered out
        assert!(!fs_paths.iter().any(|p| p.contains("mailto")));
    }

    // ── v0.13.17.5: gitignore filtering tests ─────────────────────

    /// test_known_safe_dropped_silently (plan item 9.3):
    /// Known-safe paths (.mcp.json, *.local.toml, .ta/ runtime files) are
    /// classified as known_safe=true by is_known_safe_ignored().
    #[test]
    fn test_known_safe_classification() {
        assert!(GitAdapter::is_known_safe_ignored(".mcp.json"));
        assert!(GitAdapter::is_known_safe_ignored("settings.local.toml"));
        assert!(GitAdapter::is_known_safe_ignored("project.local.toml"));
        assert!(GitAdapter::is_known_safe_ignored(".ta/daemon.toml"));
        assert!(GitAdapter::is_known_safe_ignored(".ta/agent.pid"));
        assert!(GitAdapter::is_known_safe_ignored(".ta/staging.lock"));
        // Non-known-safe paths.
        assert!(!GitAdapter::is_known_safe_ignored("src/main.rs"));
        assert!(!GitAdapter::is_known_safe_ignored("Cargo.toml"));
        assert!(!GitAdapter::is_known_safe_ignored("secret.txt"));
    }

    /// test_filter_gitignored_artifacts — .mcp.json gitignored → known_safe=true (plan item 9.3).
    #[test]
    fn test_known_safe_dropped_silently() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        // Add .mcp.json to .gitignore.
        std::fs::write(dir.path().join(".gitignore"), ".mcp.json\n").unwrap();

        let adapter = GitAdapter::new(dir.path());
        let paths = vec![".mcp.json".to_string(), "README.md".to_string()];
        let (to_add, ignored) = adapter.filter_gitignored_artifacts(&paths);

        assert_eq!(to_add, vec!["README.md".to_string()]);
        assert_eq!(ignored.len(), 1);
        assert_eq!(ignored[0].path, ".mcp.json");
        assert!(
            ignored[0].known_safe,
            ".mcp.json must be classified as known_safe"
        );
    }

    /// test_unexpected_ignored_warns (plan item 9.4):
    /// A source file that happens to be gitignored is classified as known_safe=false.
    #[test]
    fn test_unexpected_ignored() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        // Add a source file to .gitignore (unusual but possible).
        std::fs::write(dir.path().join(".gitignore"), "src/secret.rs\n").unwrap();

        let adapter = GitAdapter::new(dir.path());
        let paths = vec!["src/secret.rs".to_string(), "README.md".to_string()];
        let (to_add, ignored) = adapter.filter_gitignored_artifacts(&paths);

        assert_eq!(to_add, vec!["README.md".to_string()]);
        assert_eq!(ignored.len(), 1);
        assert_eq!(ignored[0].path, "src/secret.rs");
        assert!(
            !ignored[0].known_safe,
            "src/secret.rs must be unexpected-ignored"
        );
    }

    /// test_all_ignored_completes_with_warning (plan item 9.5):
    /// When all artifacts are gitignored, filter returns empty to_add list.
    /// The commit() caller handles this gracefully (no panic, no error).
    #[test]
    fn test_all_ignored_returns_empty_to_add() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        std::fs::write(
            dir.path().join(".gitignore"),
            ".mcp.json\nsettings.local.toml\n",
        )
        .unwrap();

        let adapter = GitAdapter::new(dir.path());
        let paths = vec![".mcp.json".to_string(), "settings.local.toml".to_string()];
        let (to_add, ignored) = adapter.filter_gitignored_artifacts(&paths);

        assert!(to_add.is_empty(), "all paths should be filtered out");
        assert_eq!(ignored.len(), 2);
        assert!(ignored.iter().all(|a| a.known_safe), "both are known-safe");
    }

    // ── v0.14.3.7: lock file auto-staging ────────────────────────

    #[test]
    fn builtin_lock_files_contains_expected_entries() {
        let list = GitAdapter::BUILTIN_LOCK_FILES;
        assert!(list.contains(&"Cargo.lock"));
        assert!(list.contains(&"package-lock.json"));
        assert!(list.contains(&"go.sum"));
        assert!(list.contains(&"poetry.lock"));
        assert!(list.contains(&"yarn.lock"));
        assert!(list.contains(&"bun.lockb"));
        assert!(list.contains(&"flake.lock"));
        assert!(list.contains(&"Pipfile.lock"));
    }

    #[test]
    fn auto_stage_candidates_includes_builtin_and_plan_history() {
        let dir = tempdir().unwrap();
        let candidates = GitAdapter::auto_stage_candidates(dir.path());
        // Built-in lock files must be present.
        assert!(candidates.iter().any(|c| c == "Cargo.lock"));
        assert!(candidates.iter().any(|c| c == "go.sum"));
        // TA state files must be present.
        assert!(candidates.iter().any(|c| c == ".ta/plan_history.jsonl"));
        assert!(candidates.iter().any(|c| c == ".ta/velocity-history.jsonl"));
    }

    #[test]
    fn auto_stage_candidates_merges_user_config() {
        let dir = tempdir().unwrap();
        // Create workflow.toml with a custom auto_stage entry.
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        std::fs::write(
            dir.path().join(".ta/workflow.toml"),
            "[commit]\nauto_stage = [\"docs/generated/api.md\"]\n",
        )
        .unwrap();
        let candidates = GitAdapter::auto_stage_candidates(dir.path());
        assert!(
            candidates.iter().any(|c| c == "docs/generated/api.md"),
            "user-configured entry should be present"
        );
        // Built-in entries must still be present.
        assert!(candidates.iter().any(|c| c == "Cargo.lock"));
    }

    #[test]
    fn auto_stage_candidates_no_duplicates_with_user_config() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        // User lists Cargo.lock, which is already in the built-in list.
        std::fs::write(
            dir.path().join(".ta/workflow.toml"),
            "[commit]\nauto_stage = [\"Cargo.lock\"]\n",
        )
        .unwrap();
        let candidates = GitAdapter::auto_stage_candidates(dir.path());
        let cargo_lock_count = candidates
            .iter()
            .filter(|c| c.as_str() == "Cargo.lock")
            .count();
        assert_eq!(cargo_lock_count, 1, "Cargo.lock should appear exactly once");
    }

    /// Run a git command in `dir` without TA env var interference.
    fn git_in(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
        let mut cmd = Command::new("git");
        cmd.args(args).current_dir(dir);
        cmd.env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES");
        cmd.output().unwrap()
    }

    #[test]
    fn auto_stage_critical_files_stages_modified_file() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        // Create and commit Cargo.lock initially.
        std::fs::write(dir.path().join("Cargo.lock"), "version = 3\n").unwrap();
        git_in(dir.path(), &["add", "Cargo.lock"]);
        git_in(dir.path(), &["commit", "-m", "add lock"]);

        // Modify Cargo.lock (simulating a version bump regenerating it).
        std::fs::write(dir.path().join("Cargo.lock"), "version = 3\n# updated\n").unwrap();

        let adapter = GitAdapter::new(dir.path());
        adapter.auto_stage_critical_files(&["Cargo.lock"]);

        // Cargo.lock should now be in the index.
        let output = git_in(dir.path(), &["diff", "--cached", "--name-only"]);
        let staged = String::from_utf8_lossy(&output.stdout);
        assert!(
            staged.contains("Cargo.lock"),
            "Cargo.lock should be staged after auto_stage_critical_files"
        );
    }

    #[test]
    fn auto_stage_critical_files_skips_unmodified_file() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        // Create and commit Cargo.lock.
        std::fs::write(dir.path().join("Cargo.lock"), "version = 3\n").unwrap();
        git_in(dir.path(), &["add", "Cargo.lock"]);
        git_in(dir.path(), &["commit", "-m", "add lock"]);

        // Do NOT modify Cargo.lock — it should not be staged.
        let adapter = GitAdapter::new(dir.path());
        adapter.auto_stage_critical_files(&["Cargo.lock"]);

        let output = git_in(dir.path(), &["diff", "--cached", "--name-only"]);
        let staged = String::from_utf8_lossy(&output.stdout);
        assert!(
            !staged.contains("Cargo.lock"),
            "Cargo.lock should not be staged when unmodified"
        );
    }

    #[test]
    fn auto_stage_critical_files_skips_nonexistent_file() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        // Cargo.lock does not exist — auto_stage_critical_files should not error.
        let adapter = GitAdapter::new(dir.path());
        adapter.auto_stage_critical_files(&["Cargo.lock"]); // must not panic

        let output = git_in(dir.path(), &["diff", "--cached", "--name-only"]);
        let staged = String::from_utf8_lossy(&output.stdout);
        assert!(!staged.contains("Cargo.lock"));
    }

    #[test]
    fn commit_diff_returns_some_after_second_commit() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap(); // creates initial commit

        // Make a second commit so HEAD^ exists.
        std::fs::write(dir.path().join("hello.txt"), "world\n").unwrap();
        git_in(dir.path(), &["add", "hello.txt"]);
        git_in(dir.path(), &["commit", "-m", "add hello.txt"]);

        let adapter = GitAdapter::new(dir.path());
        let diff = adapter.commit_diff();
        assert!(
            diff.is_some(),
            "commit_diff should return Some after two commits"
        );
        let text = diff.unwrap();
        assert!(
            text.contains("hello.txt"),
            "diff should mention the changed file, got: {text}"
        );
    }

    #[test]
    fn commit_diff_returns_none_on_first_commit() {
        // A repo with only one commit has no HEAD^ — commit_diff returns None.
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap(); // only one commit

        let adapter = GitAdapter::new(dir.path());
        // commit_diff may return Some or None depending on git version behaviour;
        // it must not panic.
        let _ = adapter.commit_diff();
    }

    // ── v0.15.24.4: fetch-before-branch tests ────────────────────────────────

    /// prepare() fetches origin and creates the feature branch from the remote's
    /// commit, not from the stale local HEAD.
    #[test]
    fn prepare_branches_from_remote_when_remote_is_ahead() {
        let remote_dir = tempdir().unwrap();
        init_git_repo(remote_dir.path()).unwrap();

        let local_dir = tempdir().unwrap();
        let remote_path = remote_dir.path().to_string_lossy().to_string();
        git_in(local_dir.path(), &["clone", &remote_path, "."]);

        // Detect the actual default branch name (git may use "main" or "master").
        let local_branch = String::from_utf8_lossy(
            &git_in(local_dir.path(), &["rev-parse", "--abbrev-ref", "HEAD"]).stdout,
        )
        .trim()
        .to_string();

        // Advance the remote with one extra commit after cloning, so remote is ahead.
        std::fs::write(remote_dir.path().join("extra.txt"), "remote-only\n").unwrap();
        git_in(remote_dir.path(), &["add", "extra.txt"]);
        git_in(remote_dir.path(), &["commit", "-m", "Remote extra commit"]);

        let remote_head =
            String::from_utf8_lossy(&git_in(remote_dir.path(), &["rev-parse", "HEAD"]).stdout)
                .trim()
                .to_string();
        let local_head_before =
            String::from_utf8_lossy(&git_in(local_dir.path(), &["rev-parse", "HEAD"]).stdout)
                .trim()
                .to_string();

        assert_ne!(
            remote_head, local_head_before,
            "remote must be ahead of local before prepare()"
        );

        let config = SubmitConfig {
            git: crate::config::GitConfig {
                target_branch: local_branch.clone(),
                ..Default::default()
            },
            ..Default::default()
        };
        let adapter = GitAdapter::with_config(local_dir.path(), config.clone());
        let goal = GoalRun::new(
            "Remote Ahead Goal",
            "Test",
            "test-agent",
            local_dir.path().to_path_buf(),
            local_dir.path().join("store"),
        );

        adapter
            .prepare(&CommitContext::from(&goal), &config)
            .unwrap();

        let feature_head =
            String::from_utf8_lossy(&git_in(local_dir.path(), &["rev-parse", "HEAD"]).stdout)
                .trim()
                .to_string();

        assert_eq!(
            feature_head, remote_head,
            "prepare() must branch from origin/{} (fetched), not stale local HEAD",
            local_branch
        );
        assert_ne!(
            feature_head, local_head_before,
            "feature branch must not start from old local HEAD"
        );
    }

    /// prepare() succeeds when the remote is unreachable, falling back to local HEAD.
    #[test]
    fn prepare_offline_fallback_branches_from_local_head() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let local_head =
            String::from_utf8_lossy(&git_in(dir.path(), &["rev-parse", "HEAD"]).stdout)
                .trim()
                .to_string();

        // Use a remote name that doesn't exist to simulate offline / no-remote.
        let config = SubmitConfig {
            git: crate::config::GitConfig {
                remote: "nonexistent-remote".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let adapter = GitAdapter::with_config(dir.path(), config.clone());
        let goal = GoalRun::new(
            "Offline Fallback Goal",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );

        assert!(
            adapter
                .prepare(&CommitContext::from(&goal), &config)
                .is_ok(),
            "prepare() must succeed even when remote is unreachable"
        );

        let feature_head =
            String::from_utf8_lossy(&git_in(dir.path(), &["rev-parse", "HEAD"]).stdout)
                .trim()
                .to_string();

        assert_eq!(
            feature_head, local_head,
            "offline fallback must branch from local HEAD"
        );
    }

    /// prepare() called a second time with the same goal checks out the existing
    /// branch rather than failing or creating a duplicate.
    #[test]
    fn prepare_existing_branch_checkout() {
        let dir = tempdir().unwrap();
        init_git_repo(dir.path()).unwrap();

        let initial_branch = String::from_utf8_lossy(
            &git_in(dir.path(), &["rev-parse", "--abbrev-ref", "HEAD"]).stdout,
        )
        .trim()
        .to_string();

        // Use offline config so fetch doesn't block on a missing remote.
        let config = SubmitConfig {
            git: crate::config::GitConfig {
                remote: "nonexistent-remote".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let adapter = GitAdapter::with_config(dir.path(), config.clone());
        let goal = GoalRun::new(
            "Existing Branch Goal",
            "Test",
            "test-agent",
            dir.path().to_path_buf(),
            dir.path().join("store"),
        );

        // First call: creates the feature branch.
        adapter
            .prepare(&CommitContext::from(&goal), &config)
            .unwrap();
        let feature_branch = String::from_utf8_lossy(
            &git_in(dir.path(), &["rev-parse", "--abbrev-ref", "HEAD"]).stdout,
        )
        .trim()
        .to_string();
        assert!(
            feature_branch.starts_with("ta/"),
            "should be on feature branch: {}",
            feature_branch
        );

        // Switch back to the initial branch.
        git_in(dir.path(), &["checkout", &initial_branch]);

        // Second call with the same goal: must check out the existing branch without error.
        adapter
            .prepare(&CommitContext::from(&goal), &config)
            .unwrap();
        let current = String::from_utf8_lossy(
            &git_in(dir.path(), &["rev-parse", "--abbrev-ref", "HEAD"]).stdout,
        )
        .trim()
        .to_string();

        assert_eq!(
            current, feature_branch,
            "second prepare() must switch to existing branch, not create a new one"
        );
    }

    // ── check_failures() (v0.17.7.2) ────────────────────────────────

    #[test]
    fn extract_run_id_parses_actions_run_url() {
        let link = "https://github.com/acme/widgets/actions/runs/1234567890/job/999";
        assert_eq!(extract_run_id(link), Some("1234567890".to_string()));
    }

    #[test]
    fn extract_run_id_returns_none_for_non_run_url() {
        assert_eq!(
            extract_run_id("https://github.com/acme/widgets/pull/42"),
            None
        );
    }

    #[test]
    fn extract_run_id_returns_none_for_empty_run_segment() {
        assert_eq!(
            extract_run_id("https://github.com/acme/widgets/actions/runs/"),
            None
        );
    }

    #[test]
    fn truncate_log_excerpt_leaves_short_logs_untouched() {
        let log = "line one\nline two\nline three";
        assert_eq!(truncate_log_excerpt(log), log);
    }

    #[test]
    fn truncate_log_excerpt_keeps_only_the_tail_of_long_logs() {
        let lines: Vec<String> = (0..300).map(|i| format!("line {i}")).collect();
        let log = lines.join("\n");

        let excerpt = truncate_log_excerpt(&log);

        assert!(excerpt.contains("100 earlier line(s) truncated"));
        assert!(excerpt.contains("line 299"), "must keep the final line");
        assert!(
            !excerpt.contains("line 0\n"),
            "must drop the earliest lines, not the latest"
        );
        assert_eq!(excerpt.lines().count(), MAX_LOG_EXCERPT_LINES + 1);
    }

    #[test]
    fn check_failures_degrades_to_empty_vec_without_gh_cli() {
        // The sandboxed test environment may or may not have `gh` on PATH;
        // either way check_failures() must never error — it degrades to an
        // empty vec for any review ID that doesn't correspond to a real,
        // authenticated PR (constitution §1.4: never a hard failure for a
        // read-only diagnostic path).
        let dir = tempdir().unwrap();
        // Hermetic: a gh program that cannot exist, so the real `gh` (and any
        // `gh` shim on PATH) is never run.
        let adapter = GitAdapter::new(dir.path()).with_gh_program(dir.path().join("no-such-gh"));
        let result = adapter.check_failures("not-a-real-review-id");
        assert!(result.is_ok());
    }

    /// A stub `gh` that answers `pr view` with `view_json` and records every
    /// invocation in `calls.log` next to it.
    #[cfg(unix)]
    fn stub_gh(dir: &Path, view_json: &str, update_exit: i32) -> std::path::PathBuf {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let log = dir.join("calls.log");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> {log}\ncase \"$1 $2\" in\n  \"pr view\") echo '{view_json}' ;;\n  \"pr update-branch\") echo update-failed >&2; exit {update_exit} ;;\nesac\nexit 0\n",
            log = log.display(),
        );
        let tmp = dir.join("gh.tmp-write");
        {
            let mut f = std::fs::File::create(&tmp).unwrap();
            f.write_all(script.as_bytes()).unwrap();
            f.sync_all().unwrap();
        }
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        let gh = dir.join("gh");
        std::fs::rename(&tmp, &gh).unwrap();
        gh
    }

    #[cfg(unix)]
    #[test]
    fn a_pr_that_is_behind_main_gets_its_branch_updated() {
        let dir = tempdir().unwrap();
        let gh = stub_gh(
            dir.path(),
            r#"{"state":"OPEN","mergeStateStatus":"BEHIND"}"#,
            0,
        );
        let adapter = GitAdapter::new(dir.path()).with_gh_program(gh);
        assert_eq!(
            adapter.update_review_branch_if_behind("42").unwrap(),
            ReviewBranchUpdate::Updated
        );
        let calls = std::fs::read_to_string(dir.path().join("calls.log")).unwrap();
        assert!(calls.contains("pr update-branch 42"), "{calls}");
    }

    #[cfg(unix)]
    #[test]
    fn a_pr_that_is_not_behind_is_left_alone() {
        for (json, shown) in [
            (r#"{"state":"OPEN","mergeStateStatus":"CLEAN"}"#, "CLEAN"),
            (
                r#"{"state":"OPEN","mergeStateStatus":"BLOCKED"}"#,
                "BLOCKED",
            ),
            // A merged PR can still report BEHIND; it must not be touched.
            (
                r#"{"state":"MERGED","mergeStateStatus":"BEHIND"}"#,
                "BEHIND",
            ),
        ] {
            let dir = tempdir().unwrap();
            let gh = stub_gh(dir.path(), json, 0);
            let adapter = GitAdapter::new(dir.path()).with_gh_program(gh);
            assert_eq!(
                adapter.update_review_branch_if_behind("7").unwrap(),
                ReviewBranchUpdate::NotBehind(shown.to_string())
            );
            let calls = std::fs::read_to_string(dir.path().join("calls.log")).unwrap();
            assert!(!calls.contains("update-branch"), "{calls}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_branch_update_reports_the_reason() {
        let dir = tempdir().unwrap();
        let gh = stub_gh(
            dir.path(),
            r#"{"state":"OPEN","mergeStateStatus":"BEHIND"}"#,
            1,
        );
        let adapter = GitAdapter::new(dir.path()).with_gh_program(gh);
        assert_eq!(
            adapter.update_review_branch_if_behind("42").unwrap(),
            ReviewBranchUpdate::Failed("update-failed".to_string())
        );
    }

    #[test]
    fn branch_update_is_unsupported_without_gh() {
        let dir = tempdir().unwrap();
        let adapter = GitAdapter::new(dir.path()).with_gh_program(dir.path().join("no-such-gh"));
        assert_eq!(
            adapter.update_review_branch_if_behind("42").unwrap(),
            ReviewBranchUpdate::Unsupported
        );
    }

    /// Only `ETXTBSY` is retried: it is retried until it clears, and any
    /// other error (including `PermissionDenied`) returns at once, untouched.
    #[cfg(unix)]
    #[test]
    fn retry_waits_out_etxtbsy_and_returns_other_errors_at_once() {
        let mut calls = 0;
        let ok = retry_etxtbsy(|| {
            calls += 1;
            if calls < 3 {
                Err(std::io::Error::from_raw_os_error(26))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(ok.unwrap(), 3, "two ETXTBSY answers then success");

        let mut calls = 0;
        let err = retry_etxtbsy(|| -> std::io::Result<()> {
            calls += 1;
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        assert_eq!(calls, 1, "a non-ETXTBSY error must not be retried");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        let mut calls = 0;
        let err = retry_etxtbsy(|| -> std::io::Result<()> {
            calls += 1;
            Err(std::io::Error::from_raw_os_error(26))
        })
        .unwrap_err();
        assert_eq!(calls, ETXTBSY_BACKOFF_MS.len(), "bounded ladder");
        assert_eq!(err.raw_os_error(), Some(26), "the real error is kept");
    }

    /// Linux refuses to exec a file that still has a writer (ETXTBSY). A
    /// `gh` that is busy for ~100ms must be waited out, not reported as
    /// "gh not installed" (`Unsupported`). Linux-only: macOS does not
    /// refuse to exec a file with an open writer.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_briefly_busy_gh_is_waited_out_not_treated_as_missing() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let gh = dir.path().join("gh");
        let script = "#!/bin/sh\ncase \"$1 $2\" in\n  \"pr view\") echo '{\"state\":\"OPEN\",\"mergeStateStatus\":\"CLEAN\"}' ;;\nesac\nexit 0\n";
        let mut w = std::fs::File::create(&gh).unwrap();
        w.write_all(script.as_bytes()).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        // `w` is open for writing, so exec fails with ETXTBSY until it drops.
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(w);
        });
        let adapter = GitAdapter::new(dir.path()).with_gh_program(&gh);
        let result = adapter.update_review_branch_if_behind("42");
        release.join().unwrap();
        assert_eq!(
            result.unwrap(),
            ReviewBranchUpdate::NotBehind("CLEAN".to_string())
        );
    }

    /// Same wait for the capturing path (`gh_output`) used after the probe.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_briefly_busy_gh_is_waited_out_when_capturing_output() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let gh = dir.path().join("gh");
        let mut w = std::fs::File::create(&gh).unwrap();
        w.write_all(b"#!/bin/sh\necho hello\n").unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(w);
        });
        let adapter = GitAdapter::new(dir.path()).with_gh_program(&gh);
        let out = adapter.gh_output(["anything"]);
        release.join().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.unwrap().stdout).trim(),
            "hello"
        );
    }

    /// A `gh` that exists but cannot be executed is a broken install, not a
    /// missing one: it must surface the real OS error, never `Unsupported`.
    #[cfg(unix)]
    #[test]
    fn a_gh_that_cannot_be_executed_is_an_error_not_unsupported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let gh = dir.path().join("gh");
        std::fs::write(&gh, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o644)).unwrap();
        let adapter = GitAdapter::new(dir.path()).with_gh_program(&gh);

        let err = adapter
            .update_review_branch_if_behind("42")
            .expect_err("a non-executable gh must not read as `Unsupported`");
        let msg = err.to_string();
        assert!(msg.contains("Permission denied"), "real OS error: {msg}");
        assert!(msg.contains("chmod +x"), "actionable: {msg}");
        assert!(adapter.check_review("1").is_err());
        assert!(adapter.reviews_for_branch("b").is_err());
        assert!(adapter.closed_unmerged_branches().is_err());
        // Read-only diagnostics still degrade rather than error.
        assert!(adapter.check_failures("1").unwrap().is_empty());
    }

    // -----------------------------------------------------------------
    // changed_paths_since / diff_since
    // -----------------------------------------------------------------

    /// Run git in `dir` with the user's global/system config and the
    /// repo-selecting env vars neutralised, so commits never depend on the
    /// developer's signing/identity/hook configuration.
    fn hgit(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=Test User",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn write_file(root: &Path, rel: &str, content: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    /// A repo with one baseline commit; returns the dir and the baseline rev
    /// exactly as a caller would store it (`head_rev_id`).
    fn repo_with_baseline() -> (tempfile::TempDir, String) {
        let dir = tempdir().unwrap();
        hgit(dir.path(), &["init"]);
        write_file(dir.path(), "keep.txt", "keep\n");
        write_file(dir.path(), "gone.txt", "bye\n");
        write_file(dir.path(), "docs/guide.md", "one\ntwo\nthree\n");
        write_file(dir.path(), "moved-old.txt", "same content here\n");
        hgit(dir.path(), &["add", "."]);
        hgit(dir.path(), &["commit", "-m", "baseline"]);
        let rev = GitAdapter::new(dir.path())
            .head_rev_id(dir.path())
            .expect("head_rev_id after first commit");
        (dir, rev)
    }

    #[test]
    fn changed_paths_since_reports_add_modify_delete_and_rename_sides() {
        let (dir, base) = repo_with_baseline();
        let root = dir.path();
        write_file(root, "docs/guide.md", "one\nTWO\nthree\n");
        write_file(root, "new file with spaces.txt", "n\n");
        write_file(root, "ünï.txt", "u\n");
        std::fs::remove_file(root.join("gone.txt")).unwrap();
        std::fs::rename(root.join("moved-old.txt"), root.join("moved-new.txt")).unwrap();
        hgit(root, &["add", "-A"]);
        hgit(root, &["commit", "-m", "second"]);
        // A second commit after the first: both are in the range.
        write_file(root, "later.txt", "l\n");
        hgit(root, &["add", "-A"]);
        hgit(root, &["commit", "-m", "third"]);

        let mut got = GitAdapter::new(root)
            .changed_paths_since(root, &base)
            .unwrap()
            .expect("git supports changed_paths_since");
        got.sort();
        let mut want = vec![
            "docs/guide.md",
            "gone.txt",
            "later.txt",
            "moved-new.txt",
            "moved-old.txt",
            "new file with spaces.txt",
            "ünï.txt",
        ];
        want.sort();
        assert_eq!(got, want, "unquoted, rename = delete + add, no keep.txt");
    }

    #[test]
    fn changed_paths_since_is_exclusive_of_baseline_and_empty_at_head() {
        let (dir, base) = repo_with_baseline();
        let root = dir.path();
        let adapter = GitAdapter::new(root);
        // Nothing after the baseline yet.
        assert_eq!(
            adapter.changed_paths_since(root, &base).unwrap(),
            Some(vec![])
        );
        write_file(root, "after.txt", "a\n");
        hgit(root, &["add", "-A"]);
        hgit(root, &["commit", "-m", "after"]);
        // The baseline commit's own files (keep.txt, ...) are not reported.
        assert_eq!(
            adapter.changed_paths_since(root, &base).unwrap(),
            Some(vec!["after.txt".to_string()])
        );
        // Re-baselining at the new head yields an empty range again.
        let head = adapter.head_rev_id(root).unwrap();
        assert_eq!(
            adapter.changed_paths_since(root, &head).unwrap(),
            Some(vec![])
        );
    }

    #[test]
    fn changed_paths_since_is_relative_to_a_project_subdirectory() {
        let dir = tempdir().unwrap();
        let repo = dir.path();
        hgit(repo, &["init"]);
        write_file(repo, "proj/a.txt", "a\n");
        write_file(repo, "other/b.txt", "b\n");
        hgit(repo, &["add", "."]);
        hgit(repo, &["commit", "-m", "base"]);
        let proj = repo.join("proj");
        let adapter = GitAdapter::new(&proj);
        let base = adapter.head_rev_id(&proj).unwrap();

        write_file(repo, "proj/sub/c.txt", "c\n");
        write_file(repo, "other/b.txt", "b2\n");
        hgit(repo, &["add", "-A"]);
        hgit(repo, &["commit", "-m", "change"]);

        assert_eq!(
            adapter.changed_paths_since(&proj, &base).unwrap(),
            Some(vec!["sub/c.txt".to_string()]),
            "paths are project-relative and changes outside the project are excluded"
        );
        let diff = adapter
            .diff_since(&proj, &base, "sub/c.txt", Duration::from_secs(30))
            .unwrap()
            .unwrap();
        assert!(diff.contains("+c"), "{diff}");
    }

    #[test]
    fn diff_since_is_zero_context_plain_text_for_one_path() {
        let (dir, base) = repo_with_baseline();
        let root = dir.path();
        write_file(root, "docs/guide.md", "one\nTWO\nthree\n");
        write_file(root, "keep.txt", "keep changed\n");
        hgit(root, &["add", "-A"]);
        hgit(root, &["commit", "-m", "edit"]);

        let diff = GitAdapter::new(root)
            .diff_since(root, &base, "docs/guide.md", Duration::from_secs(30))
            .unwrap()
            .expect("git supports diff_since");
        assert!(diff.contains("@@ -2 +2 @@"), "zero-context hunk: {diff}");
        assert!(diff.contains("-two\n") && diff.contains("+TWO\n"), "{diff}");
        assert!(
            !diff
                .lines()
                .skip_while(|l| !l.starts_with("@@"))
                .skip(1)
                .any(|l| l.starts_with(' ')),
            "no context lines in the hunk body: {diff}"
        );
        assert!(!diff.contains("keep"), "only the requested path: {diff}");
        assert!(!diff.contains('\u{1b}'), "no color escapes: {diff}");
    }

    #[test]
    fn diff_since_is_empty_for_unchanged_path_and_nonempty_for_deleted() {
        let (dir, base) = repo_with_baseline();
        let root = dir.path();
        std::fs::remove_file(root.join("gone.txt")).unwrap();
        hgit(root, &["add", "-A"]);
        hgit(root, &["commit", "-m", "rm"]);
        let adapter = GitAdapter::new(root);
        let t = Duration::from_secs(30);
        assert_eq!(
            adapter.diff_since(root, &base, "keep.txt", t).unwrap(),
            Some(String::new())
        );
        let deleted = adapter
            .diff_since(root, &base, "gone.txt", t)
            .unwrap()
            .unwrap();
        assert!(deleted.contains("-bye"), "{deleted}");
    }

    #[test]
    fn diff_since_treats_the_path_literally_not_as_pathspec_magic() {
        let (dir, base) = repo_with_baseline();
        let root = dir.path();
        write_file(root, "keep.txt", "keep changed\n");
        hgit(root, &["add", "-A"]);
        hgit(root, &["commit", "-m", "edit"]);
        let t = Duration::from_secs(30);
        let adapter = GitAdapter::new(root);
        assert_eq!(
            adapter.diff_since(root, &base, "*.txt", t).unwrap(),
            Some(String::new()),
            "a glob must not expand"
        );
        assert_eq!(
            adapter.diff_since(root, &base, ":(glob)**", t).unwrap(),
            Some(String::new()),
            "pathspec magic must not apply"
        );
    }

    #[test]
    fn git_history_queries_reject_bad_input_with_actionable_errors() {
        let (dir, base) = repo_with_baseline();
        let root = dir.path();
        let adapter = GitAdapter::new(root);
        let t = Duration::from_secs(30);

        // Unknown revision: a real failure naming the command, not Ok(None).
        let err = adapter
            .changed_paths_since(root, "0000000000000000000000000000000000000001")
            .unwrap_err()
            .to_string();
        assert!(err.contains("git") && err.contains("diff"), "{err}");

        // Option injection and path escapes are refused before git runs.
        assert!(adapter
            .changed_paths_since(root, "--output=/tmp/ta-pwn")
            .is_err());
        assert!(adapter.changed_paths_since(root, "").is_err());
        assert!(adapter.diff_since(root, &base, "../etc/passwd", t).is_err());
        assert!(adapter.diff_since(root, &base, "/etc/passwd", t).is_err());
        assert!(adapter.diff_since(root, "-p", "keep.txt", t).is_err());
    }
}
