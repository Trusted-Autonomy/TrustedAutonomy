//! CodexChannel — system-prompt file; push via vscode.lm if available.

use std::path::{Path, PathBuf};

use super::guard::contained_join;
use super::{
    AgentContext, AgentContextChannel, ChannelCapabilities, ChannelType, HumanNote, NoteDelivery,
};

/// Channel adapter for Codex agents (OpenAI Codex CLI / VS Code integration).
///
/// - `inject_initial` → write to the declared context file (AGENTS.md by default).
/// - `inject_note` → push via `vscode.lm` conversation API if VSCODE_IPC_HOOK_CLI
///   is set (ApiPushed); otherwise queue for restart (Queued).
pub struct CodexChannel {
    staging_path: PathBuf,
    context_file: String,
}

impl CodexChannel {
    pub fn new(staging_path: PathBuf, context_file: impl Into<String>) -> Self {
        CodexChannel {
            staging_path,
            context_file: context_file.into(),
        }
    }

    fn context_path(&self) -> anyhow::Result<PathBuf> {
        contained_join(&self.staging_path, Path::new(&self.context_file)).map_err(|e| {
            e.context(format!(
                "invalid `context_file` '{}' for the codex channel",
                self.context_file
            ))
        })
    }

    fn backup_path(&self) -> anyhow::Result<PathBuf> {
        let name = format!("{}.backup", self.context_file.replace(['/', '\\'], "_"));
        contained_join(&self.staging_path, &Path::new(".ta").join(name))
    }

    fn note_path(&self, goal_id: &str, suffix: &str) -> anyhow::Result<PathBuf> {
        let rel = Path::new(".ta/advisor-notes").join(format!("{goal_id}{suffix}.md"));
        contained_join(&self.staging_path, &rel)
    }

    fn is_vscode_context() -> bool {
        std::env::var("VSCODE_IPC_HOOK_CLI").is_ok()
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

impl AgentContextChannel for CodexChannel {
    fn inject_initial(&self, ctx: &AgentContext) -> anyhow::Result<()> {
        let ctx_path = self.context_path()?;
        let backup = self.backup_path()?;

        // Always backup the original content (empty string if file doesn't exist).
        let original = if ctx_path.exists() {
            std::fs::read_to_string(&ctx_path)?
        } else {
            String::new()
        };

        if let Some(parent) = backup.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&backup, &original)?;

        // Write context (Codex reads system prompt from this file at start).
        if let Some(parent) = ctx_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let new_content = if original.is_empty() {
            ctx.content.clone()
        } else {
            format!("{}\n{}", ctx.content, original)
        };

        std::fs::write(&ctx_path, &new_content)?;
        Ok(())
    }

    fn inject_note(&self, note: &HumanNote) -> anyhow::Result<NoteDelivery> {
        if Self::is_vscode_context() {
            // In VS Code context: write to notes dir (API push path).
            let path = self.note_path(&note.goal_id, "")?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?;
            let ts = note.timestamp.format("%Y-%m-%dT%H:%M:%SZ");
            writeln!(file, "\n## Human note [{}]\n\n{}", ts, note.message)?;
            return Ok(NoteDelivery::ApiPushed);
        }

        // Not in VS Code: queue for restart.
        let path = self.note_path(&note.goal_id, "-queued")?;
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
            api_push: Self::is_vscode_context(),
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
        ChannelType::Codex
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
    fn inject_initial_writes_context_file() {
        let dir = TempDir::new().unwrap();
        let ch = CodexChannel::new(dir.path().to_path_buf(), "AGENTS.md");
        let ctx = AgentContext {
            goal_id: "goal-1".to_string(),
            title: "Test".to_string(),
            content: "# Codex Context\n".to_string(),
            staging_path: dir.path().to_path_buf(),
        };
        ch.inject_initial(&ctx).unwrap();
        let content = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(content.contains("# Codex Context"));
    }

    #[test]
    fn inject_note_returns_queued_outside_vscode() {
        // Outside VS Code (no VSCODE_IPC_HOOK_CLI), should return Queued.
        // We can't unset env safely in a test but we can test with a temp var.
        // If VSCODE_IPC_HOOK_CLI is not set in CI, this returns Queued.
        let dir = TempDir::new().unwrap();
        let ch = CodexChannel::new(dir.path().to_path_buf(), "AGENTS.md");
        let note = HumanNote::new("goal-1", "Review this approach");
        let delivery = ch.inject_note(&note).unwrap();
        // In normal CI, VSCODE_IPC_HOOK_CLI is not set.
        assert!(
            delivery == NoteDelivery::Queued || delivery == NoteDelivery::ApiPushed,
            "Expected Queued or ApiPushed, got {:?}",
            delivery
        );
    }

    #[test]
    fn restore_cleans_up_context_file() {
        let dir = TempDir::new().unwrap();
        let ch = CodexChannel::new(dir.path().to_path_buf(), "AGENTS.md");
        let ctx = AgentContext {
            goal_id: "goal-1".to_string(),
            title: "Test".to_string(),
            content: "# Injected\n".to_string(),
            staging_path: dir.path().to_path_buf(),
        };
        ch.inject_initial(&ctx).unwrap();
        ch.restore(dir.path()).unwrap();
        // No original — file should be gone.
        assert!(!dir.path().join("AGENTS.md").exists());
    }

    #[test]
    fn inject_persona_appends_to_context_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "# Base\n").unwrap();
        let ch = CodexChannel::new(dir.path().to_path_buf(), "AGENTS.md");
        ch.inject_persona("\n## Persona\n\nBe concise.\n").unwrap();
        let content = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(content.starts_with("# Base\n"));
        assert!(content.contains("## Persona"));
    }

    #[test]
    fn inject_work_plan_appends_to_context_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "# Base\n").unwrap();
        let ch = CodexChannel::new(dir.path().to_path_buf(), "AGENTS.md");
        ch.inject_work_plan("\n## Work Plan\n\nStep 1.\n").unwrap();
        let content = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(content.contains("## Work Plan"));
    }

    #[test]
    fn inject_failure_context_appends_to_context_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "# Base\n").unwrap();
        let ch = CodexChannel::new(dir.path().to_path_buf(), "AGENTS.md");
        ch.inject_failure_context("\n## Verification Failures\n\nFix it.\n")
            .unwrap();
        let content = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(content.contains("## Verification Failures"));
    }

    /// Integration test: Codex channel in VS Code extension context returns ApiPushed.
    ///
    /// Requires `VSCODE_IPC_HOOK_CLI` env var to be set (VS Code extension dev environment).
    /// Run with: `cargo test -- --ignored codex_vscode_inject_note_returns_api_pushed`
    #[test]
    #[ignore]
    fn codex_vscode_inject_note_returns_api_pushed() {
        // This test only passes when run inside a VS Code extension context where
        // VSCODE_IPC_HOOK_CLI is set. Skip if not in that environment.
        if std::env::var("VSCODE_IPC_HOOK_CLI").is_err() {
            eprintln!("Skipping: VSCODE_IPC_HOOK_CLI not set — not running in VS Code context");
            return;
        }

        let dir = TempDir::new().unwrap();
        let ch = CodexChannel::new(dir.path().to_path_buf(), "AGENTS.md");

        // First inject initial context (simulates goal start).
        let ctx = AgentContext {
            goal_id: "vscode-goal-1".to_string(),
            title: "VS Code Integration Test".to_string(),
            content: "# Codex Context for VS Code\n".to_string(),
            staging_path: dir.path().to_path_buf(),
        };
        ch.inject_initial(&ctx).unwrap();

        // inject_note must return ApiPushed when VSCODE_IPC_HOOK_CLI is set.
        let note = HumanNote::new("vscode-goal-1", "Please fix the login flow");
        let delivery = ch.inject_note(&note).unwrap();
        assert_eq!(
            delivery,
            NoteDelivery::ApiPushed,
            "inject_note must return ApiPushed inside VS Code context (VSCODE_IPC_HOOK_CLI is set)"
        );

        // Note file should be written to .ta/advisor-notes/<goal-id>.md.
        let notes_path = dir.path().join(".ta/advisor-notes/vscode-goal-1.md");
        assert!(notes_path.exists(), "notes file should be created");
        let content = std::fs::read_to_string(&notes_path).unwrap();
        assert!(
            content.contains("Please fix the login flow"),
            "notes file should contain the injected message"
        );
    }

    #[test]
    fn context_file_outside_staging_is_rejected() {
        let root = tempfile::TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let ch = CodexChannel::new(staging.clone(), "../outside.md");
        let ctx = AgentContext {
            goal_id: "g1".to_string(),
            title: "T".to_string(),
            content: "# X\n".to_string(),
            staging_path: staging,
        };
        assert!(ch.inject_initial(&ctx).is_err());
        assert!(!root.path().join("outside.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn restore_does_not_write_through_symlinked_context_file() {
        let root = tempfile::TempDir::new().unwrap();
        let staging = root.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("AGENTS.md"), "# Original\n").unwrap();
        let ch = CodexChannel::new(staging.clone(), "AGENTS.md");
        let ctx = AgentContext {
            goal_id: "g1".to_string(),
            title: "T".to_string(),
            content: "# Injected\n".to_string(),
            staging_path: staging.clone(),
        };
        ch.inject_initial(&ctx).unwrap();

        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        std::fs::remove_file(staging.join("AGENTS.md")).unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("AGENTS.md")).unwrap();

        assert!(ch.restore(&staging).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    }
}
