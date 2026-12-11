//! A throwaway copy of the owner's tree for the gates that run after approval
//! (`ta draft apply` and `ta release-set cut`).
//!
//! Those gates used to run in the real project directory with the owner's full
//! environment, so a build script, test or `Makefile` target in the approved code could
//! write anywhere the owner can. They now run inside the verification sandbox, in a copy
//! made here: the copy is the only place they can write, and it is deleted afterwards.
//!
//! The copy holds the files the owner's tree would commit (tracked files, plus untracked
//! files that are not ignored, for the working-tree source; exactly the committed files,
//! for the release-branch source). It never holds `.git`, `.ta` or other tool state. A
//! gate that needs git state (`git diff --exit-code`, a version stamp read from `git`)
//! finds a fresh one-commit repository of the copied files, made on the host with the
//! owner's git configuration, hooks and remotes left out.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ta_workspace::path_safety::is_infrastructure_component;

/// Where the files of the copy come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopySource {
    /// The project directory as it is now: tracked files and untracked files that are
    /// not ignored (what `git add -A` would commit). Used by `ta draft apply`, where the
    /// merged result, the version bump and the PLAN.md update are already in the tree.
    WorkingTree,
    /// The committed files of `HEAD` only: no untracked file, no local edit. Used by
    /// `ta release-set cut`, which gates what it is about to push.
    Head,
}

impl CopySource {
    pub(crate) fn describe(self) -> &'static str {
        match self {
            CopySource::WorkingTree => "the working tree (tracked and untracked, not ignored)",
            CopySource::Head => "the committed files of HEAD",
        }
    }
}

/// A copy of the tree in a temporary directory, removed by [`GateCopy::remove`] or when
/// dropped.
pub(crate) struct GateCopy {
    // Holds the tree and, for `Head`, the throwaway index file.
    root: tempfile::TempDir,
    tree: PathBuf,
    /// Files copied.
    pub files: usize,
    /// Whether the copy has a fresh one-commit git repository.
    pub git_state: bool,
}

impl GateCopy {
    /// The directory the gates run in.
    pub(crate) fn path(&self) -> &Path {
        &self.tree
    }

    /// Delete the copy. A failure is reported, not hidden, so a stuck copy (a gate left
    /// read-only files in it) is not forgotten on disk.
    pub(crate) fn remove(self) {
        let shown = self.root.path().display().to_string();
        if let Err(e) = self.root.close() {
            tracing::warn!(path = %shown, error = %e, "could not remove the gate copy");
            eprintln!(
                "  [warn] Could not remove the gate copy {shown}: {e}. It holds only a copy of \
                 your files; delete it by hand."
            );
        }
    }
}

/// `git` on the host, never inheriting a repository selection from the environment
/// (a hook or `git rebase --exec` parent may have exported `GIT_DIR`).
fn git_host(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_NAMESPACE");
    cmd
}

fn run_git(mut cmd: Command, what: &str) -> Result<Vec<u8>, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("could not run `git {what}`: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`git {what}` failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

fn is_git_work_tree(root: &Path) -> bool {
    git_host(root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Whether a relative path may be copied: it stays inside the tree and passes through no
/// version-control or TA state directory.
fn copyable(rel: &Path) -> bool {
    use std::path::Component;
    let mut any = false;
    for c in rel.components() {
        match c {
            Component::Normal(name) => {
                if is_infrastructure_component(&name.to_string_lossy()) {
                    return false;
                }
                any = true;
            }
            _ => return false,
        }
    }
    any
}

/// Copy one file or symlink to `dest/<rel>`. Returns `Ok(false)` for something that is
/// neither (a directory such as a submodule entry, or a path that is gone).
fn copy_entry(src_root: &Path, dest_root: &Path, rel: &Path) -> Result<bool, String> {
    let src = src_root.join(rel);
    let dest = dest_root.join(rel);
    let meta = match std::fs::symlink_metadata(&src) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("could not read {}: {e}", src.display())),
    };
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let target = std::fs::read_link(&src)
                .map_err(|e| format!("could not read the link {}: {e}", src.display()))?;
            std::os::unix::fs::symlink(&target, &dest)
                .map_err(|e| format!("could not create the link {}: {e}", dest.display()))?;
            return Ok(true);
        }
        // Creating a link needs a privilege on Windows; the gate sees no entry there.
        #[cfg(not(unix))]
        return Ok(false);
    }
    if meta.is_file() {
        std::fs::copy(&src, &dest).map_err(|e| {
            format!(
                "could not copy {} to {}: {e}",
                src.display(),
                dest.display()
            )
        })?;
        return Ok(true);
    }
    Ok(false)
}

/// Paths of the working tree to copy, relative to `root`, from git when `root` is a work
/// tree (so ignored files such as `target/` are left out the way git leaves them out), or
/// from a directory walk with TA's default excludes otherwise.
fn working_tree_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    if is_git_work_tree(root) {
        let mut cmd = git_host(root);
        cmd.args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ]);
        let out = run_git(cmd, "ls-files --cached --others --exclude-standard")?;
        let mut files: Vec<PathBuf> = out
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned()))
            .collect();
        files.sort();
        files.dedup();
        return Ok(files);
    }
    let excludes = ta_workspace::ExcludePatterns::load(root);
    let mut files = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = root.join(&rel);
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| format!("could not list {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("could not list {}: {e}", dir.display()))?;
            let name = entry.file_name();
            let child = rel.join(&name);
            let ft = entry
                .file_type()
                .map_err(|e| format!("could not read {}: {e}", entry.path().display()))?;
            if ft.is_dir() {
                if is_infrastructure_component(&name.to_string_lossy())
                    || excludes.should_exclude(&name.to_string_lossy())
                {
                    continue;
                }
                stack.push(child);
            } else if !excludes.should_exclude(&name.to_string_lossy()) {
                files.push(child);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Export `HEAD` of the repository at `root` into `dest` with a throwaway index outside
/// the repository, so neither the real index nor the working tree is read or touched.
fn export_head(root: &Path, dest: &Path, index: &Path) -> Result<(), String> {
    if !is_git_work_tree(root) {
        return Err(format!(
            "{} is not a git work tree, so there is no HEAD to export.",
            root.display()
        ));
    }
    let mut read_tree = git_host(root);
    read_tree
        .env("GIT_INDEX_FILE", index)
        .args(["read-tree", "HEAD"]);
    run_git(read_tree, "read-tree HEAD")?;
    let mut prefix = dest.as_os_str().to_os_string();
    prefix.push(std::path::MAIN_SEPARATOR_STR);
    let mut checkout = git_host(root);
    checkout
        .env("GIT_INDEX_FILE", index)
        .args(["checkout-index", "-a", "-f", "--prefix"])
        .arg(prefix);
    run_git(checkout, "checkout-index -a --prefix=<gate copy>/")?;
    Ok(())
}

/// Give the copy a fresh one-commit git repository, made with the owner's configuration,
/// hooks and remotes left out. `Ok(false)` when git is not usable here.
fn init_git_state(tree: &Path, label: &str) -> bool {
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let git = |args: &[&str]| -> Result<(), String> {
        let mut cmd = git_host(tree);
        cmd.env("GIT_CONFIG_GLOBAL", null)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "ta-gate-copy")
            .env("GIT_AUTHOR_EMAIL", "ta-gate-copy@localhost")
            .env("GIT_COMMITTER_NAME", "ta-gate-copy")
            .env("GIT_COMMITTER_EMAIL", "ta-gate-copy@localhost")
            .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(["-c", "core.fsmonitor=false"])
            .args(args);
        run_git(cmd, &args.join(" ")).map(|_| ())
    };
    let message = format!("gate copy of {label}");
    let steps: [&[&str]; 3] = [
        &["init", "-q"],
        &["add", "-A"],
        &["commit", "-q", "--allow-empty", "-m", &message],
    ];
    for step in steps {
        if let Err(e) = git(step) {
            tracing::warn!(error = %e, "the gate copy has no git repository");
            eprintln!(
                "  [warn] The gate copy has no git state ({e}). A gate that runs `git` against \
                 the tree will fail."
            );
            return false;
        }
    }
    true
}

/// Make a copy of the tree at `project_root` inside `parent` (created if missing).
/// The `Err` text says what failed; the caller turns it into a refusal, never a pass.
pub(crate) fn make_gate_copy(
    project_root: &Path,
    parent: &Path,
    source: CopySource,
    label: &str,
) -> Result<GateCopy, String> {
    std::fs::create_dir_all(parent).map_err(|e| {
        format!(
            "could not create {} for the gate copy: {e}",
            parent.display()
        )
    })?;
    let root = tempfile::Builder::new()
        .prefix(".gate-copy-")
        .tempdir_in(parent)
        .map_err(|e| {
            format!(
                "could not create a gate copy under {}: {e}",
                parent.display()
            )
        })?;
    let tree = root.path().join("tree");
    std::fs::create_dir_all(&tree)
        .map_err(|e| format!("could not create {}: {e}", tree.display()))?;

    let files = match source {
        CopySource::WorkingTree => {
            let mut n = 0;
            for rel in working_tree_files(project_root)? {
                if copyable(&rel) && copy_entry(project_root, &tree, &rel)? {
                    n += 1;
                }
            }
            n
        }
        CopySource::Head => {
            export_head(project_root, &tree, &root.path().join("index"))?;
            // Tool state a commit carries (a tracked `.ta/` file, say) stays out of the
            // copy, as it does for the working-tree source.
            let mut n = 0;
            let mut stack = vec![PathBuf::new()];
            while let Some(rel) = stack.pop() {
                let dir = tree.join(&rel);
                for entry in std::fs::read_dir(&dir)
                    .map_err(|e| format!("could not list {}: {e}", dir.display()))?
                {
                    let entry =
                        entry.map_err(|e| format!("could not list {}: {e}", dir.display()))?;
                    let child = rel.join(entry.file_name());
                    let ft = entry
                        .file_type()
                        .map_err(|e| format!("could not read {}: {e}", entry.path().display()))?;
                    if !copyable(&child) {
                        let p = entry.path();
                        let removed = if ft.is_dir() {
                            std::fs::remove_dir_all(&p)
                        } else {
                            std::fs::remove_file(&p)
                        };
                        removed.map_err(|e| format!("could not remove {}: {e}", p.display()))?;
                    } else if ft.is_dir() {
                        stack.push(child);
                    } else {
                        n += 1;
                    }
                }
            }
            n
        }
    };
    let git_state = init_git_state(&tree, label);
    Ok(GateCopy {
        root,
        tree,
        files,
        git_state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let st = git_host(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@localhost")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@localhost")
            .args(args)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        std::fs::write(dir.path().join(".gitignore"), "target/\n").unwrap();
        std::fs::write(dir.path().join("tracked.txt"), "committed\n").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "// lib\n").unwrap();
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-q", "-m", "base"]);
        dir
    }

    #[test]
    fn working_tree_copy_has_edits_and_untracked_files_but_not_ignored_or_state() {
        let proj = repo();
        std::fs::write(proj.path().join("tracked.txt"), "edited\n").unwrap();
        std::fs::write(proj.path().join("new.txt"), "untracked\n").unwrap();
        std::fs::create_dir_all(proj.path().join("target")).unwrap();
        std::fs::write(proj.path().join("target/big.bin"), "ignored").unwrap();
        std::fs::create_dir_all(proj.path().join(".ta")).unwrap();
        std::fs::write(proj.path().join(".ta/secret"), "state").unwrap();
        let parent = tempfile::tempdir().unwrap();

        let copy =
            make_gate_copy(proj.path(), parent.path(), CopySource::WorkingTree, "t").expect("copy");
        let t = copy.path();
        assert_eq!(
            std::fs::read_to_string(t.join("tracked.txt")).unwrap(),
            "edited\n"
        );
        assert!(t.join("new.txt").is_file());
        assert!(t.join("src/lib.rs").is_file());
        assert!(!t.join("target").exists(), "ignored files stay out");
        assert!(!t.join(".ta").exists(), "TA state stays out");
        // The copy's own repository is fresh: one commit, the merged tree committed,
        // nothing left to diff.
        assert!(copy.git_state);
        let diff = git_host(t).args(["diff", "--exit-code"]).status().unwrap();
        assert!(diff.success(), "the copy's tree is its own baseline");
        let log = git_host(t)
            .args(["rev-list", "--count", "HEAD"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "1");
        // The real tree is untouched by making the copy.
        assert_eq!(
            std::fs::read_to_string(proj.path().join("tracked.txt")).unwrap(),
            "edited\n"
        );
        let path = copy.root.path().to_path_buf();
        copy.remove();
        assert!(!path.exists(), "the copy is deleted");
    }

    #[test]
    fn head_copy_has_only_committed_files_even_when_the_tree_is_dirty() {
        let proj = repo();
        std::fs::write(proj.path().join("tracked.txt"), "uncommitted edit\n").unwrap();
        std::fs::write(proj.path().join("untracked.txt"), "x\n").unwrap();
        let parent = tempfile::tempdir().unwrap();

        let copy = make_gate_copy(proj.path(), parent.path(), CopySource::Head, "t").expect("copy");
        let t = copy.path();
        assert_eq!(
            std::fs::read_to_string(t.join("tracked.txt")).unwrap(),
            "committed\n",
            "HEAD content, not the working tree's"
        );
        assert!(!t.join("untracked.txt").exists());
        assert!(t.join("src/lib.rs").is_file());
        // The real index is not used: the owner's staged state is unchanged.
        let status = git_host(proj.path())
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        let status = String::from_utf8_lossy(&status.stdout);
        assert!(status.contains(" M tracked.txt"), "{status}");
        assert!(status.contains("?? untracked.txt"), "{status}");
    }

    #[test]
    fn a_non_git_tree_is_copied_without_default_excludes_or_state() {
        let proj = tempfile::tempdir().unwrap();
        std::fs::write(proj.path().join("a.txt"), "a").unwrap();
        std::fs::create_dir_all(proj.path().join("target")).unwrap();
        std::fs::write(proj.path().join("target/x"), "x").unwrap();
        std::fs::create_dir_all(proj.path().join(".git")).unwrap();
        std::fs::write(proj.path().join(".git/config"), "x").unwrap();
        let parent = tempfile::tempdir().unwrap();

        let copy =
            make_gate_copy(proj.path(), parent.path(), CopySource::WorkingTree, "t").unwrap();
        assert!(copy.path().join("a.txt").is_file());
        assert!(!copy.path().join("target").exists());
        // The copy's own `.git` is the fresh one, not the project's.
        assert_ne!(
            std::fs::read_to_string(copy.path().join(".git/config")).unwrap_or_default(),
            "x"
        );
    }

    #[test]
    fn head_of_a_non_repository_is_an_error_not_an_empty_copy() {
        let proj = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let err = make_gate_copy(proj.path(), parent.path(), CopySource::Head, "t")
            .err()
            .expect("must refuse");
        assert!(err.contains("not a git work tree"), "{err}");
    }

    #[test]
    fn paths_through_state_directories_or_out_of_the_tree_are_not_copyable() {
        assert!(copyable(Path::new("src/lib.rs")));
        assert!(!copyable(Path::new(".ta/workflow.toml")));
        assert!(!copyable(Path::new("sub/.git/hooks/pre-commit")));
        assert!(!copyable(Path::new("../outside")));
        assert!(!copyable(Path::new("/abs")));
        assert!(!copyable(Path::new("")));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_recreated_as_a_link_not_followed() {
        let proj = repo();
        std::os::unix::fs::symlink("tracked.txt", proj.path().join("link")).unwrap();
        git(proj.path(), &["add", "-A"]);
        let parent = tempfile::tempdir().unwrap();
        let copy =
            make_gate_copy(proj.path(), parent.path(), CopySource::WorkingTree, "t").unwrap();
        let meta = std::fs::symlink_metadata(copy.path().join("link")).unwrap();
        assert!(meta.file_type().is_symlink());
    }
}
