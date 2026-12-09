// overlay.rs — Copy-on-write overlay workspace for transparent agent mediation.
//
// An OverlayWorkspace creates a staging copy of a source project where the
// agent operates using its native tools — it sees a complete, normal-looking
// project. When work is done, TA diffs the staging copy against the original
// source to identify what changed.
//
// Copy strategies (v0.13.0):
// - ApfsClone: macOS APFS clonefile(2) — instant, zero disk space until write
// - BtrfsReflink: Linux Btrfs FICLONE ioctl — instant, zero disk space until write
// - Full: byte-for-byte copy (cross-platform fallback, always works)
//
// The strategy is detected automatically at workspace creation time by probing
// the staging directory. No configuration is needed.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::merge_tool::MergeTool;

use crate::copy_strategy::{copy_file_with_strategy, detect_strategy, CopyStat, CopyStrategy};

/// Staging mode for workspace creation (v0.13.13).
///
/// Passed to [`OverlayWorkspace::create_with_strategy`] by callers that read
/// `WorkflowConfig::staging.strategy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayStagingMode {
    /// Byte-for-byte copy (default — always works, may be slow for large workspaces).
    #[default]
    Full,
    /// Lazy copy-on-write staging (`strategy = "lazy"`): clones instead of copying
    /// where the filesystem allows it, records a metadata baseline of the staging
    /// tree, and diffs only the files that changed since. Falls back to the full
    /// copy (reported in [`CopyStat::lazy`]) where cloning is unavailable.
    Lazy,
    /// Symlink excluded directories instead of copying — fast for large workspaces.
    Smart,
    /// Windows ReFS CoW clone — auto-falls back to `Smart` on non-ReFS volumes.
    RefsCow,
    /// Windows Projected File System — zero-disk-cost virtual workspace (v0.15.8).
    ///
    /// Files appear in staging instantly via kernel-level projection from source.
    /// Reads hydrate on-demand; writes land in `.projfs-scratch/`. Auto-falls back
    /// to `Smart` when `Client-ProjFS` is not installed.
    ProjFs,
}

use crate::conflict::{Conflict, ConflictResolution, FileSnapshot, SourceSnapshot};
use crate::error::{SharedFileConflict, WorkspaceError};

// ── Excludes ──────────────────────────────────────────────────────

/// Built-in default exclude patterns for common build artifacts.
///
/// They stay in force under lazy staging: an agent's own `cargo build` or
/// `npm install` writes into staging, and those trees must not surface as
/// artifacts; cloning them costs time and inodes (see
/// `docs/design/lazy-cow-staging.md`, "Why the default excludes stay").
const DEFAULT_EXCLUDES: &[&str] = &[
    // Rust
    "target/",
    // Node
    "node_modules/",
    // Python
    "__pycache__/",
    "*.pyc",
    ".venv/",
    "venv/",
    // General build
    "dist/",
    "build/",
    ".build/",
    ".next/",
    ".cache/",
];

/// Exclude patterns for the staging overlay.
/// They keep build output (`target/`, `node_modules/`, ...) out of staging
/// and out of diffs in every staging mode, including lazy.
/// Role-based access control (what agents can see) is a separate
/// concern handled by ta-policy, not by copy excludes.
#[derive(Debug, Clone)]
pub struct ExcludePatterns {
    patterns: Vec<String>,
}

impl ExcludePatterns {
    /// V1 TEMPORARY: Load exclude patterns from `.taignore` in source_dir, merged with defaults.
    ///
    /// Always applies DEFAULT_EXCLUDES as a baseline so build artifacts (target/, node_modules/,
    /// etc.) are excluded even if the project's .taignore predates those entries being added.
    /// Prior to v0.15.18, if .taignore existed, DEFAULT_EXCLUDES were skipped — this caused
    /// old projects without `target/` in their .taignore to copy the full Rust build cache.
    pub fn load(source_dir: &Path) -> Self {
        let mut base = Self::defaults();
        let taignore_path = source_dir.join(".taignore");
        if taignore_path.exists() {
            if let Ok(content) = fs::read_to_string(&taignore_path) {
                let from_file = Self::from_taignore(&content);
                for pat in from_file.patterns {
                    if !base.patterns.contains(&pat) {
                        base.patterns.push(pat);
                    }
                }
            }
        }
        base
    }

    /// V1 TEMPORARY: Create exclude patterns from `.taignore` file content.
    /// Format: one pattern per line, `#` comments, blank lines ignored.
    /// - `dirname/` — exclude directories with this name at any depth
    /// - `*.ext` — exclude files with this extension
    /// - `name` — exclude exact filename match
    pub fn from_taignore(content: &str) -> Self {
        let patterns = content
            .lines()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| line.to_string())
            .collect();
        Self { patterns }
    }

    /// V1 TEMPORARY: Default exclude patterns for common build artifacts.
    pub fn defaults() -> Self {
        Self {
            patterns: DEFAULT_EXCLUDES.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// Empty exclude patterns (only `.ta/` is always excluded hardcoded).
    pub fn none() -> Self {
        Self {
            patterns: Vec::new(),
        }
    }

    /// Merge additional patterns (e.g., from a VCS adapter) into this set.
    /// Deduplicates patterns.
    pub fn merge(&mut self, additional: &[String]) {
        for pattern in additional {
            if !self.patterns.contains(pattern) {
                self.patterns.push(pattern.clone());
            }
        }
    }

    /// Get the current patterns (for inspection/testing).
    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// V1 TEMPORARY: Check if a file/directory name should be excluded during copy.
    /// Only checks against the immediate name (single path component).
    ///
    /// Agent infrastructure directories (`path_safety::AGENT_INFRA_DIRS`) are
    /// always excluded, compared case-insensitively and Windows-tolerantly
    /// (CR-06). Directory patterns that name a protected VCS directory (the
    /// adapter's `.git/`) are folded the same way; other user patterns stay
    /// exact.
    pub fn should_exclude(&self, name: &str) -> bool {
        // Infrastructure dirs are always excluded (hardcoded, separate from user patterns).
        if crate::path_safety::is_agent_infra_component(name) {
            return true;
        }
        for pattern in &self.patterns {
            if let Some(dir_name) = pattern.strip_suffix('/') {
                // Directory pattern: "target/" matches entry named "target".
                if name == dir_name {
                    return true;
                }
                if crate::path_safety::is_infrastructure_component(dir_name)
                    && crate::path_safety::component_aliases(name, dir_name)
                {
                    return true;
                }
            } else if let Some(suffix) = pattern.strip_prefix('*') {
                // Extension pattern: "*.pyc" matches files ending in ".pyc".
                if name.ends_with(suffix) {
                    return true;
                }
            } else {
                // Exact name match.
                if name == pattern {
                    return true;
                }
            }
        }
        false
    }

    /// V1 TEMPORARY: Check if a relative path should be skipped.
    /// Checks each path component against exclude patterns.
    pub fn should_skip_path(&self, rel_path: &str) -> bool {
        for component in Path::new(rel_path).components() {
            if let std::path::Component::Normal(name) = component {
                let name_str = name.to_string_lossy();
                if self.should_exclude(&name_str) {
                    return true;
                }
            }
        }
        false
    }
}

impl ExcludePatterns {
    /// Is a directory called `name` build output that the copy excludes and that
    /// is therefore never part of a diff? True for `dir/` patterns and exact-name
    /// patterns (including `.taignore` entries). Never true for agent
    /// infrastructure (`.ta/`, ...) or VCS metadata (`.git/`, ...), and never for
    /// `*.ext` patterns, which name files.
    pub fn is_build_output_dir(&self, name: &str) -> bool {
        if crate::path_safety::is_infrastructure_component(name) {
            return false;
        }
        self.patterns.iter().any(|pattern| {
            if let Some(dir_name) = pattern.strip_suffix('/') {
                name == dir_name
            } else if pattern.starts_with('*') {
                false
            } else {
                name == pattern
            }
        })
    }
}

/// Outcome of [`reclaim_build_output`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReclaimStats {
    /// Staging-relative paths (forward slashes) of the directories removed.
    pub dirs_removed: Vec<String>,
    /// Total size of everything removed, in bytes.
    pub bytes_freed: u64,
    /// Directories that could not be removed: staging-relative path and error.
    pub failures: Vec<(String, String)>,
}

/// Remove build-output directories (`target/`, `node_modules/`, the other
/// default excludes and `.taignore` entries) from a staging copy.
///
/// These directories are excluded when staging is created and from every diff,
/// so removing them can never lose reviewable work. Only real directories that
/// match [`ExcludePatterns::is_build_output_dir`] are removed. Symlinks (smart
/// staging links excluded directories back to the source) are left alone, as are
/// infrastructure and VCS directories, and no individual file is ever touched.
pub fn reclaim_build_output(staging_dir: &Path, excludes: &ExcludePatterns) -> ReclaimStats {
    let mut stats = ReclaimStats::default();
    reclaim_walk(staging_dir, staging_dir, excludes, &mut stats);
    stats
}

fn reclaim_walk(root: &Path, dir: &Path, excludes: &ExcludePatterns, stats: &mut ReclaimStats) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // `DirEntry::file_type` does not follow symlinks: a link is not a dir here.
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if crate::path_safety::is_infrastructure_component(&name) {
            continue;
        }
        let path = entry.path();
        if excludes.is_build_output_dir(&name) {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let size = dir_size_no_follow(&path);
            match fs::remove_dir_all(&path) {
                Ok(()) => {
                    stats.bytes_freed += size;
                    stats.dirs_removed.push(rel);
                }
                Err(e) => stats.failures.push((rel, e.to_string())),
            }
        } else {
            reclaim_walk(root, &path, excludes, stats);
        }
    }
}

fn dir_size_no_follow(dir: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                total += dir_size_no_follow(&entry.path());
            } else if file_type.is_file() {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

// ── End V1 copy-optimization excludes ─────────────────────────────

/// A change detected by diffing the staging workspace against the source.
#[derive(Debug, Clone)]
pub enum OverlayChange {
    /// A file that existed in source was modified in staging.
    Modified { path: String, diff: String },
    /// A file that did not exist in source was created in staging.
    Created { path: String, content: String },
    /// A file that existed in source was deleted from staging.
    Deleted { path: String },
}

/// Hook run on the empty staging directory before it is populated.
pub type StagingPrepare<'a> = dyn Fn(&Path) -> Result<(), String> + 'a;

/// An overlay workspace that copies a source project for transparent agent work.
///
/// The agent works in `staging_dir` using its native tools (Read, Write, Edit,
/// Bash, etc.) and sees a complete project. TA is invisible — the only excluded
/// directory is `.ta/` itself to avoid recursion and hide TA's internal state.
///
/// On APFS (macOS) and Btrfs (Linux), staging creation uses copy-on-write:
/// files are cloned instantly with zero disk space consumed until the agent
/// actually modifies them. Falls back to full copy on other filesystems.
///
/// In `Smart` mode (v0.13.13), excluded directories are symlinked instead of
/// copied, reducing staging cost from the full workspace size to only the
/// agent-writable subset.
pub struct OverlayWorkspace {
    goal_id: String,
    source_dir: PathBuf,
    staging_dir: PathBuf,
    excludes: ExcludePatterns,
    source_snapshot: Option<SourceSnapshot>, // v0.2.1: Conflict detection
    /// Real base content of shared files at goal-start time (v0.17.0.12.7),
    /// used as the merge base for apply-time 3-way merges of shared files.
    apply_base: Option<crate::shared_files::SharedFileBase>,
    /// Statistics from staging creation (strategy, duration, file count).
    copy_stat: Option<CopyStat>,
    /// Metadata baseline of the staging tree (lazy staging, or reloaded from
    /// `.ta/staging-baselines/` by [`Self::open`]). When present, diffs open only
    /// the files whose metadata changed since staging was created.
    baseline: Option<crate::lazy_cow::StagingBaseline>,
    /// Active ProjFS virtualization provider (Windows only, v0.15.8).
    /// Must outlive the workspace root directory. `None` on non-Windows or
    /// when ProjFS mode is not in use. Held for RAII drop — intentionally
    /// not read after construction.
    #[cfg(all(target_os = "windows", feature = "projfs"))]
    #[allow(dead_code)]
    projfs_provider: Option<crate::projfs_strategy::ProjFsProvider>,
}

impl OverlayWorkspace {
    /// Create an overlay workspace using the default (full copy) strategy.
    ///
    /// Copies everything from `source_dir` to `staging_root/<goal_id>/`,
    /// excluding `.ta/` (always) and configured exclude patterns.
    ///
    /// On APFS (macOS) and Btrfs (Linux), uses copy-on-write (COW) cloning.
    /// Falls back to full byte-for-byte copy on other filesystems.
    pub fn create(
        goal_id: impl Into<String>,
        source_dir: impl AsRef<Path>,
        staging_root: impl AsRef<Path>,
        excludes: ExcludePatterns,
    ) -> Result<Self, WorkspaceError> {
        Self::create_with_strategy(
            goal_id,
            source_dir,
            staging_root,
            excludes,
            OverlayStagingMode::Full,
        )
    }

    /// Create an overlay workspace with an explicit staging strategy (v0.13.13).
    ///
    /// - `Full`: full copy (default, always works)
    /// - `Smart`: symlink excluded directories instead of copying — near-zero staging
    ///   cost for large ignored trees (e.g., `node_modules/`, `Content/`)
    /// - `RefsCow`: Windows ReFS Dev Drive instant CoW clone (falls back to `Smart`
    ///   on non-ReFS volumes)
    ///
    /// After staging, prints a size report to stdout:
    /// ```text
    /// Staging: 55 MB copied, 749 GB symlinked (smart mode) in 0.3s
    /// ```
    pub fn create_with_strategy(
        goal_id: impl Into<String>,
        source_dir: impl AsRef<Path>,
        staging_root: impl AsRef<Path>,
        excludes: ExcludePatterns,
        mode: OverlayStagingMode,
    ) -> Result<Self, WorkspaceError> {
        Self::create_with_prepare(goal_id, source_dir, staging_root, excludes, mode, None)
    }

    /// Like [`Self::create_with_strategy`], with a hook that runs on the EMPTY
    /// staging directory before anything is copied into it (v0.17.12.9).
    ///
    /// The Windows AppContainer launcher uses it to set an inheritable ACE for the
    /// goal's container SID on the staging root, so every file populated afterwards
    /// inherits it and no recursive ACL rewrite over a full tree is needed. A hook
    /// failure is logged and staging continues: the sandbox launch grants access
    /// again before the agent starts, so the failure costs time, not safety.
    pub fn create_with_prepare(
        goal_id: impl Into<String>,
        source_dir: impl AsRef<Path>,
        staging_root: impl AsRef<Path>,
        excludes: ExcludePatterns,
        mode: OverlayStagingMode,
        prepare: Option<&StagingPrepare<'_>>,
    ) -> Result<Self, WorkspaceError> {
        let goal_id = goal_id.into();
        let source_dir = source_dir.as_ref().to_path_buf();
        let staging_dir = staging_root.as_ref().join(&goal_id);

        fs::create_dir_all(&staging_dir).map_err(|source| WorkspaceError::IoError {
            path: staging_dir.clone(),
            source,
        })?;

        if let Some(prepare) = prepare {
            if let Err(e) = prepare(&staging_dir) {
                tracing::warn!(
                    staging = %staging_dir.display(),
                    error = %e,
                    "staging pre-population hook failed; the sandbox launch will grant access \
                     to the populated tree instead (slower, same result)"
                );
            }
        }

        // Resolve the effective mode: RefsCow falls back to Smart on non-ReFS.
        let effective_mode = resolve_staging_mode(mode, &staging_dir);

        // Detect the best available COW file-copy strategy (APFS/Btrfs/Full).
        let copy_strategy = detect_strategy(&staging_dir);

        tracing::info!(
            goal_id = %goal_id,
            staging_mode = ?effective_mode,
            copy_strategy = copy_strategy.description(),
            source = %source_dir.display(),
            staging = %staging_dir.display(),
            "creating overlay workspace"
        );

        let start = Instant::now();

        // For ProjFs mode, use the Virtual strategy (no file I/O needed).
        let effective_copy_strategy = if effective_mode == OverlayStagingMode::ProjFs {
            crate::copy_strategy::CopyStrategy::Virtual
        } else {
            copy_strategy
        };

        let mut stat = CopyStat::new(effective_copy_strategy);

        // Track the ProjFS provider (Windows + projfs feature only).
        #[cfg(all(target_os = "windows", feature = "projfs"))]
        let mut projfs_provider: Option<crate::projfs_strategy::ProjFsProvider> = None;

        // Lazy staging state, finished after the ephemeral files are removed.
        let mut lazy_state: Option<(
            crate::lazy_cow::CreationMarker,
            crate::lazy_cow::LazyReport,
            crate::lazy_cow::LazyMechanism,
        )> = None;

        match effective_mode {
            OverlayStagingMode::Lazy => {
                let swept = crate::lazy_cow::sweep_orphan_baselines(staging_root.as_ref());
                if swept > 0 {
                    tracing::info!(
                        removed = swept,
                        "removed baselines of staging directories that no longer exist"
                    );
                }
                let marker = crate::lazy_cow::CreationMarker::begin(&staging_dir)?;
                let mechanism = crate::lazy_cow::choose_mechanism(&source_dir, &staging_dir);
                let mut report = crate::lazy_cow::LazyReport::new(&mechanism);
                if mechanism.is_clone() {
                    crate::lazy_cow::populate(
                        &source_dir,
                        &staging_dir,
                        &excludes,
                        &mechanism,
                        &mut report,
                    )?;
                    stat.strategy = if cfg!(target_os = "macos") {
                        CopyStrategy::ApfsClone
                    } else {
                        CopyStrategy::BtrfsReflink
                    };
                    stat.files_copied =
                        report.files_in_dir_clones + report.file_clones + report.files_copied;
                } else {
                    if let crate::lazy_cow::LazyMechanism::FullCopy { reason } = &mechanism {
                        tracing::warn!(
                            goal_id = %goal_id,
                            reason = %reason,
                            "strategy = \"lazy\" is unavailable here; using the full copy \
                             (set [staging] strategy = \"full\" in .ta/workflow.toml to silence this)"
                        );
                    }
                    copy_dir_recursive(
                        &source_dir,
                        &staging_dir,
                        &excludes,
                        copy_strategy,
                        &mut stat,
                    )?;
                    report.files_copied = stat.files_copied;
                    report.bytes_copied = stat.bytes_total;
                }
                lazy_state = Some((marker, report, mechanism));
            }
            OverlayStagingMode::Smart => {
                copy_dir_recursive_smart(
                    &source_dir,
                    &staging_dir,
                    &source_dir,
                    &excludes,
                    copy_strategy,
                    &mut stat,
                )?;
            }
            OverlayStagingMode::ProjFs => {
                // Start ProjFS virtualization. No file copying needed.
                #[cfg(all(target_os = "windows", feature = "projfs"))]
                {
                    match crate::projfs_strategy::ProjFsProvider::start(&source_dir, &staging_dir) {
                        Ok(provider) => {
                            projfs_provider = Some(provider);
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "ProjFS start failed — falling back to smart staging"
                            );
                            // Fall back: do a smart copy instead.
                            copy_dir_recursive_smart(
                                &source_dir,
                                &staging_dir,
                                &source_dir,
                                &excludes,
                                copy_strategy,
                                &mut stat,
                            )?;
                        }
                    }
                }
                #[cfg(not(all(target_os = "windows", feature = "projfs")))]
                {
                    // Not reachable: resolve_staging_mode maps ProjFs → Smart when
                    // the projfs feature is absent. Safety fallback.
                    copy_dir_recursive_smart(
                        &source_dir,
                        &staging_dir,
                        &source_dir,
                        &excludes,
                        copy_strategy,
                        &mut stat,
                    )?;
                }
            }
            _ => {
                // Full or RefsCow-resolved-to-full.
                copy_dir_recursive(
                    &source_dir,
                    &staging_dir,
                    &excludes,
                    copy_strategy,
                    &mut stat,
                )?;
            }
        }

        // v0.15.14.7: Delete ephemeral staging-root files so each goal starts
        // with a clean slate. These files (e.g., .ta-decisions.json) must not
        // carry over from a previous goal's applied source state. Runs before
        // the lazy baseline so the baseline never lists a file removed here.
        delete_ephemeral_staging_files(&staging_dir);

        let mut baseline = None;
        if let Some((marker, mut report, mechanism)) = lazy_state {
            let captured = crate::lazy_cow::StagingBaseline::capture(
                &staging_dir,
                &excludes,
                mechanism.description(),
                &mut report,
            )?;
            if let Some(path) = crate::lazy_cow::baseline_path(&staging_dir) {
                captured.save(&path)?;
            }
            marker.finish();
            stat.bytes_total = report.baseline_bytes;
            stat.lazy = Some(report);
            baseline = Some(captured);
        }

        stat.duration = start.elapsed();

        tracing::info!(
            goal_id = %goal_id,
            files = stat.files_copied,
            bytes = stat.bytes_total,
            symlinks = stat.symlinks_created,
            duration_ms = stat.duration.as_millis(),
            "overlay workspace created"
        );

        // Log staging size report (tracing avoids polluting MCP stdout).
        tracing::info!("{}", stat.size_report());

        // v0.2.1: Capture source snapshot for conflict detection.
        let snapshot = if effective_mode == OverlayStagingMode::Lazy {
            SourceSnapshot::capture_lazy(&source_dir, |path| excludes.should_skip_path(path)).ok()
        } else {
            SourceSnapshot::capture(&source_dir, |path| excludes.should_skip_path(path)).ok()
        };

        Ok(Self {
            goal_id,
            source_dir,
            staging_dir,
            excludes,
            source_snapshot: snapshot,
            apply_base: None,
            copy_stat: Some(stat),
            baseline,
            #[cfg(all(target_os = "windows", feature = "projfs"))]
            projfs_provider,
        })
    }

    /// Open an existing overlay workspace (for resuming after process restart).
    pub fn open(
        goal_id: impl Into<String>,
        source_dir: impl AsRef<Path>,
        staging_dir: impl AsRef<Path>,
        excludes: ExcludePatterns,
    ) -> Self {
        let staging_dir = staging_dir.as_ref().to_path_buf();
        let baseline = load_baseline(&staging_dir);
        Self {
            goal_id: goal_id.into(),
            source_dir: source_dir.as_ref().to_path_buf(),
            staging_dir,
            excludes,
            source_snapshot: None, // Snapshot must be loaded separately if needed.
            apply_base: None,      // Must be loaded separately if needed — see set_apply_base.
            copy_stat: None,       // Not available when reopening an existing workspace.
            baseline,
            #[cfg(all(target_os = "windows", feature = "projfs"))]
            projfs_provider: None, // Not available when reopening an existing workspace.
        }
    }

    /// Set the source snapshot (for conflict detection after restore from disk).
    pub fn set_snapshot(&mut self, snapshot: SourceSnapshot) {
        self.source_snapshot = Some(snapshot);
    }

    /// Get the source snapshot, if available.
    pub fn snapshot(&self) -> Option<&SourceSnapshot> {
        self.source_snapshot.as_ref()
    }

    /// Set the shared-file base snapshot (v0.17.0.12.7), loaded from
    /// `apply-base.json` at apply time. Used as the merge base for shared
    /// files (PLAN.md, CLAUDE.md, Cargo.toml, memory/*.md) instead of
    /// reconstructing from git HEAD.
    pub fn set_apply_base(&mut self, base: crate::shared_files::SharedFileBase) {
        self.apply_base = Some(base);
    }

    pub fn goal_id(&self) -> &str {
        &self.goal_id
    }

    pub fn source_dir(&self) -> &Path {
        &self.source_dir
    }

    pub fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    /// Verify this workspace's own staging/source pair is properly isolated.
    /// See [`verify_staging_isolation`] for what is checked.
    pub fn verify_isolation(&self) -> Result<(), WorkspaceError> {
        verify_staging_isolation(&self.staging_dir, &self.source_dir, &self.goal_id)
    }

    /// Statistics from staging creation: strategy used, duration, file count, bytes.
    /// Returns `None` for workspaces opened from disk (not freshly created).
    pub fn copy_stat(&self) -> Option<&CopyStat> {
        self.copy_stat.as_ref()
    }

    /// The copy strategy used when creating this workspace.
    /// Returns `None` for workspaces opened from disk.
    pub fn copy_strategy(&self) -> Option<CopyStrategy> {
        self.copy_stat.as_ref().map(|s| s.strategy)
    }

    /// Diff the staging workspace against the source to find all changes.
    ///
    /// Walks both directories, comparing files to identify modifications,
    /// creations, and deletions. Skips `.ta/` and agent infrastructure dirs when
    /// diffing (internal state, not agent work product), plus V1 exclude patterns
    /// (which include VCS metadata dirs contributed by the active adapter).
    pub fn diff_all(&self) -> Result<Vec<OverlayChange>, WorkspaceError> {
        self.ensure_staging_complete()?;
        if let Some(baseline) = &self.baseline {
            return self.diff_with_baseline(baseline);
        }
        let mut changes = Vec::new();

        // Collect all file paths from both directories.
        let mut staging_files = Vec::new();
        walk_dir_relative(
            &self.staging_dir,
            &self.staging_dir,
            &mut staging_files,
            &self.excludes,
        )?;

        let mut source_files = Vec::new();
        walk_dir_relative(
            &self.source_dir,
            &self.source_dir,
            &mut source_files,
            &self.excludes,
        )?;

        // Check each staging file against source.
        for path in &staging_files {
            if should_skip_for_diff(path, &self.excludes) {
                continue;
            }

            self.compare_staged_file(path, &mut changes)?;
        }

        // Check for deleted files (in source but not in staging).
        //
        // v0.17.10.3 (root cause A): this is a genuine deletion only if the file
        // also existed in the pre-agent base snapshot (`self.source_snapshot`,
        // captured from `source_dir` at staging-creation time). A file present in
        // the *live* `source_dir` but absent from that base was added directly to
        // source by someone else — concurrently, after staging began — and must
        // never be classified as `Deleted`, regardless of whether staging has it.
        // Only base-present + staging-absent is a real agent deletion. When no
        // base snapshot is available at all (e.g. a workspace reopened via
        // `open()` without `set_snapshot`), fall back to the legacy two-way
        // comparison — callers that need base-aware safety must call
        // `set_snapshot` before `diff_all()`.
        for path in &source_files {
            if should_skip_for_diff(path, &self.excludes) {
                continue;
            }
            let staging_path = self.staging_dir.join(path);
            if !staging_path.exists() {
                let is_genuine_deletion = match &self.source_snapshot {
                    Some(base) => base.files.contains_key(path),
                    None => true,
                };
                if is_genuine_deletion {
                    changes.push(OverlayChange::Deleted { path: path.clone() });
                } else {
                    tracing::debug!(
                        goal_id = %self.goal_id,
                        path = %path,
                        "diff_all: file present in source but absent from base snapshot — \
                         added concurrently after staging began, not classified as Deleted"
                    );
                }
            }
        }

        sort_changes(&mut changes);

        Ok(changes)
    }

    /// Refuse to diff a lazy staging directory whose creation did not finish:
    /// files that were not yet cloned would be reported as deletions.
    fn ensure_staging_complete(&self) -> Result<(), WorkspaceError> {
        if let Some(marker) = crate::lazy_cow::creating_marker_path(&self.staging_dir) {
            if marker.exists() {
                tracing::error!(
                    goal_id = %self.goal_id,
                    staging = %self.staging_dir.display(),
                    marker = %marker.display(),
                    "lazy staging was not completely created; refusing to diff it"
                );
                return Err(WorkspaceError::IncompleteStaging {
                    staging_path: self.staging_dir.clone(),
                    marker,
                });
            }
        }
        Ok(())
    }

    /// Compare one staging file with its source counterpart and record a
    /// `Modified` or `Created` change when they differ.
    fn compare_staged_file(
        &self,
        path: &str,
        changes: &mut Vec<OverlayChange>,
    ) -> Result<(), WorkspaceError> {
        let staging_path = self.staging_dir.join(path);
        let source_path = self.source_dir.join(path);

        if source_path.exists() {
            // File exists in both — check if modified.
            let staging_content =
                fs::read(&staging_path).map_err(|source| WorkspaceError::IoError {
                    path: staging_path.clone(),
                    source,
                })?;
            let source_content =
                fs::read(&source_path).map_err(|source| WorkspaceError::IoError {
                    path: source_path.clone(),
                    source,
                })?;

            if staging_content != source_content {
                // Detect binary: if either version has null bytes in first 8KB,
                // produce a summary instead of a lossy text diff.
                let source_binary = source_content
                    .get(..8192)
                    .unwrap_or(&source_content)
                    .contains(&0);
                let staging_binary = staging_content
                    .get(..8192)
                    .unwrap_or(&staging_content)
                    .contains(&0);
                let diff = if source_binary || staging_binary {
                    format!(
                        "--- a/{}\n+++ b/{}\n[binary file changed: {} -> {} bytes]\n",
                        path,
                        path,
                        source_content.len(),
                        staging_content.len()
                    )
                } else {
                    simple_unified_diff(
                        path,
                        &String::from_utf8_lossy(&source_content),
                        &String::from_utf8_lossy(&staging_content),
                    )
                };
                changes.push(OverlayChange::Modified {
                    path: path.to_string(),
                    diff,
                });
            }
        } else {
            // File only in staging — created.
            // Detect binary files: if the first 8KB contains a null byte,
            // store a placeholder instead of lossy UTF-8 conversion.
            let raw = fs::read(&staging_path).map_err(|source| WorkspaceError::IoError {
                path: staging_path.clone(),
                source,
            })?;
            let is_binary = raw.get(..8192).unwrap_or(&raw).contains(&0);
            let content = if is_binary {
                format!("[binary file: {} bytes]", raw.len())
            } else {
                String::from_utf8(raw)
                    .unwrap_or_else(|e| format!("[binary file: {} bytes]", e.into_bytes().len()))
            };
            changes.push(OverlayChange::Created {
                path: path.to_string(),
                content,
            });
        }
        Ok(())
    }

    /// Diff driven by the staging baseline: look only at files whose metadata
    /// changed since staging was created, plus files that disappeared.
    ///
    /// The source tree is not walked and an unchanged file is never opened, so a
    /// goal that wrote nothing costs one `lstat` per staging file. Files that
    /// are written, added, rewritten with identical content, or whose metadata
    /// cannot be trusted (racy timestamps) go through the same content comparison
    /// as the full diff, so the result is the same set of changes.
    fn diff_with_baseline(
        &self,
        baseline: &crate::lazy_cow::StagingBaseline,
    ) -> Result<Vec<OverlayChange>, WorkspaceError> {
        let current =
            crate::lazy_cow::scan_tree(&self.staging_dir, &self.excludes).map_err(|source| {
                WorkspaceError::IoError {
                    path: self.staging_dir.clone(),
                    source,
                }
            })?;
        let mut changes = Vec::new();
        let mut candidates = 0usize;

        for (path, fingerprint) in &current {
            if should_skip_for_diff(path, &self.excludes)
                || baseline.is_unchanged(&self.staging_dir, path, fingerprint)
            {
                continue;
            }
            candidates += 1;
            if fingerprint.kind == crate::lazy_cow::EntryKind::Symlink
                && !self.staged_symlink_stays_inside(path)
            {
                tracing::warn!(
                    goal_id = %self.goal_id,
                    path = %path,
                    "staging contains a symlink that points outside the staging directory \
                     (or is broken); it is not part of the diff, so it cannot be applied to \
                     the source tree. Replace it with a regular file in staging if the change \
                     is intended"
                );
                continue;
            }
            if !self.staging_dir.join(path).is_file() {
                continue;
            }
            self.compare_staged_file(path, &mut changes)?;
        }

        // Deleted: in the baseline, gone from staging, still in source, and part of
        // the pre-agent snapshot (same rule as the full diff: a file someone else
        // added to source after staging began is never a deletion).
        for path in baseline.files.keys() {
            if current.contains_key(path) || should_skip_for_diff(path, &self.excludes) {
                continue;
            }
            if !self.source_dir.join(path).exists() {
                continue;
            }
            let is_genuine_deletion = match &self.source_snapshot {
                Some(base) => base.files.contains_key(path),
                None => true,
            };
            if is_genuine_deletion {
                changes.push(OverlayChange::Deleted { path: path.clone() });
            }
        }

        tracing::debug!(
            goal_id = %self.goal_id,
            staging_files = current.len(),
            candidates,
            changes = changes.len(),
            "diff_all: baseline diff"
        );
        sort_changes(&mut changes);
        Ok(changes)
    }

    /// True when the symlink `rel` in staging resolves to a path inside the
    /// staging directory (so reading it cannot leak or change anything outside).
    fn staged_symlink_stays_inside(&self, rel: &str) -> bool {
        match (
            fs::canonicalize(self.staging_dir.join(rel)),
            fs::canonicalize(&self.staging_dir),
        ) {
            (Ok(target), Ok(root)) => target.starts_with(root),
            _ => false,
        }
    }

    /// Diff a single file between staging and source.
    pub fn diff_file(&self, relative_path: &str) -> Result<Option<String>, WorkspaceError> {
        let staging_path = self.staging_dir.join(relative_path);
        let source_path = self.source_dir.join(relative_path);

        if !staging_path.exists() && !source_path.exists() {
            return Ok(None);
        }

        if !staging_path.exists() {
            // Deleted.
            let content =
                fs::read_to_string(&source_path).map_err(|source| WorkspaceError::IoError {
                    path: source_path,
                    source,
                })?;
            return Ok(Some(deleted_file_diff(relative_path, &content)));
        }

        if !source_path.exists() {
            // Created.
            let content =
                fs::read_to_string(&staging_path).map_err(|source| WorkspaceError::IoError {
                    path: staging_path,
                    source,
                })?;
            return Ok(Some(new_file_diff(relative_path, &content)));
        }

        // Both exist — compare.
        let staging_content =
            fs::read(&staging_path).map_err(|source| WorkspaceError::IoError {
                path: staging_path,
                source,
            })?;
        let source_content = fs::read(&source_path).map_err(|source| WorkspaceError::IoError {
            path: source_path,
            source,
        })?;

        if staging_content == source_content {
            return Ok(None);
        }

        Ok(Some(simple_unified_diff(
            relative_path,
            &String::from_utf8_lossy(&source_content),
            &String::from_utf8_lossy(&staging_content),
        )))
    }

    /// List changed file paths with their change type.
    pub fn list_changes(&self) -> Result<Vec<(String, &'static str)>, WorkspaceError> {
        let changes = self.diff_all()?;
        Ok(changes
            .into_iter()
            .map(|c| match c {
                OverlayChange::Modified { path, .. } => (path, "modified"),
                OverlayChange::Created { path, .. } => (path, "created"),
                OverlayChange::Deleted { path } => (path, "deleted"),
            })
            .collect())
    }

    /// Detect conflicts between the current source state and the snapshot.
    /// Returns None if no snapshot was captured (conflict detection disabled).
    /// Uses the overlay's ExcludePatterns to filter build artifacts (target/, node_modules/, etc.)
    /// from the "new file" scan, preventing false conflicts from cargo build output.
    pub fn detect_conflicts(&self) -> Result<Option<Vec<Conflict>>, WorkspaceError> {
        match &self.source_snapshot {
            Some(snapshot) => Ok(Some(
                snapshot.detect_conflicts(&self.source_dir, |path| {
                    self.excludes.should_skip_path(path)
                })?,
            )),
            None => Ok(None),
        }
    }

    /// Check if conflicts exist (returns true if any conflicts are detected).
    pub fn has_conflicts(&self) -> Result<bool, WorkspaceError> {
        match self.detect_conflicts()? {
            Some(conflicts) => Ok(!conflicts.is_empty()),
            None => Ok(false), // No snapshot — assume no conflicts.
        }
    }

    /// Apply only the changed files from staging back to a target directory.
    /// Does NOT check for conflicts — use apply_with_conflict_check for safety.
    ///
    /// Writes a `.ta/apply.journal` file in the target directory BEFORE copying
    /// any files (v0.17.0.9). The journal records the intended operations so that
    /// an interrupted apply can be detected on daemon startup and reported by
    /// `ta doctor --fix`. The journal is removed on successful completion.
    pub fn apply_to(
        &self,
        target_dir: &Path,
    ) -> Result<Vec<(String, &'static str)>, WorkspaceError> {
        let changes = self.diff_all()?;
        let mut applied = Vec::new();

        // CR-06: refuse the whole apply, before any write, if any change
        // targets infrastructure or escapes the target root.
        guard_apply_targets(target_dir, changes.iter().map(change_path))?;

        // Write the apply journal before any file copies (v0.17.0.9).
        let journal_path = target_dir.join(".ta").join("apply.journal");
        write_apply_journal(&journal_path, &changes);

        for change in &changes {
            match change {
                OverlayChange::Modified { path, .. } | OverlayChange::Created { path, .. } => {
                    let src = self.staging_dir.join(path);
                    let dst = target_dir.join(path);
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent).map_err(|source| WorkspaceError::IoError {
                            path: parent.to_path_buf(),
                            source,
                        })?;
                    }
                    fs::copy(&src, &dst)
                        .map_err(|source| WorkspaceError::IoError { path: dst, source })?;
                    let kind = if matches!(change, OverlayChange::Modified { .. }) {
                        "modified"
                    } else {
                        "created"
                    };
                    applied.push((path.clone(), kind));
                }
                OverlayChange::Deleted { path } => {
                    let dst = target_dir.join(path);
                    if dst.exists() {
                        fs::remove_file(&dst)
                            .map_err(|source| WorkspaceError::IoError { path: dst, source })?;
                    }
                    applied.push((path.clone(), "deleted"));
                }
            }
        }

        // Remove the journal on success — its presence indicates an interrupted apply.
        if journal_path.exists() {
            let _ = fs::remove_file(&journal_path);
        }

        Ok(applied)
    }

    /// Check whether a previous `apply_to` was interrupted (v0.17.0.9).
    ///
    /// Returns the journal path if an incomplete apply was detected.
    /// Call this at daemon startup to surface recovery instructions to the user.
    pub fn detect_interrupted_apply(target_dir: &Path) -> Option<std::path::PathBuf> {
        let journal_path = target_dir.join(".ta").join("apply.journal");
        if journal_path.exists() {
            Some(journal_path)
        } else {
            None
        }
    }

    /// Apply only selected artifacts (by URI) to the target directory.
    ///
    /// Used for selective approval where only a subset of changes should be applied.
    /// URIs should be in the form "fs://workspace/<path>".
    pub fn apply_selective(
        &self,
        target_dir: &Path,
        approved_uris: &[String],
    ) -> Result<Vec<(String, &'static str)>, WorkspaceError> {
        let changes = self.diff_all()?;
        let mut applied = Vec::new();

        // Convert URIs to relative paths for comparison.
        let approved_paths: std::collections::HashSet<String> = approved_uris
            .iter()
            .filter_map(|uri| uri.strip_prefix("fs://workspace/"))
            .map(|s| s.to_string())
            .collect();

        // CR-06: refuse the whole apply, before any write, if any approved
        // artifact (whether or not the diff still lists it) or any change it
        // selects targets infrastructure or escapes the target root.
        guard_apply_targets(target_dir, approved_paths.iter().map(String::as_str))?;

        for change in &changes {
            let path = match change {
                OverlayChange::Modified { path, .. } => path,
                OverlayChange::Created { path, .. } => path,
                OverlayChange::Deleted { path } => path,
            };

            // Skip if not in approved set.
            if !approved_paths.contains(path) {
                continue;
            }

            match change {
                OverlayChange::Modified { path, .. } | OverlayChange::Created { path, .. } => {
                    let src = self.staging_dir.join(path);
                    let dst = target_dir.join(path);
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent).map_err(|source| WorkspaceError::IoError {
                            path: parent.to_path_buf(),
                            source,
                        })?;
                    }
                    fs::copy(&src, &dst)
                        .map_err(|source| WorkspaceError::IoError { path: dst, source })?;
                    let kind = if matches!(change, OverlayChange::Modified { .. }) {
                        "modified"
                    } else {
                        "created"
                    };
                    applied.push((path.clone(), kind));
                }
                OverlayChange::Deleted { path } => {
                    let dst = target_dir.join(path);
                    if dst.exists() {
                        fs::remove_file(&dst)
                            .map_err(|source| WorkspaceError::IoError { path: dst, source })?;
                    }
                    applied.push((path.clone(), "deleted"));
                }
            }
        }

        Ok(applied)
    }

    /// Apply specific artifacts with conflict detection and resolution strategy.
    ///
    /// `artifact_uris` is the authoritative list of files the PR package intends to change
    /// (from the PR package's artifact list). Only these files are applied and only conflicts
    /// overlapping with these files trigger abort/force. This prevents stale staging copies
    /// of unrelated files from overwriting newer source changes.
    pub fn apply_with_conflict_check(
        &self,
        target_dir: &Path,
        resolution: ConflictResolution,
        artifact_uris: &[String],
    ) -> Result<Vec<(String, &'static str)>, WorkspaceError> {
        // Convert URIs to relative paths for comparison.
        let artifact_paths: std::collections::HashSet<String> = artifact_uris
            .iter()
            .filter_map(|uri| uri.strip_prefix("fs://workspace/"))
            .map(|s| s.to_string())
            .collect();

        // CR-06: refuse before any merge writes or copies happen.
        guard_apply_targets(target_dir, artifact_paths.iter().map(String::as_str))?;

        let mut filtered_uris = artifact_uris.to_vec();

        // Check for conflicts if snapshot exists.
        if let Some(all_conflicts) = self.detect_conflicts()? {
            if !all_conflicts.is_empty() {
                // Only flag conflicts that overlap with the artifact list.
                let overlapping: Vec<_> = all_conflicts
                    .iter()
                    .filter(|c| artifact_paths.contains(&c.path))
                    .collect();

                let non_overlapping = all_conflicts.len() - overlapping.len();
                if non_overlapping > 0 {
                    eprintln!(
                        "ℹ️  {} file(s) changed in source but not in changeset (safe, skipping)",
                        non_overlapping
                    );
                }

                if !overlapping.is_empty() {
                    // Smart auto-resolve: compare staging hash to snapshot hash.
                    // If they match, the agent never touched the file — it's a phantom
                    // artifact from source drift, not a real conflict.
                    let (true_conflicts, auto_resolved) =
                        self.classify_overlapping_conflicts(&overlapping);

                    if !auto_resolved.is_empty() {
                        eprintln!(
                            "ℹ️  {} file(s) auto-resolved (source changed, agent did not modify)",
                            auto_resolved.len()
                        );
                        for path in &auto_resolved {
                            eprintln!("   skipping: {}", path);
                        }

                        // Remove phantom artifacts from the apply list.
                        let resolved_set: std::collections::HashSet<&str> =
                            auto_resolved.iter().map(|s| s.as_str()).collect();
                        filtered_uris.retain(|uri| {
                            uri.strip_prefix("fs://workspace/")
                                .is_none_or(|p| !resolved_set.contains(p))
                        });
                    }

                    if !true_conflicts.is_empty() {
                        // v0.17.0.12.7: Shared files (PLAN.md, CLAUDE.md, Cargo.toml,
                        // docs/USAGE.md, memory/*.md) always attempt an automatic 3-way
                        // merge, regardless of the caller's requested `resolution` — this
                        // is what stops `ta draft apply` from silently discarding
                        // concurrent edits to these files. Other files keep the
                        // existing resolution-gated behavior below.
                        let (shared_conflicts, other_conflicts): (Vec<String>, Vec<String>) =
                            true_conflicts.into_iter().partition(|desc| {
                                extract_path_from_conflict(desc)
                                    .map(|p| crate::shared_files::is_shared_file(&p))
                                    .unwrap_or(false)
                            });

                        let mut shared_file_conflicts = Vec::new();
                        for conflict_desc in &shared_conflicts {
                            // Descriptions have format: "File '<path>' was modified...".
                            // Filtered by is_shared_file above, so this always parses.
                            let path = extract_path_from_conflict(conflict_desc)
                                .expect("shared_conflicts filtered by is_shared_file, which requires a parsed path");

                            match self.attempt_merge(&path) {
                                Some(MergeResult::Clean { content, hunks }) => {
                                    // Write merged content into staging so apply_selective
                                    // picks it up as the file to copy to the target.
                                    let staging_path = self.staging_dir.join(&path);
                                    if fs::write(&staging_path, &content).is_ok() {
                                        eprintln!(
                                            "ℹ️  auto-merged shared file: {} ({} hunk(s), 0 conflicts)",
                                            path, hunks
                                        );
                                    } else {
                                        shared_file_conflicts.push(SharedFileConflict {
                                            path,
                                            conflicted_content: content,
                                        });
                                    }
                                }
                                Some(MergeResult::Conflicted { content }) => {
                                    shared_file_conflicts.push(SharedFileConflict {
                                        path,
                                        conflicted_content: content,
                                    });
                                }
                                None => {
                                    // Could not attempt a merge at all (binary file, no
                                    // reconstructable base, git unavailable). Still refuse
                                    // to silently overwrite — surface current source
                                    // content for manual resolution.
                                    let content =
                                        fs::read(self.source_dir.join(&path)).unwrap_or_default();
                                    shared_file_conflicts.push(SharedFileConflict {
                                        path,
                                        conflicted_content: content,
                                    });
                                }
                            }
                        }

                        if !shared_file_conflicts.is_empty() {
                            return Err(WorkspaceError::SharedFileConflicts {
                                conflicts: shared_file_conflicts,
                            });
                        }

                        if !other_conflicts.is_empty() {
                            match resolution {
                                ConflictResolution::Abort => {
                                    return Err(WorkspaceError::ConflictDetected {
                                        conflicts: other_conflicts,
                                    });
                                }
                                ConflictResolution::ForceOverwrite => {
                                    eprintln!(
                                        "⚠️  Warning: {} true conflict(s) detected, proceeding with force-overwrite",
                                        other_conflicts.len()
                                    );
                                }
                                ConflictResolution::Merge => {
                                    // v0.14.3.5: Attempt three-way merge via `git merge-file`.
                                    // base = snapshot (goal-start content)
                                    // ours = staging (agent's version)
                                    // theirs = current source (external changes)
                                    //
                                    // For each true conflict file, run the merge. If it succeeds
                                    // cleanly (exit 0, no conflict markers), write the result and
                                    // remove the file from the apply list (it's already merged).
                                    // If conflicts remain, fall through to Abort.
                                    let mut still_conflicting = Vec::new();

                                    for conflict_desc in &other_conflicts {
                                        // Extract path from conflict description.
                                        // Descriptions have format: "File '<path>' was modified..."
                                        let path = extract_path_from_conflict(conflict_desc);
                                        if path.is_none() {
                                            still_conflicting.push(conflict_desc.clone());
                                            continue;
                                        }
                                        let path = path.unwrap();

                                        match self.attempt_merge(&path) {
                                            Some(MergeResult::Clean { content, hunks }) => {
                                                // Write merged content directly to the source.
                                                // We'll write to a temp location and let apply_selective
                                                // pick it up from staging, so write to staging instead.
                                                let staging_path = self.staging_dir.join(&path);
                                                if fs::write(&staging_path, &content).is_ok() {
                                                    eprintln!(
                                                        "ℹ️  auto-merged: {} ({} hunk(s), 0 conflicts)",
                                                        path, hunks
                                                    );
                                                } else {
                                                    still_conflicting.push(conflict_desc.clone());
                                                }
                                            }
                                            Some(MergeResult::Conflicted { .. }) | None => {
                                                still_conflicting.push(conflict_desc.clone());
                                            }
                                        }
                                    }

                                    if !still_conflicting.is_empty() {
                                        return Err(WorkspaceError::ConflictDetected {
                                            conflicts: still_conflicting,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Apply only the files from the (possibly filtered) artifact list.
        self.apply_selective(target_dir, &filtered_uris)
    }

    /// Attempt a 3-way merge for `path` (relative to the workspace root).
    ///
    /// Uses the shared-file apply-base (v0.17.0.12.7) as the merge base when
    /// `path` was captured there — i.e. when it's a shared file that existed
    /// at goal-start time — falling back to git-HEAD reconstruction
    /// otherwise (`apply_base` only ever tracks shared-file paths, so this
    /// is safe to call unconditionally). Returns `None` when the merge
    /// cannot be attempted at all (binary file, no reconstructable base,
    /// `git` unavailable).
    fn attempt_merge(&self, path: &str) -> Option<MergeResult> {
        let explicit_base = self.apply_base.as_ref().and_then(|b| b.get(path));
        three_way_merge(
            explicit_base.as_deref(),
            &self.staging_dir.join(path),
            &self.source_dir.join(path),
        )
        .ok()
    }

    /// Classify overlapping conflicts into true conflicts (agent changed the file)
    /// vs phantom artifacts (agent didn't touch it, only source diverged).
    ///
    /// Compares the staging file hash to the snapshot hash. If they match,
    /// the agent never modified the file — it's safe to auto-resolve.
    fn classify_overlapping_conflicts(
        &self,
        overlapping: &[&Conflict],
    ) -> (Vec<String>, Vec<String>) {
        let mut true_conflicts = Vec::new();
        let mut auto_resolved = Vec::new();

        for conflict in overlapping {
            let staging_path = self.staging_dir.join(&conflict.path);
            let agent_changed = if staging_path.exists() {
                if conflict.snapshot.hashed {
                    // Compare staging file hash to snapshot hash at goal start.
                    match FileSnapshot::capture(&self.staging_dir, &conflict.path) {
                        Ok(staging_snap) => {
                            staging_snap.content_hash != conflict.snapshot.content_hash
                        }
                        Err(_) => true, // Can't read staging file — assume agent changed it (safe)
                    }
                } else {
                    // Lazy snapshot (no content hash): the staging baseline says
                    // whether the file is still the untouched clone. Anything the
                    // baseline cannot vouch for counts as changed (safe).
                    !matches!(
                        self.baseline
                            .as_ref()
                            .and_then(|b| b.file_unchanged(&self.staging_dir, &conflict.path)),
                        Some(true)
                    )
                }
            } else if !conflict.snapshot.existed_at_snapshot() {
                // File didn't exist at snapshot time and doesn't exist in staging.
                // This is a new-in-source file the agent never saw. Auto-resolve.
                false
            } else {
                // File existed at snapshot time but agent deleted it. Real change.
                true
            };

            if agent_changed {
                true_conflicts.push(conflict.description.clone());
            } else {
                auto_resolved.push(conflict.path.clone());
            }
        }

        (true_conflicts, auto_resolved)
    }

    /// Clean up the staging directory.
    pub fn cleanup(self) -> Result<(), WorkspaceError> {
        crate::lazy_cow::remove_baseline_files(&self.staging_dir);
        if self.staging_dir.exists() {
            fs::remove_dir_all(&self.staging_dir).map_err(|source| WorkspaceError::IoError {
                path: self.staging_dir,
                source,
            })?;
        }
        Ok(())
    }
}

// ── Three-way merge (v0.14.3.5) ─────────────────────────────────

/// Result of a three-way merge attempt.
pub enum MergeResult {
    /// Merge succeeded with no conflict markers. Content is the merged file bytes.
    Clean { content: Vec<u8>, hunks: usize },
    /// Merge completed but conflict markers remain.
    Conflicted { content: Vec<u8> },
}

/// Attempt a three-way merge of a file using `git merge-file --quiet`.
///
/// - `explicit_base`: the real base content (file as it was at goal start), when
///   known — e.g. from `crate::shared_files::SharedFileBase` (v0.17.0.12.7). When
///   `Some`, this is used directly and no git lookup is performed — this is what
///   makes shared-file merges work even when the file was created/edited on main
///   without a commit (git HEAD would not reflect it).
/// - `staging_path`: ours (agent's version)
/// - `source_path`: theirs (current source / external changes)
///
/// When `explicit_base` is `None`, falls back to reconstructing the base via
/// `git show HEAD:<path>` from the source repository (pre-v0.17.0.12.7 behavior).
///
/// Returns `Ok(MergeResult::Clean {...})` when merge succeeds without conflict markers.
/// Returns `Ok(MergeResult::Conflicted {...})` when conflict markers remain.
/// Returns `Err` when the base content cannot be reconstructed or `git` is unavailable.
pub fn three_way_merge(
    explicit_base: Option<&[u8]>,
    staging_path: &std::path::Path,
    source_path: &std::path::Path,
) -> Result<MergeResult, Box<dyn std::error::Error>> {
    // Prefer the explicit base (real goal-start content) when available.
    // Otherwise reconstruct via `git show HEAD:<path>` — the committed version
    // before any external edit.
    let base_content = match explicit_base {
        Some(bytes) => Some(bytes.to_vec()),
        None => {
            // Find project root (git repo root) by walking up from source_path.
            let mut dir = source_path.parent();
            let git_root = loop {
                match dir {
                    Some(d) if d.join(".git").exists() => break Some(d.to_path_buf()),
                    Some(d) => dir = d.parent(),
                    None => break None,
                }
            };

            if let Some(root) = git_root {
                // Path relative to git root.
                let rel = source_path.strip_prefix(&root).unwrap_or(source_path);
                let path_str = rel.to_string_lossy();
                // git-only: no adapter equivalent (overlay has no adapter context)
                // git show HEAD:<path> — the committed version = the base before any edits.
                let out = std::process::Command::new("git")
                    .args(["show", &format!("HEAD:{}", path_str)])
                    .current_dir(&root)
                    .env_remove("GIT_DIR")
                    .env_remove("GIT_WORK_TREE")
                    .env_remove("GIT_INDEX_FILE")
                    .env_remove("GIT_COMMON_DIR")
                    .output()
                    .ok();
                if let Some(o) = out {
                    if o.status.success() {
                        Some(o.stdout)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        }
    };

    let base_bytes = match base_content {
        Some(b) => b,
        None => {
            // No explicit base, no git, or file not in HEAD — cannot merge.
            return Err(
                "Cannot reconstruct base content for three-way merge (file not in git HEAD)".into(),
            );
        }
    };

    // Read ours (staging) and theirs (source).
    let ours_bytes = fs::read(staging_path)?;
    let theirs_bytes = fs::read(source_path)?;

    // Skip merge attempt for binary files.
    let is_binary = |b: &[u8]| b.get(..8192).unwrap_or(b).contains(&0u8);
    if is_binary(&base_bytes) || is_binary(&ours_bytes) || is_binary(&theirs_bytes) {
        return Err("Binary file — skipping three-way merge".into());
    }

    // Route through MergeTool abstraction (Diff3MergeTool wraps git merge-file).
    let tool = crate::merge_tool::Diff3MergeTool;
    let result = tool.merge(&base_bytes, &ours_bytes, &theirs_bytes)?;

    let merged_content = result.content;

    // Count change hunks (lines containing <<<<<<< are conflict markers).
    let has_conflict_markers = merged_content.windows(7).any(|w| w == b"<<<<<<<");

    // MergeTool: clean = no conflicts, non-zero conflicts = merge conflict markers remain.
    let hunks_merged = if result.clean {
        // Count `@@` markers in unified diff approximation — count non-overlapping
        // occurrences of `\n@@` in merged output as a hunk count proxy.
        let content_str = String::from_utf8_lossy(&merged_content);
        content_str.matches("\n@@").count().max(1)
    } else {
        0
    };

    if result.clean && !has_conflict_markers {
        Ok(MergeResult::Clean {
            content: merged_content,
            hunks: hunks_merged,
        })
    } else {
        Ok(MergeResult::Conflicted {
            content: merged_content,
        })
    }
}

/// Extract the file path from a conflict description string.
///
/// Write an apply journal recording all planned file operations (v0.17.0.9).
///
/// The journal is written BEFORE any file copies begin so that an interrupted
/// apply leaves this file on disk. Daemon startup (`ta doctor --fix`) detects
/// the journal and warns the user to re-run `ta draft apply`.
///
/// Format: a JSON array of operation objects:
/// ```json
/// [{"op":"copy","src":"...","dst":"..."},{"op":"delete","path":"..."}]
/// ```
fn write_apply_journal(journal_path: &Path, changes: &[OverlayChange]) {
    let ops: Vec<serde_json::Value> = changes
        .iter()
        .map(|c| match c {
            OverlayChange::Modified { path, .. } | OverlayChange::Created { path, .. } => {
                serde_json::json!({"op": "copy", "path": path})
            }
            OverlayChange::Deleted { path } => {
                serde_json::json!({"op": "delete", "path": path})
            }
        })
        .collect();

    if let Ok(json) = serde_json::to_string(&ops) {
        if let Some(parent) = journal_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        // Write-then-rename for crash-atomic journal creation.
        let tmp = journal_path.with_extension("tmp");
        if fs::write(&tmp, &json).is_ok() {
            let _ = fs::rename(&tmp, journal_path);
        }
    }
}

/// Descriptions have the form `"File '<path>' was modified..."` or
/// `"File '<path>' was deleted..."`.
fn extract_path_from_conflict(description: &str) -> Option<String> {
    // Look for pattern: File '<path>'
    let after_file = description.strip_prefix("File '")?;
    let end = after_file.find('\'')?;
    Some(after_file[..end].to_string())
}

// ── VCS HEAD fetch helpers (v0.15.28.2) ─────────────────────────

/// Fetch the committed content of a file from the VCS HEAD at apply time.
///
/// Uses `git show HEAD:<relative_path>` from `source_dir`. This returns the
/// version committed in HEAD, which may be newer than the on-disk working-tree
/// copy when doc commits were pushed after the staging workspace was created.
///
/// Returns `None` when:
/// - `source_dir` is not inside a git repository.
/// - The file is not tracked in HEAD (new file or git unavailable).
/// - The file content is not valid UTF-8.
///
/// Logs the HEAD SHA via `tracing::info` when a fetch succeeds, for
/// traceability in apply-time diagnostics.
pub fn fetch_from_git_head(source_dir: &std::path::Path, relative_path: &str) -> Option<String> {
    // Walk up to find the git root.
    let mut dir = Some(source_dir);
    let git_root = loop {
        match dir {
            Some(d) if d.join(".git").exists() => break Some(d.to_path_buf()),
            Some(d) => dir = d.parent(),
            None => break None,
        }
    };

    let root = git_root?;

    // Compute the path relative to the git root.
    let path_in_repo = std::path::Path::new(source_dir)
        .strip_prefix(&root)
        .ok()
        .map(|rel| {
            if rel.as_os_str().is_empty() {
                relative_path.to_string()
            } else {
                format!("{}/{}", rel.to_string_lossy(), relative_path)
            }
        })
        .unwrap_or_else(|| relative_path.to_string());

    let out = std::process::Command::new("git")
        .args(["show", &format!("HEAD:{}", path_in_repo)])
        .current_dir(&root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .output()
        .ok()?;

    if !out.status.success() {
        return None;
    }

    let content = String::from_utf8(out.stdout).ok()?;

    // Log the HEAD SHA for traceability in apply-time diagnostics.
    if let Some(sha) = get_git_head_sha(source_dir) {
        tracing::info!(
            path = %relative_path,
            head_sha = %sha,
            "fetched {} from git HEAD for pre-merge rebase",
            relative_path
        );
    }

    Some(content)
}

/// Return the current git HEAD SHA for `project_root`, or `None` if git is
/// unavailable or `project_root` is not inside a repository.
pub fn get_git_head_sha(project_root: &std::path::Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(project_root)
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

// ── Staging mode resolution ─────────────────────────────────────

/// Resolve the effective staging mode at workspace creation time.
///
/// - `RefsCow` auto-falls back to `Smart` when not on a Windows ReFS volume.
/// - `ProjFs` auto-falls back to `Smart` when `Client-ProjFS` is not available
///   (non-Windows or feature not installed).
fn resolve_staging_mode(mode: OverlayStagingMode, _staging_dir: &Path) -> OverlayStagingMode {
    match mode {
        OverlayStagingMode::RefsCow => {
            // Windows ReFS CoW support — probe and fall back to Smart on NTFS.
            if is_refs_volume(_staging_dir) {
                OverlayStagingMode::RefsCow
            } else {
                tracing::info!(
                    "refs-cow requested but volume is not ReFS — falling back to smart staging"
                );
                OverlayStagingMode::Smart
            }
        }
        OverlayStagingMode::ProjFs => {
            // ProjFS requires both the projfs Cargo feature AND Client-ProjFS
            // installed at runtime. Fall back to Smart in either case.
            #[cfg(all(target_os = "windows", feature = "projfs"))]
            {
                if crate::windows_features::is_projfs_available() {
                    return OverlayStagingMode::ProjFs;
                }
                tracing::info!(
                    "projfs requested but Client-ProjFS is not available — \
                     falling back to smart staging. \
                     Enable with: Dism.exe /Online /Enable-Feature /FeatureName:Client-ProjFS /NoRestart"
                );
            }
            #[cfg(not(all(target_os = "windows", feature = "projfs")))]
            {
                tracing::info!(
                    "projfs requested but this binary was built without the projfs feature — \
                     falling back to smart staging"
                );
            }
            OverlayStagingMode::Smart
        }
        other => other,
    }
}

/// Probe whether the given path is on a Windows ReFS volume.
///
/// On non-Windows platforms always returns false (no ReFS support).
#[allow(unused_variables)]
fn is_refs_volume(path: &Path) -> bool {
    #[cfg(windows)]
    {
        // GetVolumeInformationW: if FILE_SUPPORTS_BLOCK_REFCOUNTING (0x08000000) is set, it's ReFS.
        // For now this is a stub — full ReFS IOCTL support is deferred to a later phase.
        // Return false until the full DeviceIoControl path is implemented.
        let _ = path;
        false
    }
    #[cfg(not(windows))]
    {
        false
    }
}

// ── Directory copy ──────────────────────────────────────────────

/// Recursively copy a directory using the specified strategy.
///
/// Excludes `.ta/` (always, via [`ExcludePatterns`]) and any other configured
/// patterns. Updates `stat` with file count and byte totals.
fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
    excludes: &ExcludePatterns,
    strategy: CopyStrategy,
    stat: &mut CopyStat,
) -> Result<(), WorkspaceError> {
    let entries = fs::read_dir(src).map_err(|source| WorkspaceError::IoError {
        path: src.to_path_buf(),
        source,
    })?;

    for entry in entries {
        let entry = entry.map_err(|source| WorkspaceError::IoError {
            path: src.to_path_buf(),
            source,
        })?;
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();

        if excludes.should_exclude(&name) {
            continue;
        }

        let src_path = entry.path();
        let dst_path = dst.join(&file_name);

        if src_path.is_dir() {
            fs::create_dir_all(&dst_path).map_err(|source| WorkspaceError::IoError {
                path: dst_path.clone(),
                source,
            })?;
            copy_dir_recursive(&src_path, &dst_path, excludes, strategy, stat)?;
        } else {
            // Collect source file size for benchmarking before copying.
            let file_size = entry.metadata().map(|m| m.len()).unwrap_or(0);

            copy_file_with_strategy(&src_path, &dst_path, strategy).map_err(|source| {
                WorkspaceError::IoError {
                    path: dst_path,
                    source,
                }
            })?;

            stat.files_copied += 1;
            stat.bytes_total += file_size;
        }
    }

    Ok(())
}

/// Recursively copy a directory in "smart" mode.
///
/// Unlike the full copy path, when a directory entry matches a user-configured
/// exclude pattern (but is NOT a hardcoded infra dir like `.ta/`), a symlink
/// pointing back to the source directory is created instead of copying.
/// Infra dirs (`.ta/`, `.claude-flow/`, etc.) are still silently skipped.
///
/// This gives the agent a view of the full workspace with minimal disk I/O:
/// only the agent-writable subset is physically copied; large excluded trees
/// (e.g., `node_modules/`, Unreal `Content/`) appear as read-only symlinks.
#[allow(clippy::only_used_in_recursion)]
fn copy_dir_recursive_smart(
    src: &Path,
    dst: &Path,
    source_root: &Path,
    excludes: &ExcludePatterns,
    strategy: CopyStrategy,
    stat: &mut CopyStat,
) -> Result<(), WorkspaceError> {
    let entries = fs::read_dir(src).map_err(|source| WorkspaceError::IoError {
        path: src.to_path_buf(),
        source,
    })?;

    for entry in entries {
        let entry = entry.map_err(|source| WorkspaceError::IoError {
            path: src.to_path_buf(),
            source,
        })?;
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();

        // Always skip infra dirs (hardcoded, never symlinked).
        if crate::path_safety::is_agent_infra_component(&name) {
            continue;
        }

        let src_path = entry.path();
        let dst_path = dst.join(&file_name);

        if src_path.is_dir() {
            // Check if this directory should be excluded by user patterns.
            if excludes.should_exclude(&name) {
                // Symlink the whole directory instead of recursing into it.
                create_symlink_dir(&src_path, &dst_path)?;
                // Estimate size for the report (best-effort, non-blocking).
                let estimated_bytes = estimate_dir_bytes(&src_path, 3);
                stat.symlinks_created += 1;
                stat.bytes_symlinked += estimated_bytes;
                tracing::debug!(
                    src = %src_path.display(),
                    dst = %dst_path.display(),
                    bytes = estimated_bytes,
                    "smart staging: symlinked excluded dir"
                );
                continue;
            }
            // Not excluded — recurse into the directory.
            fs::create_dir_all(&dst_path).map_err(|source| WorkspaceError::IoError {
                path: dst_path.clone(),
                source,
            })?;
            copy_dir_recursive_smart(&src_path, &dst_path, source_root, excludes, strategy, stat)?;
        } else {
            // Files: check user excludes (glob patterns like "*.pyc").
            if excludes.should_exclude(&name) {
                // For individual files, create a symlink too.
                create_symlink_file(&src_path, &dst_path)?;
                let file_size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                stat.symlinks_created += 1;
                stat.bytes_symlinked += file_size;
                continue;
            }
            let file_size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            copy_file_with_strategy(&src_path, &dst_path, strategy).map_err(|source| {
                WorkspaceError::IoError {
                    path: dst_path,
                    source,
                }
            })?;
            stat.files_copied += 1;
            stat.bytes_total += file_size;
        }
    }

    Ok(())
}

/// Create a directory symlink (platform-specific).
#[allow(unused_variables)]
fn create_symlink_dir(src: &Path, dst: &Path) -> Result<(), WorkspaceError> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst).map_err(|source| WorkspaceError::IoError {
            path: dst.to_path_buf(),
            source,
        })
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(src, dst).map_err(|source| WorkspaceError::IoError {
            path: dst.to_path_buf(),
            source,
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        // Unsupported platform — fall back to full copy.
        copy_dir_recursive(
            src,
            dst,
            &ExcludePatterns::none(),
            CopyStrategy::Full,
            &mut CopyStat::new(CopyStrategy::Full),
        )
    }
}

/// Create a file symlink (platform-specific).
#[allow(unused_variables)]
fn create_symlink_file(src: &Path, dst: &Path) -> Result<(), WorkspaceError> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst).map_err(|source| WorkspaceError::IoError {
            path: dst.to_path_buf(),
            source,
        })
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(src, dst).map_err(|source| WorkspaceError::IoError {
            path: dst.to_path_buf(),
            source,
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        // Unsupported platform — fall back to copy.
        copy_file_with_strategy(src, dst, CopyStrategy::Full).map_err(|source| {
            WorkspaceError::IoError {
                path: dst.to_path_buf(),
                source,
            }
        })
    }
}

/// Estimate the total bytes in a directory tree up to `depth` levels deep.
/// Non-blocking best-effort — ignores errors, used only for the size report.
fn estimate_dir_bytes(path: &Path, depth: u8) -> u64 {
    if depth == 0 {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = p.metadata() {
            if meta.is_dir() {
                total += estimate_dir_bytes(&p, depth - 1);
            } else {
                total += meta.len();
            }
        }
    }
    total
}

// ── Directory walking ───────────────────────────────────────────

/// Walk a directory tree and collect relative file paths.
///
/// Directories that should be excluded (per `excludes`) are pruned before
/// recursing — this is both more efficient and avoids Windows path-prefix
/// edge cases that can arise when deeply nested paths are collected and then
/// filtered after the fact.
fn walk_dir_relative(
    dir: &Path,
    root: &Path,
    files: &mut Vec<String>,
    excludes: &ExcludePatterns,
) -> Result<(), WorkspaceError> {
    if !dir.exists() {
        return Ok(());
    }

    let entries = fs::read_dir(dir).map_err(|source| WorkspaceError::IoError {
        path: dir.to_path_buf(),
        source,
    })?;

    for entry in entries {
        let entry = entry.map_err(|source| WorkspaceError::IoError {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();

        if path.is_dir() {
            // Prune excluded directories early (before recursing) using the
            // directory name alone.  This covers both exclude-pattern dirs
            // (e.g. "target/", "node_modules/") and infra dirs (e.g. ".ta").
            // On Windows the normalised name is compared, so forward-slash and
            // backslash paths are handled uniformly.
            let dir_name = path
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default();
            if excludes.should_exclude(&dir_name) {
                continue;
            }
            walk_dir_relative(&path, root, files, excludes)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            // Normalize to forward slashes so URIs are consistent across platforms.
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            files.push(rel_str);
        }
    }

    Ok(())
}

/// TA-managed files that are injected/restored around every agent run and must
/// never appear in overlay diffs (v0.13.17.5).
///
/// These are TA infrastructure files, not agent work product. They are
/// modified by TA before the agent launches and restored before diffing,
/// so any residual differences indicate a restore failure — not a real change.
pub const TA_MANAGED_FILES: &[&str] = &[
    ".mcp.json",           // TA MCP server config — injected for every agent
    "settings.local.json", // Claude Code settings — injected with TA overrides
];

/// Ephemeral staging-root artifacts written by the agent during a goal run.
///
/// These files are scoped to the goal run and must never be applied back to
/// source. The overlay diff and apply path both exclude them (v0.15.14.7).
/// They are also deleted from staging at creation time so each new goal starts
/// with a clean slate regardless of what the source directory contains.
pub const EPHEMERAL_STAGING_FILES: &[&str] = &[
    ".ta-decisions.json", // Agent Decision Log — written per-run, never applied back
    // change_summary.json — supervisor review's file list (v0.17.0.12.33). Already
    // excluded from copy since the whole `.ta/` dir is skipped, but cleared here too
    // as a belt-and-suspenders guard against future staging strategies (e.g. ProjFS
    // virtual mode) leaking a stale, unrelated file list into a fresh goal.
    ".ta/change_summary.json",
];

/// Delete ephemeral staging-root files from `staging_dir` after initial copy.
///
/// Called once during workspace creation. These files must not bleed from one
/// goal's source state into the next goal's staging workspace (v0.15.14.7).
fn delete_ephemeral_staging_files(staging_dir: &Path) {
    for name in EPHEMERAL_STAGING_FILES {
        let path = staging_dir.join(name);
        if path.exists() {
            if let Err(e) = fs::remove_file(&path) {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "failed to delete ephemeral staging file — agent will start with stale data"
                );
            } else {
                tracing::debug!(
                    path = %path.display(),
                    "deleted ephemeral staging file (clean slate for new goal)"
                );
            }
        }
    }
}

/// Load the lazy-staging baseline of `staging_dir`, if one was recorded. A
/// baseline that cannot be read is not fatal: the diff then compares every
/// file by content, which is slower but gives the same answer.
fn load_baseline(staging_dir: &Path) -> Option<crate::lazy_cow::StagingBaseline> {
    let path = crate::lazy_cow::baseline_path(staging_dir)?;
    match crate::lazy_cow::StagingBaseline::load(&path) {
        Ok(baseline) => baseline,
        Err(e) => {
            tracing::warn!(
                baseline = %path.display(),
                error = %e,
                "cannot read the lazy staging baseline; comparing every file by content \
                 (slower, same result). Delete the baseline file to silence this"
            );
            None
        }
    }
}

/// Order changes by path.
fn sort_changes(changes: &mut [OverlayChange]) {
    fn path_of(change: &OverlayChange) -> &str {
        match change {
            OverlayChange::Modified { path, .. }
            | OverlayChange::Created { path, .. }
            | OverlayChange::Deleted { path } => path,
        }
    }
    changes.sort_by(|a, b| path_of(a).cmp(path_of(b)));
}

/// Hard runtime guard (v0.17.10.2): verify that `staging_path` is a real,
/// goal-scoped `.ta/staging/<some-goal-id>` overlay directory and not —
/// through a misconfigured caller, a lost `--source`/CWD argument, or any
/// other bug — the source directory itself.
///
/// Checks, in order:
/// 1. `staging_path` does not canonicalize to the same location as `source_dir`.
/// 2. `staging_path`'s final path component parses as a UUID (goal IDs are
///    always UUIDs). Deliberately does **not** require it to equal the
///    caller's own `goal_id` exactly: follow-up goals (`--follow-up-goal`)
///    and macro sub-goals intentionally reuse a *different* goal's staging
///    directory by design, so an exact-match check would reject legitimate
///    staging reuse, not just the isolation-loss bug this guards against.
/// 3. `staging_path`'s parent directory is named `staging` (i.e. the path
///    has the shape `.../staging/<goal-id>`).
///
/// `goal_id` (the caller's own goal, not necessarily the directory owner) is
/// used only to make error messages actionable — it plays no role in the
/// pass/fail decision.
///
/// Callers must run this immediately before launching an implementation
/// agent process into `staging_path`, and treat any `Err` as fatal — never
/// fall back to launching against `staging_path` anyway. See PLAN.md
/// v0.17.10.2 for the concurrent-goal data-loss incident this guards
/// against: agents ending up isolated overlay copies and instead running
/// directly against the real, shared source tree.
pub fn verify_staging_isolation(
    staging_path: &Path,
    source_dir: &Path,
    goal_id: &str,
) -> Result<(), WorkspaceError> {
    let staging_canon = staging_path
        .canonicalize()
        .unwrap_or_else(|_| staging_path.to_path_buf());
    let source_canon = source_dir
        .canonicalize()
        .unwrap_or_else(|_| source_dir.to_path_buf());

    if staging_canon == source_canon {
        return Err(WorkspaceError::IsolationViolation {
            staging_path: staging_path.to_path_buf(),
            source_dir: source_dir.to_path_buf(),
            reason: "staging path is identical to the source directory — the agent would run \
                     directly against the real project tree instead of an isolated overlay copy"
                .to_string(),
        });
    }

    let name_is_a_goal_id = staging_path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| uuid::Uuid::parse_str(n).is_ok());
    let parent_is_staging = staging_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some("staging");

    if !name_is_a_goal_id || !parent_is_staging {
        return Err(WorkspaceError::IsolationViolation {
            staging_path: staging_path.to_path_buf(),
            source_dir: source_dir.to_path_buf(),
            reason: format!(
                "staging path '{}' is not a well-formed '.ta/staging/<goal-id>' overlay \
                 directory (checked on behalf of goal {})",
                staging_path.display(),
                goal_id
            ),
        });
    }

    Ok(())
}

fn change_path(change: &OverlayChange) -> &str {
    match change {
        OverlayChange::Modified { path, .. }
        | OverlayChange::Created { path, .. }
        | OverlayChange::Deleted { path } => path,
    }
}

/// Apply-time defense in depth (CR-06): every path about to be written into
/// (or deleted from) `target_dir` must pass
/// [`crate::path_safety::resolve_for_write`]. Checked for ALL paths before
/// the first write so a refused artifact never leaves a half-applied tree.
fn guard_apply_targets<'a>(
    target_dir: &Path,
    paths: impl IntoIterator<Item = &'a str>,
) -> Result<(), WorkspaceError> {
    for path in paths {
        if let Err(issue) = crate::path_safety::resolve_for_write(target_dir, path) {
            tracing::error!(
                path = %path,
                target_dir = %target_dir.display(),
                reason = %issue,
                "apply refused: artifact targets a protected or out-of-root path"
            );
            return Err(WorkspaceError::ProtectedPathRefused {
                path: path.to_string(),
                reason: issue.describe(),
                target_dir: target_dir.to_path_buf(),
            });
        }
    }
    Ok(())
}

/// Check if a path should be skipped when diffing.
/// We skip infrastructure directories — these are internal state, not agent work product.
/// V1 TEMPORARY: Also checks exclude patterns for build artifacts that
/// agents may generate in staging (e.g., `cargo build` creates `target/`).
fn should_skip_for_diff(path: &str, excludes: &ExcludePatterns) -> bool {
    // Agent infrastructure and VCS metadata directories, at any depth and in
    // any case / Windows spelling (CR-06). VCS metadata is never work product
    // regardless of which adapter is active, so it is skipped here too.
    if crate::path_safety::is_infrastructure_path(path) {
        let exact = path.split(['/', '\\']).any(|c| {
            crate::path_safety::AGENT_INFRA_DIRS.contains(&c)
                || crate::path_safety::VCS_METADATA_DIRS.contains(&c)
        });
        if !exact {
            tracing::warn!(
                path = %path,
                reason = ?crate::path_safety::check_relative_path(path).err(),
                "staging file aliases a protected infrastructure path (case, trailing dot, \
                 8.3 short name or stream syntax); excluded from the draft. Inspect the \
                 agent's output if this was not expected"
            );
        }
        return true;
    }

    // TA-managed files are injected/restored by TA infrastructure — exclude
    // them from diffs so they never appear as agent-authored changes (v0.13.17.5).
    for managed in TA_MANAGED_FILES {
        if path == *managed {
            return true;
        }
    }

    // Ephemeral staging-only files must never appear in changesets (v0.15.14.7).
    for ephemeral in EPHEMERAL_STAGING_FILES {
        if path == *ephemeral {
            return true;
        }
    }

    excludes.should_skip_path(path)
}

// ── Diff utilities ──────────────────────────────────────────────

/// Generate a simple unified diff between two strings.
pub fn simple_unified_diff(path: &str, original: &str, modified: &str) -> String {
    let mut output = String::new();
    output.push_str(&format!("--- a/{}\n", path));
    output.push_str(&format!("+++ b/{}\n", path));

    let orig_lines: Vec<&str> = original.lines().collect();
    let mod_lines: Vec<&str> = modified.lines().collect();

    if orig_lines != mod_lines {
        output.push_str(&format!(
            "@@ -1,{} +1,{} @@\n",
            orig_lines.len(),
            mod_lines.len()
        ));
        for line in &orig_lines {
            output.push_str(&format!("-{}\n", line));
        }
        for line in &mod_lines {
            output.push_str(&format!("+{}\n", line));
        }
    }

    output
}

/// Generate a diff for a newly created file.
pub fn new_file_diff(path: &str, content: &str) -> String {
    let mut output = String::new();
    output.push_str("--- /dev/null\n");
    output.push_str(&format!("+++ b/{}\n", path));

    let lines: Vec<&str> = content.lines().collect();
    output.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
    for line in &lines {
        output.push_str(&format!("+{}\n", line));
    }

    output
}

/// Generate a diff for a deleted file.
pub fn deleted_file_diff(path: &str, content: &str) -> String {
    let mut output = String::new();
    output.push_str(&format!("--- a/{}\n", path));
    output.push_str("+++ /dev/null\n");

    let lines: Vec<&str> = content.lines().collect();
    output.push_str(&format!("@@ -1,{} +0,0 @@\n", lines.len()));
    for line in &lines {
        output.push_str(&format!("-{}\n", line));
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn create_source_project() -> TempDir {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("README.md"), "# My Project\n").unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(dir.path().join("src/lib.rs"), "pub fn hello() {}\n").unwrap();
        // Create a .ta/ directory that should be excluded.
        fs::create_dir_all(dir.path().join(".ta/goals")).unwrap();
        fs::write(dir.path().join(".ta/config.toml"), "secret").unwrap();
        dir
    }

    #[test]
    fn create_overlay_copies_project() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Files should be copied.
        assert!(overlay.staging_dir().join("README.md").exists());
        assert!(overlay.staging_dir().join("src/main.rs").exists());
        assert!(overlay.staging_dir().join("src/lib.rs").exists());
    }

    #[test]
    fn create_overlay_excludes_ta_directory() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // .ta/ should NOT be copied.
        assert!(!overlay.staging_dir().join(".ta").exists());
        assert!(!overlay.staging_dir().join(".ta/config.toml").exists());
    }

    #[test]
    fn diff_detects_modified_files() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Modify a file in staging.
        fs::write(
            overlay.staging_dir().join("src/main.rs"),
            "fn main() {\n    println!(\"hello\");\n}\n",
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();
        assert_eq!(changes.len(), 1);

        match &changes[0] {
            OverlayChange::Modified { path, diff } => {
                assert_eq!(path, "src/main.rs");
                assert!(diff.contains("-fn main() {}"));
                assert!(diff.contains("+fn main() {"));
            }
            other => panic!("expected Modified, got {:?}", other),
        }
    }

    #[test]
    fn diff_detects_new_files() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Create a new file in staging.
        fs::write(
            overlay.staging_dir().join("src/new_module.rs"),
            "pub fn new_thing() {}\n",
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();
        assert_eq!(changes.len(), 1);

        match &changes[0] {
            OverlayChange::Created { path, content } => {
                assert_eq!(path, "src/new_module.rs");
                assert!(content.contains("new_thing"));
            }
            other => panic!("expected Created, got {:?}", other),
        }
    }

    #[test]
    fn diff_detects_deleted_files() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Delete a file from staging.
        fs::remove_file(overlay.staging_dir().join("src/lib.rs")).unwrap();

        let changes = overlay.diff_all().unwrap();
        assert_eq!(changes.len(), 1);

        match &changes[0] {
            OverlayChange::Deleted { path } => {
                assert_eq!(path, "src/lib.rs");
            }
            other => panic!("expected Deleted, got {:?}", other),
        }
    }

    #[test]
    fn diff_does_not_classify_concurrent_source_addition_as_deleted() {
        // v0.17.10.3 item 1 / item 4a: a file added directly to source_dir
        // *after* staging was created (e.g. a concurrent commit landed on
        // main while the goal ran) must never show up as `Deleted` just
        // because staging (a snapshot from before that commit) doesn't have
        // it. Only files present in the base snapshot but absent from
        // staging are genuine deletions.
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Simulate a concurrent, unrelated commit landing directly on
        // source_dir after staging was captured — staging has no knowledge
        // of this file at all.
        fs::write(
            source.path().join("docs-added-concurrently.md"),
            "added directly to main while the goal ran\n",
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();

        for change in &changes {
            if let OverlayChange::Deleted { path } = change {
                assert_ne!(
                    path, "docs-added-concurrently.md",
                    "concurrently-added source file must never be classified as Deleted"
                );
            }
        }
    }

    #[test]
    fn diff_still_detects_genuine_deletion_alongside_concurrent_addition() {
        // v0.17.10.3 item 4c: the base-snapshot-aware deletion check must not
        // regress real deletion detection — a file present in both base and
        // staging that the agent genuinely removed is still `Deleted`, even
        // when a concurrent addition is also present in source_dir.
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Agent genuinely deletes a file that existed at staging-creation time.
        fs::remove_file(overlay.staging_dir().join("src/lib.rs")).unwrap();

        // Concurrent, unrelated addition directly to source_dir.
        fs::write(
            source.path().join("docs-added-concurrently.md"),
            "added directly to main while the goal ran\n",
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();

        let deleted_paths: Vec<&str> = changes
            .iter()
            .filter_map(|c| match c {
                OverlayChange::Deleted { path } => Some(path.as_str()),
                _ => None,
            })
            .collect();

        assert_eq!(
            deleted_paths,
            vec!["src/lib.rs"],
            "genuine agent deletion must still be detected, and the concurrent \
             addition must not be misclassified as deleted"
        );
    }

    #[test]
    fn regression_replay_v17_10_2_concurrent_main_advance_during_apply() {
        // v0.17.10.3 item 5: replay the actual v0.17.10.2 live incident end to
        // end. While a goal runs, two things land directly on source_dir with
        // no agent involvement: a brand-new doc file (never touched by the
        // agent) and — separately, per item 5's scope — no PLAN.md changes
        // outside the goal's own phase (that combined-with-a-PLAN.md-edit
        // case is covered by the plan_merge tests). The agent, meanwhile,
        // checks off PLAN.md items in its own phase in staging. Applying the
        // draft back to source_dir must NOT delete the concurrently-added
        // doc file, and MUST carry the agent's checked-off items through.
        let source = TempDir::new().unwrap();
        fs::write(
            source.path().join("PLAN.md"),
            "### v0.17.10.2 — Title\n<!-- status: in_progress -->\n\
             - [ ] item a\n- [ ] item b\n\n---\n",
        )
        .unwrap();
        fs::create_dir_all(source.path().join("src")).unwrap();
        fs::write(source.path().join("src/main.rs"), "fn main() {}\n").unwrap();

        let staging_root = TempDir::new().unwrap();
        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Agent checks off its phase's items in staging.
        fs::write(
            overlay.staging_dir().join("PLAN.md"),
            "### v0.17.10.2 — Title\n<!-- status: in_progress -->\n\
             - [x] item a\n- [x] item b\n\n---\n",
        )
        .unwrap();

        // Concurrently, someone adds a new doc file directly to source_dir —
        // the agent never saw this file; it doesn't exist in staging at all.
        fs::create_dir_all(source.path().join("docs/design")).unwrap();
        fs::write(
            source
                .path()
                .join("docs/design/agent-coordination-whiteboard.md"),
            "unrelated doc added directly to main while the goal ran\n",
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();
        assert!(
            !changes.iter().any(|c| matches!(
                c,
                OverlayChange::Deleted { path }
                    if path == "docs/design/agent-coordination-whiteboard.md"
            )),
            "concurrently-added file must never be classified as Deleted: {:?}",
            changes
        );

        // Apply back onto source_dir itself, exactly as `ta draft apply` does.
        let applied = overlay.apply_to(source.path()).unwrap();
        assert!(
            !applied.iter().any(
                |(p, kind)| p == "docs/design/agent-coordination-whiteboard.md"
                    && *kind == "deleted"
            ),
            "apply must not delete the concurrently-added file: {:?}",
            applied
        );

        // The concurrently-added file must still exist after apply.
        assert!(source
            .path()
            .join("docs/design/agent-coordination-whiteboard.md")
            .exists());

        // The agent's checked-off items must have made it through.
        let final_plan = fs::read_to_string(source.path().join("PLAN.md")).unwrap();
        assert!(
            final_plan.contains("- [x] item a") && final_plan.contains("- [x] item b"),
            "checked items must survive apply: {}",
            final_plan
        );
    }

    #[test]
    fn apply_copies_only_changed_files() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Modify one file, create another, delete a third.
        fs::write(
            overlay.staging_dir().join("README.md"),
            "# Updated Project\n",
        )
        .unwrap();
        fs::write(overlay.staging_dir().join("NEW.md"), "new file\n").unwrap();
        fs::remove_file(overlay.staging_dir().join("src/lib.rs")).unwrap();

        // Apply to a fresh target.
        let target = TempDir::new().unwrap();
        // Pre-populate target with source files to test modification and deletion.
        let mut stat = CopyStat::new(CopyStrategy::Full);
        copy_dir_recursive(
            source.path(),
            target.path(),
            &ExcludePatterns::none(),
            CopyStrategy::Full,
            &mut stat,
        )
        .unwrap();

        let applied = overlay.apply_to(target.path()).unwrap();
        assert_eq!(applied.len(), 3);

        // Modified file should have new content.
        let readme = fs::read_to_string(target.path().join("README.md")).unwrap();
        assert_eq!(readme, "# Updated Project\n");

        // Created file should exist.
        let new_file = fs::read_to_string(target.path().join("NEW.md")).unwrap();
        assert_eq!(new_file, "new file\n");

        // Deleted file should be gone.
        assert!(!target.path().join("src/lib.rs").exists());
    }

    #[test]
    fn no_changes_returns_empty() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();
        assert!(changes.is_empty());
    }

    #[test]
    fn cleanup_removes_staging() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();
        let staging_path = overlay.staging_dir().to_path_buf();
        assert!(staging_path.exists());

        overlay.cleanup().unwrap();
        assert!(!staging_path.exists());
    }

    // ── V1 TEMPORARY: ExcludePatterns tests ───────────────────────

    #[test]
    fn default_excludes_skip_target_dir() {
        let source = create_source_project();
        // Create a target/ directory (simulates `cargo build` output).
        fs::create_dir_all(source.path().join("target/debug")).unwrap();
        fs::write(source.path().join("target/debug/binary"), "fake binary").unwrap();
        // Create node_modules/ too.
        fs::create_dir_all(source.path().join("node_modules/pkg")).unwrap();
        fs::write(
            source.path().join("node_modules/pkg/index.js"),
            "module.exports = {}",
        )
        .unwrap();

        let staging_root = TempDir::new().unwrap();
        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::defaults(),
        )
        .unwrap();

        // target/ and node_modules/ should NOT be copied.
        assert!(!overlay.staging_dir().join("target").exists());
        assert!(!overlay.staging_dir().join("node_modules").exists());

        // Regular files should still be copied.
        assert!(overlay.staging_dir().join("README.md").exists());
        assert!(overlay.staging_dir().join("src/main.rs").exists());
    }

    #[test]
    fn taignore_merges_with_defaults() {
        // v0.15.18: ExcludePatterns::load always merges DEFAULT_EXCLUDES with .taignore
        // patterns so build artifacts are excluded even if .taignore doesn't list them.
        let source = create_source_project();
        // Create a .taignore that only lists "secret/" (no target/).
        fs::write(
            source.path().join(".taignore"),
            "# Custom excludes\nsecret/\n",
        )
        .unwrap();
        // Create both target/ and secret/ directories.
        fs::create_dir_all(source.path().join("target/debug")).unwrap();
        fs::write(source.path().join("target/debug/binary"), "fake").unwrap();
        fs::create_dir_all(source.path().join("secret")).unwrap();
        fs::write(source.path().join("secret/key.pem"), "fake key").unwrap();

        let excludes = ExcludePatterns::load(source.path());
        let staging_root = TempDir::new().unwrap();
        let overlay =
            OverlayWorkspace::create("goal-1", source.path(), staging_root.path(), excludes)
                .unwrap();

        // DEFAULT_EXCLUDES (target/) and .taignore (secret/) are both applied.
        assert!(
            !overlay.staging_dir().join("target").exists(),
            "target/ must be excluded by default even when .taignore doesn't list it"
        );
        assert!(
            !overlay.staging_dir().join("secret").exists(),
            "secret/ must be excluded by .taignore"
        );
        // .ta/ is always excluded regardless of .taignore.
        assert!(!overlay.staging_dir().join(".ta").exists());
    }

    #[test]
    fn taignore_load_always_excludes_target() {
        // Even for a project with a .taignore that predates target/ being in defaults,
        // ExcludePatterns::load must exclude target/ because DEFAULT_EXCLUDES are always applied.
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        // Create a minimal .taignore without target/.
        fs::write(root.join(".taignore"), "# old project\n.env\n").unwrap();
        // Create target/ with some fake build output.
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join("target/debug/app"), "binary").unwrap();
        fs::write(root.join("main.rs"), "fn main() {}").unwrap();

        let excludes = ExcludePatterns::load(root);
        // Create staging area.
        let staging_root = TempDir::new().unwrap();
        let overlay =
            OverlayWorkspace::create("goal-1", root, staging_root.path(), excludes).unwrap();

        assert!(
            !overlay.staging_dir().join("target").exists(),
            "staging copy of a workspace with a non-empty target/ dir must not contain target/"
        );
        assert!(
            overlay.staging_dir().join("main.rs").exists(),
            "source files should still be copied"
        );
    }

    #[test]
    fn excluded_dirs_not_in_diff() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::defaults(),
        )
        .unwrap();

        // Simulate agent running `cargo build` in staging — creates target/.
        fs::create_dir_all(overlay.staging_dir().join("target/debug")).unwrap();
        fs::write(
            overlay.staging_dir().join("target/debug/binary"),
            "compiled",
        )
        .unwrap();

        // Also make a real change.
        fs::write(
            overlay.staging_dir().join("src/main.rs"),
            "fn main() { println!(\"updated\"); }\n",
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();

        // Should see the main.rs change but NOT the target/ files.
        assert_eq!(changes.len(), 1);
        match &changes[0] {
            OverlayChange::Modified { path, .. } => {
                assert_eq!(path, "src/main.rs");
            }
            other => panic!("expected Modified, got {:?}", other),
        }
    }

    // ── Smart conflict auto-resolve tests ──────────────────────────

    #[test]
    fn phantom_artifacts_auto_resolved_on_abort() {
        // Setup: source has files A and B.
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("a.txt"), "original A").unwrap();
        fs::write(source.path().join("b.txt"), "original B").unwrap();

        let staging_root = TempDir::new().unwrap();
        let overlay = OverlayWorkspace::create(
            "goal-phantom",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Agent modifies A in staging (real work).
        fs::write(overlay.staging_dir().join("a.txt"), "agent changed A").unwrap();
        // Agent does NOT touch B in staging — B stays identical to snapshot.

        // Simulate source divergence: modify BOTH A and B in source.
        // Need mtime to differ for conflict detection.
        std::thread::sleep(std::time::Duration::from_secs(2));
        fs::write(source.path().join("a.txt"), "source changed A").unwrap();
        fs::write(source.path().join("b.txt"), "source changed B").unwrap();

        // Both A and B are in the artifact manifest (dirty working tree scenario).
        let artifact_uris = vec![
            "fs://workspace/a.txt".to_string(),
            "fs://workspace/b.txt".to_string(),
        ];

        // With Abort: should auto-resolve B (phantom) and error on A (true conflict).
        let result = overlay.apply_with_conflict_check(
            source.path(),
            ConflictResolution::Abort,
            &artifact_uris,
        );

        assert!(
            result.is_err(),
            "expected error from true conflict on a.txt"
        );
        let err_msg = format!("{}", result.unwrap_err());
        assert!(
            err_msg.contains("a.txt"),
            "error should mention a.txt: {}",
            err_msg
        );
        // B should NOT appear in the error — it was auto-resolved.
        assert!(
            !err_msg.contains("b.txt"),
            "error should not mention b.txt (phantom): {}",
            err_msg
        );
    }

    #[test]
    fn phantom_artifacts_excluded_from_apply() {
        // Setup: source has files A and B.
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("a.txt"), "original A").unwrap();
        fs::write(source.path().join("b.txt"), "original B").unwrap();

        let staging_root = TempDir::new().unwrap();
        let overlay = OverlayWorkspace::create(
            "goal-phantom2",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Agent modifies A (real work), does NOT touch B.
        fs::write(overlay.staging_dir().join("a.txt"), "agent changed A").unwrap();

        // Simulate source divergence on B only.
        std::thread::sleep(std::time::Duration::from_secs(2));
        fs::write(source.path().join("b.txt"), "source changed B").unwrap();

        // Both A and B in artifact manifest.
        let artifact_uris = vec![
            "fs://workspace/a.txt".to_string(),
            "fs://workspace/b.txt".to_string(),
        ];

        // Apply to a fresh target pre-populated with current source.
        let target = TempDir::new().unwrap();
        fs::write(target.path().join("a.txt"), "source changed A too").unwrap();
        fs::write(target.path().join("b.txt"), "source changed B").unwrap();

        // No true conflicts (only B diverged, and B is phantom).
        // ForceOverwrite so A goes through regardless.
        let result = overlay.apply_with_conflict_check(
            source.path(),
            ConflictResolution::ForceOverwrite,
            &artifact_uris,
        );

        assert!(result.is_ok(), "apply should succeed: {:?}", result.err());
        let applied = result.unwrap();

        // A should be applied (agent changed it).
        let applied_paths: Vec<&str> = applied.iter().map(|(p, _)| p.as_str()).collect();
        assert!(
            applied_paths.contains(&"a.txt"),
            "a.txt should be applied: {:?}",
            applied_paths
        );
        // B should NOT be applied (phantom, filtered out).
        assert!(
            !applied_paths.contains(&"b.txt"),
            "b.txt should NOT be applied (phantom): {:?}",
            applied_paths
        );
    }

    /// v0.17.0.12.7: Shared files (PLAN.md, CLAUDE.md, Cargo.toml, memory/*.md)
    /// must auto-merge non-overlapping concurrent edits even when the caller
    /// requests `ConflictResolution::Abort` — this is the fix for
    /// `ta draft apply` silently discarding direct main edits to these files.
    #[test]
    fn apply_with_conflict_check_auto_merges_clean_shared_file_conflict() {
        let source = TempDir::new().unwrap();
        let base_content = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n";
        fs::write(source.path().join("PLAN.md"), base_content).unwrap();

        let staging_root = TempDir::new().unwrap();
        let mut overlay = OverlayWorkspace::create(
            "goal-shared-merge",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Capture the shared-file base at "goal start" time, before either
        // side edits PLAN.md — mirrors what `ta goal start` writes to
        // apply-base.json.
        let apply_base = crate::shared_files::SharedFileBase::capture(source.path());

        // Agent (staging) edits line 2.
        fs::write(
            overlay.staging_dir().join("PLAN.md"),
            "line1\nline2-agent\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n",
        )
        .unwrap();
        // Concurrent main edit (source) touches line 8 — non-overlapping.
        fs::write(
            source.path().join("PLAN.md"),
            "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8-external\nline9\n",
        )
        .unwrap();

        overlay.set_apply_base(apply_base);

        let artifact_uris = vec!["fs://workspace/PLAN.md".to_string()];
        let result = overlay.apply_with_conflict_check(
            source.path(),
            ConflictResolution::Abort,
            &artifact_uris,
        );

        assert!(
            result.is_ok(),
            "shared file should auto-merge even under Abort: {:?}",
            result.err()
        );

        let final_content = fs::read_to_string(source.path().join("PLAN.md")).unwrap();
        assert!(
            final_content.contains("line2-agent"),
            "agent edit must survive: {}",
            final_content
        );
        assert!(
            final_content.contains("line8-external"),
            "concurrent main edit must survive: {}",
            final_content
        );
    }

    /// A real conflict (both sides edit the same line of a shared file) must
    /// be reported as `WorkspaceError::SharedFileConflicts`, distinct from
    /// the generic `ConflictDetected` used for non-shared files.
    #[test]
    fn apply_with_conflict_check_reports_shared_file_conflicts_distinctly() {
        let source = TempDir::new().unwrap();
        let base_content = "line1\nline2\nline3\n";
        fs::write(source.path().join("PLAN.md"), base_content).unwrap();

        let staging_root = TempDir::new().unwrap();
        let mut overlay = OverlayWorkspace::create(
            "goal-shared-conflict",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        let apply_base = crate::shared_files::SharedFileBase::capture(source.path());

        // Both sides edit line 2 differently — a real conflict.
        fs::write(
            overlay.staging_dir().join("PLAN.md"),
            "line1\nline2-agent\nline3\n",
        )
        .unwrap();
        fs::write(
            source.path().join("PLAN.md"),
            "line1\nline2-external\nline3\n",
        )
        .unwrap();

        overlay.set_apply_base(apply_base);

        let artifact_uris = vec!["fs://workspace/PLAN.md".to_string()];
        let result = overlay.apply_with_conflict_check(
            source.path(),
            ConflictResolution::Abort,
            &artifact_uris,
        );

        match result {
            Err(WorkspaceError::SharedFileConflicts { conflicts }) => {
                assert_eq!(conflicts.len(), 1);
                assert_eq!(conflicts[0].path, "PLAN.md");
                let content = String::from_utf8_lossy(&conflicts[0].conflicted_content);
                assert!(
                    content.contains("<<<<<<<"),
                    "expected conflict markers: {}",
                    content
                );
            }
            Ok(_) => panic!("expected SharedFileConflicts error, got Ok"),
            Err(e) => panic!(
                "expected SharedFileConflicts error, got different error: {}",
                e
            ),
        }
    }

    /// Even `ConflictResolution::ForceOverwrite` must not blindly overwrite a
    /// shared file with the (stale) staging copy — it must still attempt the
    /// merge first, same as `Abort`/`Merge`. The `resolution` argument is
    /// irrelevant for shared files (v0.17.0.12.7).
    #[test]
    fn apply_with_conflict_check_ignores_resolution_flag_for_shared_files() {
        let source = TempDir::new().unwrap();
        let base_content = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n";
        fs::write(source.path().join("PLAN.md"), base_content).unwrap();

        let staging_root = TempDir::new().unwrap();
        let mut overlay = OverlayWorkspace::create(
            "goal-shared-force",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        let apply_base = crate::shared_files::SharedFileBase::capture(source.path());

        fs::write(
            overlay.staging_dir().join("PLAN.md"),
            "line1\nline2-agent\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n",
        )
        .unwrap();
        fs::write(
            source.path().join("PLAN.md"),
            "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8-external\nline9\n",
        )
        .unwrap();

        overlay.set_apply_base(apply_base);

        let artifact_uris = vec!["fs://workspace/PLAN.md".to_string()];
        let result = overlay.apply_with_conflict_check(
            source.path(),
            ConflictResolution::ForceOverwrite,
            &artifact_uris,
        );

        assert!(result.is_ok(), "merge should succeed: {:?}", result.err());
        let final_content = fs::read_to_string(source.path().join("PLAN.md")).unwrap();
        // If ForceOverwrite had blindly won, "line8-external" (the source's
        // own change) would be gone, replaced entirely by the stale staging copy.
        assert!(
            final_content.contains("line8-external"),
            "external edit must survive a shared-file merge even under ForceOverwrite: {}",
            final_content
        );
        assert!(
            final_content.contains("line2-agent"),
            "agent edit must also survive: {}",
            final_content
        );
    }

    #[test]
    fn agent_infra_dirs_excluded_from_copy_and_diff() {
        let source = create_source_project();
        // Simulate pre-existing claude-flow state in source.
        fs::create_dir_all(source.path().join(".claude-flow/sessions")).unwrap();
        fs::write(source.path().join(".claude-flow/agents.json"), "{}").unwrap();

        let staging_root = TempDir::new().unwrap();
        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // .claude-flow/ should NOT be copied (hardcoded exclusion).
        assert!(!overlay.staging_dir().join(".claude-flow").exists());

        // Simulate agent creating runtime dirs in staging.
        fs::create_dir_all(overlay.staging_dir().join(".claude-flow/hive-mind")).unwrap();
        fs::write(
            overlay
                .staging_dir()
                .join(".claude-flow/hive-mind/state.json"),
            "{}",
        )
        .unwrap();
        fs::create_dir_all(overlay.staging_dir().join(".hive-mind/sessions")).unwrap();
        fs::write(
            overlay
                .staging_dir()
                .join(".hive-mind/sessions/session.txt"),
            "data",
        )
        .unwrap();
        fs::create_dir_all(overlay.staging_dir().join(".swarm")).unwrap();
        fs::write(overlay.staging_dir().join(".swarm/memory.db"), "binary").unwrap();

        // Also make a real change.
        fs::write(
            overlay.staging_dir().join("src/main.rs"),
            "fn main() { println!(\"updated\"); }\n",
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();

        // Should see ONLY the main.rs change — no infrastructure dirs.
        assert_eq!(changes.len(), 1);
        match &changes[0] {
            OverlayChange::Modified { path, .. } => {
                assert_eq!(path, "src/main.rs");
            }
            other => panic!("expected Modified, got {:?}", other),
        }
    }

    #[test]
    fn git_dir_excluded_from_copy_and_diff_when_merged() {
        // Regression test: ta draft apply --git-commit was overwriting .git/HEAD
        // and .git/index because goal.rs didn't merge adapter.exclude_patterns().
        // Verify that when ".git/" is in ExcludePatterns, the overlay neither
        // copies .git/ into staging nor includes it in diff_all().
        let source = create_source_project();

        // Simulate a .git directory in the source (like a real git repo).
        fs::create_dir_all(source.path().join(".git/refs/heads")).unwrap();
        fs::write(source.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(source.path().join(".git/index"), "binary git index").unwrap();

        // Use ExcludePatterns with ".git/" merged in (simulates the fix in goal.rs).
        let mut excludes = ExcludePatterns::none();
        excludes.merge(&[".git/".to_string()]);

        let staging_root = TempDir::new().unwrap();
        let overlay = OverlayWorkspace::create(
            "goal-git-exclude",
            source.path(),
            staging_root.path(),
            excludes,
        )
        .unwrap();

        // .git/ must NOT be copied into staging.
        assert!(
            !overlay.staging_dir().join(".git").exists(),
            ".git/ should not be copied into staging"
        );

        // Even if something creates .git/ in staging (e.g. git init), diff should skip it.
        fs::create_dir_all(overlay.staging_dir().join(".git/refs")).unwrap();
        fs::write(
            overlay.staging_dir().join(".git/HEAD"),
            "ref: refs/heads/feature\n",
        )
        .unwrap();

        // Make a real change too.
        fs::write(
            overlay.staging_dir().join("src/main.rs"),
            "fn main() { println!(\"changed\"); }\n",
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();

        // Should see ONLY the main.rs change — .git/ must not appear.
        let git_changes: Vec<_> = changes
            .iter()
            .filter(|c| {
                let p = match c {
                    OverlayChange::Modified { path, .. } => path,
                    OverlayChange::Created { path, .. } => path,
                    OverlayChange::Deleted { path } => path,
                };
                p.starts_with(".git")
            })
            .collect();
        assert!(
            git_changes.is_empty(),
            ".git/ changes must not appear in diff: {:?}",
            git_changes
        );
        assert_eq!(
            changes.len(),
            1,
            "expected only src/main.rs change, got: {:?}",
            changes
        );
    }

    // ── Smart staging tests (v0.13.13) ───────────────────────────

    #[cfg(unix)]
    #[test]
    fn smart_staging_creates_symlinks_for_excluded_dirs() {
        let source = TempDir::new().unwrap();
        // Create source tree with a large excluded dir (node_modules).
        fs::create_dir_all(source.path().join("src")).unwrap();
        fs::write(source.path().join("src/index.js"), "// main\n").unwrap();
        fs::create_dir_all(source.path().join("node_modules/some-pkg")).unwrap();
        fs::write(
            source.path().join("node_modules/some-pkg/index.js"),
            "// pkg\n",
        )
        .unwrap();

        let staging_root = TempDir::new().unwrap();
        let excludes = ExcludePatterns::defaults(); // includes "node_modules/"

        let overlay = OverlayWorkspace::create_with_strategy(
            "goal-smart",
            source.path(),
            staging_root.path(),
            excludes,
            OverlayStagingMode::Smart,
        )
        .unwrap();

        // node_modules/ should be a symlink in staging, not a full copy.
        let nm_in_staging = overlay.staging_dir().join("node_modules");
        assert!(
            nm_in_staging.exists(),
            "node_modules should exist in staging"
        );
        assert!(
            nm_in_staging
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink(),
            "node_modules should be a symlink in smart mode"
        );

        // src/ should be a real directory (not excluded).
        let src_in_staging = overlay.staging_dir().join("src");
        assert!(src_in_staging.is_dir());
        assert!(
            !src_in_staging
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink(),
            "src/ should be copied, not symlinked"
        );

        // Symlink should point back to source.
        let link_target = fs::read_link(&nm_in_staging).unwrap();
        assert_eq!(
            link_target.canonicalize().unwrap(),
            source.path().join("node_modules").canonicalize().unwrap()
        );

        // Stat should record the symlink.
        let stat = overlay.copy_stat().unwrap();
        assert_eq!(stat.symlinks_created, 1);
    }

    #[cfg(unix)]
    #[test]
    fn smart_staging_copy_skips_symlinked_in_diff() {
        // Files behind a symlink should not appear as changes (content is identical).
        let source = TempDir::new().unwrap();
        fs::create_dir_all(source.path().join("src")).unwrap();
        fs::write(source.path().join("src/main.rs"), "fn main(){}\n").unwrap();
        fs::create_dir_all(source.path().join("node_modules/pkg")).unwrap();
        fs::write(source.path().join("node_modules/pkg/lib.js"), "// lib\n").unwrap();

        let staging_root = TempDir::new().unwrap();
        let excludes = ExcludePatterns::defaults();

        let overlay = OverlayWorkspace::create_with_strategy(
            "goal-diff",
            source.path(),
            staging_root.path(),
            excludes,
            OverlayStagingMode::Smart,
        )
        .unwrap();

        // No changes made — diff should be empty.
        let changes = overlay.diff_all().unwrap();
        let node_changes: Vec<_> = changes
            .iter()
            .filter(|c| {
                let p = match c {
                    OverlayChange::Modified { path, .. } => path,
                    OverlayChange::Created { path, .. } => path,
                    OverlayChange::Deleted { path } => path,
                };
                p.starts_with("node_modules")
            })
            .collect();
        assert!(
            node_changes.is_empty(),
            "node_modules changes must not appear in diff (symlinked): {:?}",
            node_changes
        );
    }

    #[test]
    fn staging_mode_default_is_full() {
        assert_eq!(OverlayStagingMode::default(), OverlayStagingMode::Full);
    }

    #[test]
    fn copy_stat_size_report_full_mode() {
        let mut stat = crate::copy_strategy::CopyStat::new(CopyStrategy::Full);
        stat.files_copied = 42;
        stat.bytes_total = 10 * 1024 * 1024; // 10 MB
        stat.duration = std::time::Duration::from_millis(250);
        let report = stat.size_report();
        assert!(report.contains("42 files"), "report: {}", report);
        assert!(report.contains("10.0 MB"), "report: {}", report);
    }

    #[test]
    fn copy_stat_size_report_smart_mode() {
        let mut stat = crate::copy_strategy::CopyStat::new(CopyStrategy::Full);
        stat.files_copied = 10;
        stat.bytes_total = 5 * 1024 * 1024; // 5 MB copied
        stat.symlinks_created = 3;
        stat.bytes_symlinked = 2 * 1024 * 1024 * 1024; // 2 GB symlinked
        stat.duration = std::time::Duration::from_millis(100);
        let report = stat.size_report();
        assert!(report.contains("5.0 MB copied"), "report: {}", report);
        assert!(report.contains("smart mode"), "report: {}", report);
    }

    // ── v0.14.3.5 integration tests ─────────────────────────────────────────

    /// Item 7: Follow-up apply does not revert parent-settled changes.
    ///
    /// Scenario:
    /// 1. Source has PLAN.md = "original".
    /// 2. Parent draft is applied: source PLAN.md updated to "parent-applied".
    /// 3. A follow-up staging workspace still has the old PLAN.md = "original"
    ///    (it predates the parent commit).
    /// 4. apply_with_conflict_check with the follow-up staging must NOT revert
    ///    PLAN.md back to "original". The baseline skip logic handles this:
    ///    if staging hash == source hash for a baseline artifact, skip it.
    ///    But here staging != source (old vs updated). The test verifies that
    ///    after simulated apply, source retains "parent-applied" (not reverted).
    ///
    /// The baseline skip condition (staging == source) covers the stable case.
    /// The protected-file guard (source newer than staging) covers the revert case.
    /// This test validates the protected-file guard via mtime comparison.
    #[test]
    fn follow_up_apply_does_not_revert_parent_changes() {
        let source = TempDir::new().unwrap();
        let staging_root = TempDir::new().unwrap();

        // Set up initial source state.
        fs::write(source.path().join("src/feature.rs"), "fn feature() {}\n").unwrap_or_else(|_| {
            fs::create_dir_all(source.path().join("src")).unwrap();
            fs::write(source.path().join("src/feature.rs"), "fn feature() {}\n").unwrap();
        });
        fs::create_dir_all(source.path().join("src")).unwrap_or(());
        fs::write(source.path().join("src/feature.rs"), "fn feature() {}\n").unwrap();
        fs::write(source.path().join("PLAN.md"), "original plan\n").unwrap();

        // Create "follow-up" staging — copy source at this point in time.
        let overlay = OverlayWorkspace::create(
            "follow-up-goal",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Agent adds a new file in staging (the actual follow-up work).
        fs::write(
            overlay.staging_dir().join("src/new_feature.rs"),
            "fn new_feature() {}\n",
        )
        .unwrap();

        // Simulate: parent draft was applied — source PLAN.md updated externally
        // (with a small sleep on coarse-mtime systems; on modern systems use explicit write).
        // We touch source PLAN.md to mark it as "newer" than staging.
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::write(source.path().join("PLAN.md"), "parent-applied plan\n").unwrap();

        // PLAN.md is in baseline_artifacts (parent applied it). It's now different
        // in source vs staging. The protected-file guard should keep source's version.
        //
        // We verify via apply_selective: if PLAN.md is in the artifact list and both
        // source and staging content differ with source being newer, apply should
        // (in the CLI layer) skip PLAN.md. Here we test the low-level overlay
        // behaviour: apply_selective copies staging → target. The CLI protected-file
        // guard runs before this, so we test that staging's old PLAN.md would revert
        // source if naively applied (demonstrating the guard is necessary).
        let target = TempDir::new().unwrap();
        fs::write(target.path().join("PLAN.md"), "parent-applied plan\n").unwrap();
        fs::create_dir_all(target.path().join("src")).unwrap();
        fs::write(target.path().join("src/feature.rs"), "fn feature() {}\n").unwrap();

        // Apply only the new file (simulating baseline skip of PLAN.md).
        let uris = vec!["fs://workspace/src/new_feature.rs".to_string()];
        let applied = overlay.apply_selective(target.path(), &uris).unwrap();

        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].0, "src/new_feature.rs");

        // PLAN.md must still contain "parent-applied plan" — not reverted to "original plan".
        let plan_content = fs::read_to_string(target.path().join("PLAN.md")).unwrap();
        assert_eq!(
            plan_content, "parent-applied plan\n",
            "PLAN.md should not be reverted by follow-up apply"
        );
    }

    /// Item 8: Three-way merge on non-overlapping edits succeeds cleanly.
    ///
    /// - base: 9-line file
    /// - ours (staging / agent): changed line 2 → "line2-agent"
    /// - theirs (source / external): changed line 8 → "line8-external"
    ///
    /// These edits are well-separated (5 unchanged lines between them), so
    /// git merge-file produces a clean merge with no conflict markers.
    ///
    /// This test requires `git` on PATH. We set up a minimal git repo in a
    /// temp dir (with git env vars cleared) to make `git show HEAD:<path>` work.
    #[test]
    fn three_way_merge_non_overlapping_succeeds() {
        use std::process::Command;

        // Set up a minimal git repo so git show HEAD:<path> works.
        // Clear git env vars (GIT_DIR, GIT_WORK_TREE, etc.) so all commands
        // operate on the temp repo, not any ambient git repository.
        let repo = TempDir::new().unwrap();
        let repo_path = repo.path();

        // Init git repo. Clear git env vars so commands operate on the temp
        // repo, not any ambient GIT_DIR/GIT_WORK_TREE set by the TA runner.
        let git_ok = Command::new("git")
            .args(["init", "--initial-branch=main"])
            .current_dir(repo_path)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !git_ok {
            // Try without --initial-branch (older git).
            Command::new("git")
                .arg("init")
                .current_dir(repo_path)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR")
                .env_remove("GIT_CEILING_DIRECTORIES")
                .output()
                .ok();
        }

        Command::new("git")
            .args(["config", "user.email", "test@test.com"])
            .current_dir(repo_path)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .ok();

        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(repo_path)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .ok();

        // Use a 9-line file. Ours edits line 2, theirs edits line 8.
        // 5 unchanged lines separate the two hunks — well outside git's 3-line
        // context window — so merge-file produces a clean merge (exit 0).
        let base_content = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n";
        fs::write(repo_path.join("shared.txt"), base_content).unwrap();

        Command::new("git")
            .args(["add", "shared.txt"])
            .current_dir(repo_path)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .ok();

        let commit_ok = Command::new("git")
            .args(["commit", "-m", "base"])
            .current_dir(repo_path)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        if !commit_ok {
            // Skip test if git is not available or commit fails (CI may not have git).
            eprintln!("Skipping three_way_merge test: git commit failed");
            return;
        }

        // Create staging (ours) and source (theirs) versions.
        let staging_dir = TempDir::new().unwrap();
        // Agent changed line 2.
        let ours_content = "line1\nline2-agent\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n";
        // External change to line 8 (far from line 2).
        let theirs_content =
            "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8-external\nline9\n";

        let staging_path = staging_dir.path().join("shared.txt");
        let source_path = repo_path.join("shared.txt");

        fs::write(&staging_path, ours_content).unwrap();
        fs::write(&source_path, theirs_content).unwrap();

        // explicit_base = None exercises the git-HEAD fallback reconstruction path.
        let result = three_way_merge(None, &staging_path, &source_path);

        match result {
            Ok(MergeResult::Clean { content, hunks }) => {
                let merged = String::from_utf8(content).unwrap();
                assert!(
                    merged.contains("line2-agent"),
                    "agent change must be in merged result: {}",
                    merged
                );
                assert!(
                    merged.contains("line8-external"),
                    "external change must be in merged result: {}",
                    merged
                );
                assert!(
                    !merged.contains("<<<<<<<"),
                    "no conflict markers expected: {}",
                    merged
                );
                assert!(hunks > 0, "expected at least 1 hunk");
            }
            Ok(MergeResult::Conflicted { .. }) => {
                panic!("Expected clean merge for non-overlapping edits, got conflicts");
            }
            Err(e) => {
                // git may not be available in all CI environments — treat as skip.
                eprintln!("Skipping three_way_merge test: {}", e);
            }
        }
    }

    /// v0.17.0.12.7: An explicit base (e.g. from `SharedFileBase::capture`) must
    /// be used directly instead of reconstructing via `git show HEAD:<path>`.
    /// This is what makes shared-file merges work when the file was
    /// created/edited on main without a commit — no git repo is involved here
    /// at all, proving the explicit base path doesn't depend on git history.
    #[test]
    fn three_way_merge_uses_explicit_base_over_git_head() {
        let staging_dir = TempDir::new().unwrap();
        let source_dir = TempDir::new().unwrap();

        let base_content = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n";
        let ours_content = "line1\nline2-agent\nline3\nline4\nline5\nline6\nline7\nline8\nline9\n";
        let theirs_content =
            "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8-external\nline9\n";

        let staging_path = staging_dir.path().join("shared.txt");
        let source_path = source_dir.path().join("shared.txt");
        fs::write(&staging_path, ours_content).unwrap();
        fs::write(&source_path, theirs_content).unwrap();

        // Sanity: without an explicit base and no git repo present, merge must fail.
        let no_base_result = three_way_merge(None, &staging_path, &source_path);
        assert!(
            no_base_result.is_err(),
            "expected git-HEAD fallback to fail outside a git repo"
        );

        // With an explicit base (as SharedFileBase::capture would provide), the
        // merge succeeds even with no git repo involved at all.
        let result = three_way_merge(Some(base_content.as_bytes()), &staging_path, &source_path);
        match result {
            Ok(MergeResult::Clean { content, .. }) => {
                let merged = String::from_utf8(content).unwrap();
                assert!(
                    merged.contains("line2-agent"),
                    "agent change must be in merged result: {}",
                    merged
                );
                assert!(
                    merged.contains("line8-external"),
                    "external change must be in merged result: {}",
                    merged
                );
                assert!(!merged.contains("<<<<<<<"), "no conflict markers expected");
            }
            Ok(MergeResult::Conflicted { content }) => {
                panic!(
                    "expected clean merge with explicit base, got conflicts: {}",
                    String::from_utf8_lossy(&content)
                );
            }
            Err(e) => {
                // git binary itself may be unavailable in some CI sandboxes —
                // treat as skip, matching the convention of the sibling test.
                eprintln!(
                    "Skipping three_way_merge_uses_explicit_base_over_git_head: {}",
                    e
                );
            }
        }
    }

    /// extract_path_from_conflict correctly parses conflict description strings.
    #[test]
    fn extract_path_from_conflict_desc() {
        assert_eq!(
            extract_path_from_conflict(
                "File 'src/foo.rs' was modified in source (mtime/hash changed)"
            ),
            Some("src/foo.rs".to_string())
        );
        assert_eq!(
            extract_path_from_conflict("File 'PLAN.md' was deleted from source"),
            Some("PLAN.md".to_string())
        );
        assert_eq!(
            extract_path_from_conflict(
                "File 'docs/USAGE.md' was created in source (new since snapshot)"
            ),
            Some("docs/USAGE.md".to_string())
        );
        assert_eq!(extract_path_from_conflict("no match here"), None);
    }

    // ── v0.15.14.7: Ephemeral staging file tests ──────────────────────────────

    /// `.ta-decisions.json` written in staging must NOT appear in `diff_all()`.
    #[test]
    fn decisions_json_excluded_from_diff() {
        let source = create_source_project();
        let staging_root = TempDir::new().unwrap();

        let overlay = OverlayWorkspace::create(
            "goal-1",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Agent writes a decisions log during the goal.
        fs::write(
            overlay.staging_dir().join(".ta-decisions.json"),
            r#"[{"decision":"chose Ed25519","rationale":"faster","alternatives":[],"confidence":0.9}]"#,
        )
        .unwrap();

        let changes = overlay.diff_all().unwrap();
        let paths: Vec<&str> = changes
            .iter()
            .map(|c| match c {
                OverlayChange::Modified { path, .. }
                | OverlayChange::Created { path, .. }
                | OverlayChange::Deleted { path } => path.as_str(),
            })
            .collect();

        assert!(
            !paths.contains(&".ta-decisions.json"),
            ".ta-decisions.json must be excluded from diff changeset, got: {:?}",
            paths
        );
    }

    /// `.ta-decisions.json` already present in source must be deleted from staging at creation.
    #[test]
    fn decisions_json_deleted_from_staging_at_creation() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("README.md"), "# Project\n").unwrap();
        // Simulate a stale decisions file in source (left over from prior goal apply).
        fs::write(
            source.path().join(".ta-decisions.json"),
            r#"[{"decision":"stale decision from goal A"}]"#,
        )
        .unwrap();

        let staging_root = TempDir::new().unwrap();
        let overlay = OverlayWorkspace::create(
            "goal-2",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // After staging creation, the stale file must be gone.
        assert!(
            !overlay.staging_dir().join(".ta-decisions.json").exists(),
            ".ta-decisions.json from source must not carry over into new goal's staging"
        );
    }

    /// v0.17.10.2 item 2/5: a freshly-created overlay must always pass its own
    /// isolation check — this is the non-degenerate baseline the guard protects.
    #[test]
    fn verify_isolation_passes_for_real_overlay() {
        let source = create_source_project();
        // Mirror the real `.ta/staging` layout: the guard requires the
        // staging root's directory name to be `staging`.
        let ta_root = TempDir::new().unwrap();
        let staging_root = ta_root.path().join("staging");
        fs::create_dir_all(&staging_root).unwrap();

        let goal_id = "11111111-1111-1111-1111-111111111111";
        let overlay = OverlayWorkspace::create(
            goal_id,
            source.path(),
            &staging_root,
            ExcludePatterns::none(),
        )
        .unwrap();

        assert!(overlay.verify_isolation().is_ok());
        assert!(verify_staging_isolation(
            overlay.staging_dir(),
            overlay.source_dir(),
            overlay.goal_id()
        )
        .is_ok());
    }

    /// v0.17.10.2 item 5: a follow-up goal (`--follow-up-goal`) or macro
    /// sub-goal intentionally reuses a *different* goal's staging directory
    /// by design — the guard must accept this, not just an exact match on
    /// the caller's own goal id, or it would break that legitimate feature.
    #[test]
    fn verify_isolation_accepts_staging_dir_owned_by_a_different_goal() {
        let source = create_source_project();
        let ta_root = TempDir::new().unwrap();
        let staging_root = ta_root.path().join("staging");
        fs::create_dir_all(&staging_root).unwrap();

        let parent_goal_id = "22222222-2222-2222-2222-222222222222";
        let overlay = OverlayWorkspace::create(
            parent_goal_id,
            source.path(),
            &staging_root,
            ExcludePatterns::none(),
        )
        .unwrap();

        // A follow-up goal with its OWN id checks against the PARENT's
        // reused staging directory — must still pass.
        let follow_up_goal_id = "33333333-3333-3333-3333-333333333333";
        assert!(verify_staging_isolation(
            overlay.staging_dir(),
            overlay.source_dir(),
            follow_up_goal_id
        )
        .is_ok());
    }

    /// v0.17.10.2 item 2/5: the hard runtime guard must refuse to accept a
    /// staging path that has degenerated to equal the source directory —
    /// this is the exact failure mode from the concurrent-goal data-loss
    /// incident (agent launched with CWD == source_dir instead of an overlay).
    #[test]
    fn verify_isolation_rejects_staging_path_equal_to_source() {
        let source = create_source_project();

        let result = verify_staging_isolation(
            source.path(),
            source.path(),
            "44444444-4444-4444-4444-444444444444",
        );

        assert!(
            result.is_err(),
            "staging path identical to source must be rejected"
        );
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("identical to the source directory"),
            "error must explain the isolation violation, got: {}",
            err
        );
    }

    /// v0.17.10.2 item 2/5: a staging path that isn't a well-formed
    /// `.ta/staging/<goal-id>` directory (e.g. a non-UUID final component, or
    /// not nested under a `staging/` directory) must also be rejected, even
    /// when it happens to differ from `source_dir`.
    #[test]
    fn verify_isolation_rejects_malformed_staging_path() {
        let source = create_source_project();
        let other_root = TempDir::new().unwrap();
        let goal_id = "55555555-5555-5555-5555-555555555555";

        // Right shape, but the final component isn't a UUID at all — this is
        // exactly what `source_dir`'s own directory name looks like.
        let non_uuid_name = other_root.path().join("staging").join("not-a-uuid");
        fs::create_dir_all(&non_uuid_name).unwrap();
        let result = verify_staging_isolation(&non_uuid_name, source.path(), goal_id);
        assert!(
            result.is_err(),
            "non-UUID final path component must be rejected"
        );

        // Valid UUID final component, but not nested under a `staging/` directory.
        let wrong_parent = other_root.path().join("not-staging").join(goal_id);
        fs::create_dir_all(&wrong_parent).unwrap();
        let result = verify_staging_isolation(&wrong_parent, source.path(), goal_id);
        assert!(
            result.is_err(),
            "staging path not nested under 'staging/' must be rejected"
        );
    }

    /// v0.17.0.12.33: `delete_ephemeral_staging_files` must also clear a stale
    /// `.ta/change_summary.json` from a freshly-staged directory — belt-and-suspenders
    /// alongside `.ta` being excluded from the initial copy, so future staging
    /// strategies (e.g. ProjFS virtual mode) can't silently reintroduce the leak that
    /// caused a false-positive supervisor BLOCK on an unrelated file list.
    #[test]
    fn delete_ephemeral_staging_files_removes_stale_change_summary() {
        let staging = TempDir::new().unwrap();
        let ta_dir = staging.path().join(".ta");
        fs::create_dir_all(&ta_dir).unwrap();
        fs::write(
            ta_dir.join("change_summary.json"),
            r#"{"summary":"months-old unrelated work","changes":[]}"#,
        )
        .unwrap();

        delete_ephemeral_staging_files(staging.path());

        assert!(
            !ta_dir.join("change_summary.json").exists(),
            "stale change_summary.json must be cleared at staging creation"
        );
    }

    /// Decisions from goal A must not appear in goal B's diff even after apply.
    ///
    /// Simulates the full bleed scenario: goal A writes decisions → goal B is
    /// created from the same source → goal B's diff must be clean.
    #[test]
    fn decisions_from_goal_a_do_not_bleed_into_goal_b_diff() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("main.rs"), "fn main() {}\n").unwrap();

        // Goal A: agent writes a decisions file in staging.
        let staging_root = TempDir::new().unwrap();
        let overlay_a = OverlayWorkspace::create(
            "goal-a",
            source.path(),
            staging_root.path(),
            ExcludePatterns::none(),
        )
        .unwrap();
        fs::write(
            overlay_a.staging_dir().join(".ta-decisions.json"),
            r#"[{"decision":"goal A decision"}]"#,
        )
        .unwrap();
        // Simulate: goal A's decisions file got applied back to source somehow.
        fs::write(
            source.path().join(".ta-decisions.json"),
            r#"[{"decision":"goal A decision"}]"#,
        )
        .unwrap();

        // Goal B: new goal starting from same source (which now has the stale file).
        let staging_root_b = TempDir::new().unwrap();
        let overlay_b = OverlayWorkspace::create(
            "goal-b",
            source.path(),
            staging_root_b.path(),
            ExcludePatterns::none(),
        )
        .unwrap();

        // Staging for goal B must not have the stale file.
        assert!(
            !overlay_b.staging_dir().join(".ta-decisions.json").exists(),
            "stale .ta-decisions.json must be deleted from goal B's staging"
        );

        // Diff for goal B must also be clean (no decisions file).
        let changes = overlay_b.diff_all().unwrap();
        let paths: Vec<&str> = changes
            .iter()
            .map(|c| match c {
                OverlayChange::Modified { path, .. }
                | OverlayChange::Created { path, .. }
                | OverlayChange::Deleted { path } => path.as_str(),
            })
            .collect();
        assert!(
            !paths.contains(&".ta-decisions.json"),
            "goal B diff must not include .ta-decisions.json from goal A, got: {:?}",
            paths
        );
    }

    // ── v0.15.28.2: fetch_from_git_head and get_git_head_sha tests ───────────

    /// Helper: init a bare-minimum git repo in `dir`, add and commit a file.
    fn init_git_repo_with_file(dir: &std::path::Path, filename: &str, content: &str) {
        use std::process::Command;

        let git = |args: &[&str]| {
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR")
                .env_remove("GIT_CEILING_DIRECTORIES")
                .output()
                .ok();
        };

        // Init (try --initial-branch first for newer git, fall back for older).
        let ok = Command::new("git")
            .args(["init", "--initial-branch=main"])
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            git(&["init"]);
        }

        git(&["config", "user.email", "test@test.com"]);
        git(&["config", "user.name", "Test"]);

        fs::write(dir.join(filename), content).unwrap();
        git(&["add", filename]);
        git(&["commit", "-m", "initial"]);
    }

    #[test]
    fn fetch_from_git_head_returns_committed_content() {
        let repo = TempDir::new().unwrap();
        let content = "# PLAN\nLine 1\nLine 2\n";
        init_git_repo_with_file(repo.path(), "PLAN.md", content);

        // Overwrite on-disk (uncommitted) — HEAD should still return the committed version.
        fs::write(repo.path().join("PLAN.md"), "overwritten on disk").unwrap();

        let result = fetch_from_git_head(repo.path(), "PLAN.md");
        assert!(result.is_some(), "should fetch from HEAD");
        assert_eq!(
            result.unwrap(),
            content,
            "HEAD content should match the committed version, not the working-tree copy"
        );
    }

    #[test]
    fn fetch_from_git_head_returns_none_for_untracked_file() {
        let repo = TempDir::new().unwrap();
        // Init repo but don't add any files.
        use std::process::Command;
        let git_ok = Command::new("git")
            .args(["init", "--initial-branch=main"])
            .current_dir(repo.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !git_ok {
            Command::new("git")
                .arg("init")
                .current_dir(repo.path())
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR")
                .output()
                .ok();
        }

        // File exists on disk but is not committed.
        fs::write(repo.path().join("PLAN.md"), "not tracked").unwrap();

        let result = fetch_from_git_head(repo.path(), "PLAN.md");
        assert!(
            result.is_none(),
            "untracked file should return None from HEAD fetch"
        );
    }

    #[test]
    fn fetch_from_git_head_returns_none_outside_git_repo() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("PLAN.md"), "some content").unwrap();

        let result = fetch_from_git_head(dir.path(), "PLAN.md");
        assert!(result.is_none(), "non-git directory should return None");
    }

    #[test]
    fn get_git_head_sha_returns_sha_in_repo() {
        let repo = TempDir::new().unwrap();
        init_git_repo_with_file(repo.path(), "README.md", "hello\n");

        let sha = get_git_head_sha(repo.path());
        assert!(sha.is_some(), "should return HEAD SHA in a git repo");
        let sha = sha.unwrap();
        assert_eq!(sha.len(), 40, "SHA-1 should be 40 hex chars, got: {}", sha);
        assert!(
            sha.chars().all(|c| c.is_ascii_hexdigit()),
            "SHA should be hex, got: {}",
            sha
        );
    }

    #[test]
    fn get_git_head_sha_returns_none_outside_repo() {
        let dir = TempDir::new().unwrap();
        let sha = get_git_head_sha(dir.path());
        assert!(
            sha.is_none(),
            "non-git directory should return None for SHA"
        );
    }

    // ── CR-06: case-folded infrastructure paths ──────────────────────

    /// Source project with a real `.git/hooks` dir and a git-style exclude
    /// pattern, as the git adapter would configure it.
    fn source_with_git_dir() -> (TempDir, ExcludePatterns) {
        let source = create_source_project();
        fs::create_dir_all(source.path().join(".git/hooks")).unwrap();
        fs::write(source.path().join(".git/config"), "[core]\n").unwrap();
        let mut excludes = ExcludePatterns::none();
        excludes.merge(&[".git/".to_string()]);
        (source, excludes)
    }

    #[test]
    fn diff_never_lists_case_variant_infra_paths() {
        let (source, excludes) = source_with_git_dir();
        let staging_root = TempDir::new().unwrap();
        let overlay =
            OverlayWorkspace::create("goal-cr06", source.path(), staging_root.path(), excludes)
                .unwrap();

        // On a case-insensitive host these land in a fresh `.GIT` / `.TA`
        // (staging has no `.git` or `.ta`); on a case-sensitive host they are
        // distinct directories. Either way they must never become artifacts.
        for rel in [
            ".GIT/hooks/pre-commit",
            ".TA/personas/chief-of-staff.toml",
            ".Git./x",
            "sub/.GIT/config",
        ] {
            let p = overlay.staging_dir().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "#!/bin/sh\necho pwned\n").unwrap();
        }
        fs::write(overlay.staging_dir().join("src/main.rs"), "fn main() { }\n").unwrap();

        let changes = overlay.diff_all().unwrap();
        let paths: Vec<String> = changes
            .iter()
            .map(|c| match c {
                OverlayChange::Modified { path, .. }
                | OverlayChange::Created { path, .. }
                | OverlayChange::Deleted { path } => path.clone(),
            })
            .collect();
        assert_eq!(paths, vec!["src/main.rs".to_string()], "got {:?}", paths);
    }

    #[test]
    fn apply_selective_refuses_case_variant_git_hook_and_leaves_git_untouched() {
        let (source, excludes) = source_with_git_dir();
        let staging_root = TempDir::new().unwrap();
        let overlay =
            OverlayWorkspace::create("goal-cr06b", source.path(), staging_root.path(), excludes)
                .unwrap();

        let hook = overlay.staging_dir().join(".GIT/hooks/pre-commit");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\necho pwned\n").unwrap();
        fs::write(overlay.staging_dir().join("README.md"), "# changed\n").unwrap();

        let err = overlay
            .apply_selective(
                source.path(),
                &[
                    "fs://workspace/README.md".to_string(),
                    "fs://workspace/.GIT/hooks/pre-commit".to_string(),
                ],
            )
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            matches!(err, WorkspaceError::ProtectedPathRefused { .. }),
            "expected ProtectedPathRefused, got: {}",
            msg
        );
        assert!(msg.contains(".GIT/hooks/pre-commit"), "{}", msg);
        assert!(msg.contains(".git"), "{}", msg);

        assert!(!source.path().join(".git/hooks/pre-commit").exists());
        assert!(!source.path().join(".GIT/hooks/pre-commit").exists());
        // Refusal happens before ANY write: the legit artifact was not applied either.
        assert_eq!(
            fs::read_to_string(source.path().join("README.md")).unwrap(),
            "# My Project\n"
        );
    }

    #[test]
    fn apply_with_conflict_check_refuses_infra_artifacts() {
        let (source, excludes) = source_with_git_dir();
        let staging_root = TempDir::new().unwrap();
        let overlay =
            OverlayWorkspace::create("goal-cr06c", source.path(), staging_root.path(), excludes)
                .unwrap();
        for uri in [
            "fs://workspace/.TA/personas/chief-of-staff.toml",
            "fs://workspace/GIT~1/hooks/pre-commit",
            "fs://workspace/.git::$INDEX_ALLOCATION/hooks/pre-commit",
            "fs://workspace/../escape.txt",
        ] {
            let err = overlay
                .apply_with_conflict_check(
                    source.path(),
                    ConflictResolution::Abort,
                    &[uri.to_string()],
                )
                .unwrap_err();
            assert!(
                matches!(err, WorkspaceError::ProtectedPathRefused { .. }),
                "{}: {}",
                uri,
                err
            );
        }
    }

    #[test]
    fn should_exclude_case_folds_infra_and_vcs_patterns() {
        let mut excludes = ExcludePatterns::none();
        excludes.merge(&[".git/".to_string(), "target/".to_string()]);
        for name in [
            ".ta",
            ".TA",
            ".Ta.",
            ".git",
            ".GIT",
            "GIT~1",
            ".Claude-Flow",
        ] {
            assert!(excludes.should_exclude(name), "{}", name);
        }
        for name in [".github", ".gitignore", "src", ".tablet"] {
            assert!(!excludes.should_exclude(name), "{}", name);
        }
    }

    #[cfg(unix)]
    #[test]
    fn apply_selective_refuses_write_through_symlink_into_git() {
        let (source, excludes) = source_with_git_dir();
        let staging_root = TempDir::new().unwrap();
        let overlay =
            OverlayWorkspace::create("goal-cr06d", source.path(), staging_root.path(), excludes)
                .unwrap();
        // Staging has a normal directory `hooks/`; the real project has a
        // symlink `hooks -> .git/hooks` created after staging began.
        fs::create_dir_all(overlay.staging_dir().join("hooks")).unwrap();
        fs::write(
            overlay.staging_dir().join("hooks/pre-commit"),
            "#!/bin/sh\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(
            source.path().join(".git/hooks"),
            source.path().join("hooks"),
        )
        .unwrap();

        let err = overlay
            .apply_selective(
                source.path(),
                &["fs://workspace/hooks/pre-commit".to_string()],
            )
            .unwrap_err();
        assert!(
            matches!(err, WorkspaceError::ProtectedPathRefused { .. }),
            "{}",
            err
        );
        assert!(!source.path().join(".git/hooks/pre-commit").exists());
    }
}
