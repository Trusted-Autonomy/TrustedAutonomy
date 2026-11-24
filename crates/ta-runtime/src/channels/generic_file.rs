//! GenericFileChannel — writes to manifest-declared context_file; queues notes.

use std::path::{Path, PathBuf};

use super::guard::contained_join;
use super::{
    AgentContext, AgentContextChannel, ChannelCapabilities, ChannelType, HumanNote, NoteDelivery,
};

/// Channel adapter for generic file-based agent injection.
///
/// - `inject_initial` → write to manifest-declared `context_file`.
/// - `inject_note` → Queued.
pub struct GenericFileChannel {
    staging_path: PathBuf,
    context_file: String,
}

impl GenericFileChannel {
    pub fn new(staging_path: PathBuf, context_file: impl Into<String>) -> Self {
        GenericFileChannel {
            staging_path,
            context_file: context_file.into(),
        }
    }

    fn context_path(&self) -> anyhow::Result<PathBuf> {
        contained_join(&self.staging_path, Path::new(&self.context_file)).map_err(|e| {
            e.context(format!(
                "invalid `context_file` '{}' for the generic file channel",
                self.context_file
            ))
        })
    }

    fn backup_path(&self) -> anyhow::Result<PathBuf> {
        let name = format!("{}.backup", self.context_file.replace(['/', '\\'], "_"));
        contained_join(&self.staging_path, &Path::new(".ta").join(name))
    }

    fn note_path(&self, goal_id: &str) -> anyhow::Result<PathBuf> {
        let rel = Path::new(".ta/advisor-notes").join(format!("{goal_id}-queued.md"));
        contained_join(&self.staging_path, &rel)
    }

    fn append_to_context_file(&self, section: &str) -> anyhow::Result<()> {
        let path = self.context_path()?;
        if path.exists() {
            let existing = std::fs::read_to_string(&path)?;
            std::fs::write(&path, format!("{}{}", existing, section))?;
        }
        Ok(())
    }
}

impl AgentContextChannel for GenericFileChannel {
    fn inject_initial(&self, ctx: &AgentContext) -> anyhow::Result<()> {
        let ctx_path = self.context_path()?;
        let backup = self.backup_path()?;

        // Backup original if present.
        let original = if ctx_path.exists() {
            std::fs::read_to_string(&ctx_path)?
        } else {
            String::new()
        };

        if let Some(parent) = backup.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&backup, &original)?;

        let new_content = if original.is_empty() {
            ctx.content.clone()
        } else {
            format!("{}\n{}", ctx.content, original)
        };

        if let Some(parent) = ctx_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&ctx_path, &new_content)?;
        Ok(())
    }

    fn inject_note(&self, note: &HumanNote) -> anyhow::Result<NoteDelivery> {
        let path = self.note_path(&note.goal_id)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        let ts = note.timestamp.format("%Y-%m-%dT%H:%M:%SZ");
        writeln!(file, "\n## Queued note [{}]\n\n{}", ts, note.message)?;
        Ok(NoteDelivery::Queued)
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            live_injection: false,
            api_push: false,
            queue_notes: true,
        }
    }

    fn restore(&self, _staging_path: &std::path::Path) -> anyhow::Result<()> {
        let ctx_path = self.context_path()?;
        let backup = self.backup_path()?;

        if backup.exists() {
            let original = std::fs::read_to_string(&backup)?;
            if original.is_empty() {
                if ctx_path.exists() {
                    std::fs::remove_file(&ctx_path)?;
                }
            } else {
                std::fs::write(&ctx_path, &original)?;
            }
            std::fs::remove_file(&backup)?;
        }
        Ok(())
    }

    fn channel_type(&self) -> ChannelType {
        ChannelType::GenericFile
    }

    fn inject_persona(&self, persona_section: &str) -> anyhow::Result<()> {
        self.append_to_context_file(persona_section)
    }

    fn inject_work_plan(&self, plan_section: &str) -> anyhow::Result<()> {
        self.append_to_context_file(plan_section)
    }

    fn inject_failure_context(&self, failure_context: &str) -> anyhow::Result<()> {
        self.append_to_context_file(failure_context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn inject_initial_writes_to_declared_file() {
        let dir = TempDir::new().unwrap();
        let ch = GenericFileChannel::new(dir.path().to_path_buf(), "context.md");
        let ctx = AgentContext {
            goal_id: "g1".to_string(),
            title: "T".to_string(),
            content: "# Generic Context\n".to_string(),
            staging_path: dir.path().to_path_buf(),
        };
        ch.inject_initial(&ctx).unwrap();
        let path = dir.path().join("context.md");
        assert!(path.exists());
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("# Generic Context"));
    }

    #[test]
    fn inject_note_returns_queued() {
        let dir = TempDir::new().unwrap();
        let ch = GenericFileChannel::new(dir.path().to_path_buf(), "context.md");
        let note = HumanNote::new("g1", "Update the approach");
        let delivery = ch.inject_note(&note).unwrap();
        assert_eq!(delivery, NoteDelivery::Queued);
    }

    #[test]
    fn inject_persona_appends_to_context_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("context.md"), "# Base\n").unwrap();
        let ch = GenericFileChannel::new(dir.path().to_path_buf(), "context.md");
        ch.inject_persona("\n## Persona\n\nBe concise.\n").unwrap();
        let content = std::fs::read_to_string(dir.path().join("context.md")).unwrap();
        assert!(content.starts_with("# Base\n"));
        assert!(content.contains("## Persona"));
    }

    #[test]
    fn inject_failure_context_appends_to_context_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("context.md"), "# Base\n").unwrap();
        let ch = GenericFileChannel::new(dir.path().to_path_buf(), "context.md");
        ch.inject_failure_context("\n## Verification Failures\n\nFix it.\n")
            .unwrap();
        let content = std::fs::read_to_string(dir.path().join("context.md")).unwrap();
        assert!(content.contains("## Verification Failures"));
    }

    #[test]
    fn restore_brings_back_original() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("context.md"), "# Original\n").unwrap();
        let ch = GenericFileChannel::new(dir.path().to_path_buf(), "context.md");
        let ctx = AgentContext {
            goal_id: "g1".to_string(),
            title: "T".to_string(),
            content: "# Injected\n".to_string(),
            staging_path: dir.path().to_path_buf(),
        };
        ch.inject_initial(&ctx).unwrap();
        ch.restore(dir.path()).unwrap();
        let content = std::fs::read_to_string(dir.path().join("context.md")).unwrap();
        assert_eq!(content, "# Original\n");
    }

    fn ctx(dir: &std::path::Path, content: &str) -> AgentContext {
        AgentContext {
            goal_id: "g1".to_string(),
            title: "T".to_string(),
            content: content.to_string(),
            staging_path: dir.to_path_buf(),
        }
    }

    #[test]
    fn context_file_outside_staging_is_rejected() {
        let root = TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        for bad in ["../outside.md", "sub/../../outside.md"] {
            let ch = GenericFileChannel::new(staging.clone(), bad);
            let err = ch.inject_initial(&ctx(&staging, "# X\n")).unwrap_err();
            assert!(err.to_string().contains("context_file"), "{err}");
        }
        assert!(!root.path().join("outside.md").exists());
        let abs = root.path().join("abs.md");
        let ch = GenericFileChannel::new(staging.clone(), abs.to_string_lossy());
        assert!(ch.inject_initial(&ctx(&staging, "# X\n")).is_err());
        assert!(!abs.exists());
    }

    #[cfg(unix)]
    #[test]
    fn restore_does_not_write_through_symlinked_context_file() {
        let root = TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("context.md"), "# Original\n").unwrap();
        let ch = GenericFileChannel::new(staging.clone(), "context.md");
        ch.inject_initial(&ctx(&staging, "# Injected\n")).unwrap();

        // Between injection and restore the staged file becomes a symlink.
        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        std::fs::remove_file(staging.join("context.md")).unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("context.md")).unwrap();

        assert!(ch.restore(&staging).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn append_does_not_write_through_symlinked_context_file() {
        let root = TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("context.md")).unwrap();
        let ch = GenericFileChannel::new(staging.clone(), "context.md");
        assert!(ch.inject_failure_context("\n## Failures\n").is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    }

    #[test]
    fn note_goal_id_with_separators_is_rejected() {
        let root = TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let ch = GenericFileChannel::new(staging.clone(), "context.md");
        let note = HumanNote::new("../../escaped", "hello");
        assert!(ch.inject_note(&note).is_err());
        assert!(!root.path().join("escaped-queued.md").exists());
        assert!(!staging.join("escaped-queued.md").exists());
    }
}
