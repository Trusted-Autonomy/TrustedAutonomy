//! ClaudeCodeChannel — injects context into CLAUDE.md, polls via advisor-notes.

use std::path::{Path, PathBuf};

use super::guard::contained_join;
use super::{
    AgentContext, AgentContextChannel, ChannelCapabilities, ChannelType, HumanNote, NoteDelivery,
};

const BACKUP_SUFFIX: &str = ".ta/claude_md_original";
const NO_ORIGINAL: &str = "__TA_NO_ORIGINAL__";

/// Channel adapter for Claude Code agents.
///
/// - `inject_initial` → prepend goal context to CLAUDE.md (backup + restore pattern).
/// - `inject_note` → append to `.ta/advisor-notes/<goal-id>.md` (LivePolled).
/// - `restore` → restore CLAUDE.md from backup.
pub struct ClaudeCodeChannel {
    staging_path: PathBuf,
}

impl ClaudeCodeChannel {
    pub fn new(staging_path: PathBuf) -> Self {
        ClaudeCodeChannel { staging_path }
    }

    fn claude_md_path(&self) -> PathBuf {
        self.staging_path.join("CLAUDE.md")
    }

    fn backup_path(&self) -> PathBuf {
        self.staging_path.join(BACKUP_SUFFIX)
    }

    /// A path inside staging that TA may write: relative, no `..`, no symlinked component.
    fn checked_path(&self, rel: &str) -> anyhow::Result<PathBuf> {
        contained_join(&self.staging_path, Path::new(rel))
    }

    pub fn notes_path(&self, goal_id: &str) -> anyhow::Result<PathBuf> {
        let rel = Path::new(".ta/advisor-notes").join(format!("{}.md", goal_id));
        contained_join(&self.staging_path, &rel)
    }

    /// The context TA injected into the staged CLAUDE.md, WITHOUT the
    /// project's own original CLAUDE.md body.
    ///
    /// `initial_content` is the `AgentContext::content` passed to
    /// `inject_initial`. The staged file is `initial_content`, a newline, the
    /// original body, then any sections appended afterwards (work plan,
    /// persona, chat-mode section). This returns `initial_content` followed by
    /// the appended sections. Used to hand restricted launches (which do not
    /// load CLAUDE.md, see `--setting-sources local`) their context through
    /// `--append-system-prompt-file`. If the staged file does not have the
    /// expected shape (for example it was rewritten), the whole staged file
    /// is returned rather than silently dropping context.
    pub fn injected_context(&self, initial_content: &str) -> anyhow::Result<String> {
        let staged = std::fs::read_to_string(self.claude_md_path())?;
        let original = match std::fs::read_to_string(self.backup_path()) {
            Ok(o) if o != NO_ORIGINAL => o,
            _ => return Ok(staged),
        };
        if let Some(rest) = staged.strip_prefix(initial_content) {
            if let Some(after) = rest
                .strip_prefix('\n')
                .and_then(|r| r.strip_prefix(original.as_str()))
            {
                return Ok(format!("{}{}", initial_content, after));
            }
        }
        Ok(staged)
    }

    fn append_to_context_file(&self, section: &str) -> anyhow::Result<()> {
        let path = self.checked_path("CLAUDE.md")?;
        if path.exists() {
            let existing = std::fs::read_to_string(&path)?;
            std::fs::write(&path, format!("{}{}", existing, section))?;
        }
        Ok(())
    }
}

impl AgentContextChannel for ClaudeCodeChannel {
    fn inject_initial(&self, ctx: &AgentContext) -> anyhow::Result<()> {
        let claude_md = self.checked_path("CLAUDE.md")?;
        let backup = self.checked_path(BACKUP_SUFFIX)?;

        // If a backup already exists from a previous injection, restore from it first.
        if backup.exists() {
            let saved = std::fs::read_to_string(&backup)?;
            if saved == NO_ORIGINAL {
                if claude_md.exists() {
                    std::fs::remove_file(&claude_md)?;
                }
            } else {
                std::fs::write(&claude_md, &saved)?;
            }
        }

        // Save original content.
        let original = if claude_md.exists() {
            std::fs::read_to_string(&claude_md)?
        } else {
            NO_ORIGINAL.to_string()
        };

        // Write backup.
        if let Some(parent) = backup.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&backup, &original)?;

        // Prepend context to CLAUDE.md.
        let new_content = if original == NO_ORIGINAL {
            ctx.content.clone()
        } else {
            format!("{}\n{}", ctx.content, original)
        };

        if let Some(parent) = claude_md.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&claude_md, &new_content)?;

        Ok(())
    }

    fn inject_note(&self, note: &HumanNote) -> anyhow::Result<NoteDelivery> {
        let notes_path = self.notes_path(&note.goal_id)?;
        if let Some(parent) = notes_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let timestamp = note.timestamp.format("%Y-%m-%dT%H:%M:%SZ");
        let entry = format!("\n## Human note [{}]\n\n{}\n", timestamp, note.message);

        // Append to notes file.
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&notes_path)?;
        file.write_all(entry.as_bytes())?;

        Ok(NoteDelivery::LivePolled)
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            live_injection: true,
            api_push: false,
            queue_notes: true,
        }
    }

    fn restore(&self, _staging_path: &std::path::Path) -> anyhow::Result<()> {
        let claude_md = self.checked_path("CLAUDE.md")?;
        let backup = self.checked_path(BACKUP_SUFFIX)?;

        if !backup.exists() {
            return Ok(());
        }

        let saved = std::fs::read_to_string(&backup)?;
        if saved == NO_ORIGINAL {
            if claude_md.exists() {
                std::fs::remove_file(&claude_md)?;
            }
        } else {
            std::fs::write(&claude_md, &saved)?;
        }

        std::fs::remove_file(&backup)?;
        Ok(())
    }

    fn channel_type(&self) -> ChannelType {
        ChannelType::ClaudeCode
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

    fn make_channel(dir: &TempDir) -> ClaudeCodeChannel {
        ClaudeCodeChannel::new(dir.path().to_path_buf())
    }

    fn make_ctx(dir: &TempDir, content: &str) -> AgentContext {
        AgentContext {
            goal_id: "test-goal-1".to_string(),
            title: "Test Goal".to_string(),
            content: content.to_string(),
            staging_path: dir.path().to_path_buf(),
        }
    }

    #[test]
    fn inject_initial_writes_claude_md() {
        let dir = TempDir::new().unwrap();
        let ch = make_channel(&dir);
        let ctx = make_ctx(&dir, "# TA Context\n\nGoal: test");
        ch.inject_initial(&ctx).unwrap();
        let content = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert!(content.contains("# TA Context"));
    }

    #[test]
    fn injected_context_excludes_original_body_but_keeps_appended_sections() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Original body\n").unwrap();
        let ch = make_channel(&dir);
        ch.inject_initial(&make_ctx(&dir, "TA CONTEXT")).unwrap();
        ch.inject_persona("\n## Agent Persona\nROLE TEXT\n")
            .unwrap();
        let injected = ch.injected_context("TA CONTEXT").unwrap();
        assert!(injected.contains("TA CONTEXT"));
        assert!(injected.contains("ROLE TEXT"));
        assert!(!injected.contains("Original body"));
    }

    #[test]
    fn injected_context_without_original_returns_whole_file() {
        let dir = TempDir::new().unwrap();
        let ch = make_channel(&dir);
        ch.inject_initial(&make_ctx(&dir, "TA CONTEXT")).unwrap();
        ch.inject_persona("\nPERSONA\n").unwrap();
        let injected = ch.injected_context("TA CONTEXT").unwrap();
        assert!(injected.contains("TA CONTEXT") && injected.contains("PERSONA"));
    }

    #[test]
    fn inject_initial_prepends_to_existing_claude_md() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Original\n").unwrap();
        let ch = make_channel(&dir);
        let ctx = make_ctx(&dir, "# Injected\n");
        ch.inject_initial(&ctx).unwrap();
        let content = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert!(content.starts_with("# Injected\n"));
        assert!(content.contains("# Original\n"));
    }

    #[test]
    fn restore_removes_injected_content() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Original\n").unwrap();
        let ch = make_channel(&dir);
        let ctx = make_ctx(&dir, "# Injected\n");
        ch.inject_initial(&ctx).unwrap();
        ch.restore(dir.path()).unwrap();
        let content = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert_eq!(content, "# Original\n");
    }

    #[test]
    fn inject_note_returns_live_polled() {
        let dir = TempDir::new().unwrap();
        let ch = make_channel(&dir);
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        let note = HumanNote::new("test-goal-1", "Please fix the login bug");
        let delivery = ch.inject_note(&note).unwrap();
        assert_eq!(delivery, NoteDelivery::LivePolled);
        let path = ch.notes_path("test-goal-1").unwrap();
        assert!(path.exists());
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("Please fix the login bug"));
    }

    #[test]
    fn capabilities_has_live_injection() {
        let dir = TempDir::new().unwrap();
        let ch = make_channel(&dir);
        let caps = ch.capabilities();
        assert!(caps.live_injection);
        assert!(!caps.api_push);
    }

    #[test]
    fn inject_persona_appends_to_claude_md() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Base\n").unwrap();
        let ch = make_channel(&dir);
        ch.inject_persona("\n## Persona\n\nBe concise.\n").unwrap();
        let content = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert!(content.starts_with("# Base\n"));
        assert!(content.contains("## Persona"));
    }

    #[test]
    fn inject_persona_noop_when_no_claude_md() {
        let dir = TempDir::new().unwrap();
        let ch = make_channel(&dir);
        ch.inject_persona("\n## Persona\n").unwrap();
        assert!(!dir.path().join("CLAUDE.md").exists());
    }

    #[test]
    fn inject_work_plan_appends_to_claude_md() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Base\n").unwrap();
        let ch = make_channel(&dir);
        ch.inject_work_plan("\n## Work Plan\n\nStep 1.\n").unwrap();
        let content = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert!(content.contains("## Work Plan"));
    }

    #[test]
    fn inject_failure_context_appends_to_claude_md() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# Base\n").unwrap();
        let ch = make_channel(&dir);
        ch.inject_failure_context("\n## Verification Failures\n\nFix build.\n")
            .unwrap();
        let content = std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap();
        assert!(content.contains("## Verification Failures"));
    }

    #[cfg(unix)]
    #[test]
    fn restore_does_not_write_through_symlinked_claude_md() {
        let root = TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("CLAUDE.md"), "# Original\n").unwrap();
        let ch = ClaudeCodeChannel::new(staging.clone());
        let ctx = AgentContext {
            goal_id: "g1".to_string(),
            title: "T".to_string(),
            content: "# Injected\n".to_string(),
            staging_path: staging.clone(),
        };
        ch.inject_initial(&ctx).unwrap();

        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        std::fs::remove_file(staging.join("CLAUDE.md")).unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("CLAUDE.md")).unwrap();

        assert!(ch.restore(&staging).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn append_does_not_write_through_symlinked_claude_md() {
        let root = TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("CLAUDE.md")).unwrap();
        let ch = ClaudeCodeChannel::new(staging.clone());
        assert!(ch.inject_failure_context("\n## Failures\n").is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn note_does_not_write_through_symlinked_notes_dir() {
        let root = TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(staging.join(".ta")).unwrap();
        let outside_dir = root.path().join("outside");
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::os::unix::fs::symlink(&outside_dir, staging.join(".ta/advisor-notes")).unwrap();
        let ch = ClaudeCodeChannel::new(staging);
        assert!(ch.inject_note(&HumanNote::new("g1", "hello")).is_err());
        assert!(!outside_dir.join("g1.md").exists());
    }

    #[test]
    fn note_goal_id_with_separators_is_rejected() {
        let root = TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let ch = ClaudeCodeChannel::new(staging);
        assert!(ch
            .inject_note(&HumanNote::new("../../escaped", "hello"))
            .is_err());
        assert!(!root.path().join("escaped.md").exists());
    }
}
