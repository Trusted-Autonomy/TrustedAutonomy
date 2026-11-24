//! Path checks shared by the context channels.
//!
//! The channels write into the goal's staging directory, and they run again
//! after the agent has exited (`restore`, failure-context re-injection). Anything
//! the agent can create in staging may be in the way by then, so every path a
//! channel writes, appends to or removes goes through [`contained_join`].

use std::path::{Component, Path, PathBuf};

/// Join `rel` onto `root` for a write, refusing anything that could land outside `root`.
///
/// `rel` must be relative and free of `..`. No existing component below `root`
/// may be a symlink: a symlink swapped in for a context file or notes directory
/// would redirect the write to wherever it points.
pub(super) fn contained_join(root: &Path, rel: &Path) -> anyhow::Result<PathBuf> {
    let shown = rel.display();
    if rel.as_os_str().is_empty() {
        anyhow::bail!(
            "refusing to write an agent context file with an empty path. \
             Set `context_file` in the agent manifest to a file name inside the project."
        );
    }
    for c in rel.components() {
        if !matches!(c, Component::Normal(_) | Component::CurDir) {
            anyhow::bail!(
                "refusing to write the agent context path '{shown}': it must be relative and stay \
                 inside the staging directory (no `..`, no absolute path). \
                 Fix `context_file` in the agent manifest."
            );
        }
    }
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        let Component::Normal(name) = c else { continue };
        cur.push(name);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => anyhow::bail!(
                "refusing to use {} for agent context because it is a symlink. \
                 TA only writes real files inside the staging directory; remove the symlink \
                 and re-run the goal.",
                cur.display()
            ),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(anyhow::Error::new(e).context(format!(
                    "could not inspect {} before writing agent context",
                    cur.display()
                )))
            }
        }
    }
    Ok(root.join(rel))
}
