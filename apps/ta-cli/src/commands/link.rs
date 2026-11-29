// link.rs — `ta link` CLI commands (v0.16.1.5).
//
// Provides:
//   - `ta link add <path-or-url>` — add to .ta/links.toml
//   - `ta link list`              — table: name, relationship, path/repo, manifest present
//   - `ta link status`            — check reachability of all linked projects
//   - `ta link refresh [<name>]`  — re-read/re-fetch manifests
//   - `ta link remove <name>`     — remove from .ta/links.toml

use std::collections::BTreeSet;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use ta_mcp_gateway::GatewayConfig;
use ta_workspace::links::{Link, LinkStatus, Relationship};

#[derive(Debug, Subcommand)]
pub enum LinkCommands {
    /// Add a linked project to `.ta/links.toml`.
    ///
    /// Accepts a local path (relative or absolute) or a GitHub URL
    /// (github:org/repo, or https://github.com/org/repo).
    ///
    /// Examples:
    ///   ta link add ../cinepipe-train
    ///   ta link add github:myorg/pragma
    Add {
        /// Local path or GitHub URL of the project to link.
        target: String,
        /// Relationship type: dependency, consumer, workspace-member, sibling, reference.
        #[arg(long, short = 'r')]
        relationship: Option<String>,
        /// Human-readable description of why these projects are linked.
        #[arg(long, short = 'd')]
        description: Option<String>,
        /// Set a custom name for the link (defaults to directory name or repo name).
        #[arg(long, short = 'n')]
        name: Option<String>,
        /// Do not inject manifest into agent context at goal start.
        #[arg(long)]
        no_inject: bool,
        /// Use your GitHub token for the repository without asking (it is not remembered).
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Show all linked projects.
    List,
    /// Check reachability and manifest presence for all linked projects.
    Status,
    /// Re-read local manifests and re-fetch remote manifests from GitHub.
    ///
    /// Without a name, refreshes all links with `inject = true`.
    Refresh {
        /// Name of a specific link to refresh.
        name: Option<String>,
        /// Use your GitHub token for the repositories in links.toml without asking
        /// (it is not remembered). Without this, TA asks once per repository.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Remove a linked project by name.
    Remove {
        /// Name of the link to remove (as shown in `ta link list`).
        name: String,
    },
}

pub fn execute(command: &LinkCommands, config: &GatewayConfig) -> anyhow::Result<()> {
    let project_root = &config.workspace_root;
    match command {
        LinkCommands::Add {
            target,
            relationship,
            description,
            name,
            no_inject,
            yes,
        } => execute_add(
            project_root,
            target,
            relationship.as_deref(),
            description.as_deref(),
            name.as_deref(),
            *no_inject,
            *yes,
        ),
        LinkCommands::List => execute_list(project_root),
        LinkCommands::Status => execute_status(project_root),
        LinkCommands::Refresh { name, yes } => execute_refresh(project_root, name.as_deref(), *yes),
        LinkCommands::Remove { name } => execute_remove(project_root, name),
    }
}

// ── add ───────────────────────────────────────────────────────────────────────

fn execute_add(
    project_root: &Path,
    target: &str,
    relationship: Option<&str>,
    description: Option<&str>,
    name_override: Option<&str>,
    no_inject: bool,
    yes: bool,
) -> anyhow::Result<()> {
    let ta_dir = project_root.join(".ta");
    std::fs::create_dir_all(&ta_dir)?;

    let (is_remote, resolved_name) = if is_github_url(target) {
        let repo_name = parse_github_repo_name(target).unwrap_or_else(|| target.to_string());
        (true, name_override.unwrap_or(&repo_name).to_string())
    } else {
        let path = std::path::Path::new(target);
        let dir_name = path.file_name().and_then(|n| n.to_str()).unwrap_or(target);
        (false, name_override.unwrap_or(dir_name).to_string())
    };

    let rel = parse_relationship(relationship)?;
    let desc = description.unwrap_or("").to_string();

    let link = if is_remote {
        Link {
            name: resolved_name.clone(),
            path: None,
            repo: Some(normalize_github_url(target)),
            relationship: rel,
            description: desc,
            inject: !no_inject,
        }
    } else {
        let stored_path = target.to_string();
        Link {
            name: resolved_name.clone(),
            path: Some(stored_path),
            repo: None,
            relationship: rel,
            description: desc,
            inject: !no_inject,
        }
    };

    ta_workspace::links::add_link(project_root, &link)?;
    println!("Added link '{}' to .ta/links.toml", resolved_name);

    // Offer to fetch manifest for remote links.
    if is_remote {
        if let Some(repo) = &link.repo {
            let cache_dir = project_root.join(".ta").join("link-cache");
            let token = github_token_for(std::slice::from_ref(repo), yes);
            if let Some(_manifest) = ta_workspace::link_cache::force_refresh(
                &resolved_name,
                repo,
                &cache_dir,
                token.as_deref(),
            ) {
                println!(
                    "Fetched manifest for '{}' into .ta/link-cache/",
                    resolved_name
                );
            } else {
                println!(
                    "Note: could not fetch manifest for '{}'. Run `ta link refresh {}` when the network is available.",
                    resolved_name, resolved_name
                );
            }
        }
    } else {
        // Check if manifest exists locally.
        let resolved = if std::path::Path::new(target).is_absolute() {
            std::path::PathBuf::from(target)
        } else {
            project_root.join(target)
        };
        let manifest = resolved.join(".ta").join("project-manifest.md");
        if !manifest.exists() {
            println!(
                "Note: '{}' has no .ta/project-manifest.md yet. Run `ta manifest init` there to create one.",
                resolved_name
            );
        }
    }

    Ok(())
}

// ── list ──────────────────────────────────────────────────────────────────────

fn execute_list(project_root: &Path) -> anyhow::Result<()> {
    let links = ta_workspace::links::load(project_root);
    if links.is_empty() {
        println!("No linked projects. Use `ta link add <path-or-github-url>` to add one.");
        return Ok(());
    }

    let cache_dir = project_root.join(".ta").join("link-cache");

    println!(
        "{:<20} {:<18} {:<30} {:<10} INJECT",
        "NAME", "RELATIONSHIP", "PATH/REPO", "MANIFEST"
    );
    println!("{}", "─".repeat(90));
    for link in &links {
        let location = link.path.as_deref().or(link.repo.as_deref()).unwrap_or("—");
        let status = link.status(project_root, &cache_dir);
        let manifest_indicator = status.indicator();
        let inject = if link.inject { "yes" } else { "no" };
        println!(
            "{:<20} {:<18} {:<30} {:<10} {}",
            truncate(link.name.as_str(), 19),
            link.relationship.badge(),
            truncate(location, 29),
            manifest_indicator,
            inject,
        );
    }
    println!();
    println!("✓ = manifest found  ✗ = manifest missing  ~ = cached  — = unreachable");
    Ok(())
}

// ── status ────────────────────────────────────────────────────────────────────

fn execute_status(project_root: &Path) -> anyhow::Result<()> {
    let links = ta_workspace::links::load(project_root);
    if links.is_empty() {
        println!("No linked projects configured.");
        return Ok(());
    }

    let cache_dir = project_root.join(".ta").join("link-cache");
    let mut any_issues = false;

    for link in &links {
        let status = link.status(project_root, &cache_dir);
        let refreshed = link
            .last_refreshed(&cache_dir)
            .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_else(|| "never".to_string());

        match &status {
            LinkStatus::Ok { cached } => {
                let source = if *cached { "cached" } else { "local" };
                println!(
                    "[ok]  {} — manifest found ({}), last refreshed: {}",
                    link.name, source, refreshed
                );
            }
            LinkStatus::MissingManifest => {
                any_issues = true;
                println!(
                    "[warn] {} — manifest missing. Run `ta manifest init` in that project.",
                    link.name
                );
            }
            LinkStatus::Unreachable { reason } => {
                println!("[info] {} — unreachable ({}). Skipping.", link.name, reason);
            }
        }
    }

    if any_issues {
        println!();
        println!(
            "Some manifests are missing. Create them with `ta manifest init` in each project."
        );
    }

    Ok(())
}

// ── refresh ───────────────────────────────────────────────────────────────────

fn execute_refresh(project_root: &Path, name: Option<&str>, yes: bool) -> anyhow::Result<()> {
    let links = ta_workspace::links::load(project_root);
    let cache_dir = project_root.join(".ta").join("link-cache");
    std::fs::create_dir_all(&cache_dir)?;

    let to_refresh: Vec<&Link> = if let Some(n) = name {
        let link = links.iter().find(|l| l.name == n).ok_or_else(|| {
            anyhow::anyhow!(
                "No link named '{}'. Run `ta link list` to see all links.",
                n
            )
        })?;
        vec![link]
    } else {
        links.iter().collect()
    };

    // One decision for the whole run, made before the first request: the
    // user's GitHub token is only sent to repositories they have approved.
    let repos: Vec<String> = to_refresh.iter().filter_map(|l| l.repo.clone()).collect();
    let token = if repos.is_empty() {
        None
    } else {
        github_token_for(&repos, yes)
    };

    let mut refreshed = 0usize;
    let mut skipped = 0usize;

    for link in to_refresh {
        if let Some(repo) = &link.repo {
            match ta_workspace::link_cache::force_refresh(
                &link.name,
                repo,
                &cache_dir,
                token.as_deref(),
            ) {
                Some(_) => {
                    println!("  refreshed '{}' from {}", link.name, repo);
                    refreshed += 1;
                }
                None => {
                    println!(
                        "  [warn] could not fetch manifest for '{}' ({})",
                        link.name, repo
                    );
                    skipped += 1;
                }
            }
        } else {
            // Local link — just check if manifest is readable.
            let manifest = link.read_manifest(project_root, &cache_dir);
            if manifest.is_some() {
                println!("  '{}' — local manifest found", link.name);
                refreshed += 1;
            } else {
                println!(
                    "  [warn] '{}' — local manifest not found (expected .ta/project-manifest.md)",
                    link.name
                );
                skipped += 1;
            }
        }
    }

    println!();
    println!("{} refreshed, {} skipped.", refreshed, skipped);
    Ok(())
}

// ── remove ────────────────────────────────────────────────────────────────────

fn execute_remove(project_root: &Path, name: &str) -> anyhow::Result<()> {
    match ta_workspace::links::remove_link(project_root, name)? {
        true => {
            println!("Removed link '{}' from .ta/links.toml.", name);
            Ok(())
        }
        false => Err(anyhow::anyhow!(
            "No link named '{}'. Run `ta link list` to see all links.",
            name
        )),
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn is_github_url(s: &str) -> bool {
    s.starts_with("github:") || s.starts_with("https://github.com/") || s.starts_with("github.com/")
}

fn normalize_github_url(s: &str) -> String {
    if s.starts_with("github:") {
        s.to_string()
    } else if let Some(slug) = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("github.com/"))
    {
        format!("github:{}", slug.trim_end_matches(".git"))
    } else {
        s.to_string()
    }
}

fn parse_github_repo_name(s: &str) -> Option<String> {
    let slug = s
        .strip_prefix("github:")
        .or_else(|| s.strip_prefix("https://github.com/"))
        .or_else(|| s.strip_prefix("github.com/"))?;
    slug.split_once('/')
        .map(|x| x.1.trim_end_matches(".git").to_string())
}

fn parse_relationship(s: Option<&str>) -> anyhow::Result<Relationship> {
    match s.unwrap_or("reference") {
        "dependency" => Ok(Relationship::Dependency),
        "consumer" => Ok(Relationship::Consumer),
        "workspace-member" => Ok(Relationship::WorkspaceMember),
        "sibling" => Ok(Relationship::Sibling),
        "reference" => Ok(Relationship::Reference),
        other => Err(anyhow::anyhow!(
            "Unknown relationship type '{}'. Valid types: dependency, consumer, workspace-member, sibling, reference.",
            other
        )),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", cut)
    }
}

// ── GitHub token gate ─────────────────────────────────────────────────────────
//
// `.ta/links.toml` is project content: a cloned project chooses which GitHub
// repositories `ta link add/refresh` contact. The user's GitHub token is only
// sent to a repository after the user approved it (interactive prompt, then
// remembered in the per-user state dir) or passed `--yes` for this run.
// Otherwise the fetch is made without a token, which still works for public
// repositories.

/// Per-user list of repositories the user approved for token use, one
/// lowercase `owner/repo` per line, kept in the user state directory.
const TRUSTED_LINKS_FILE: &str = "trusted-links.txt";

fn load_trusted(path: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_ascii_lowercase)
        .collect()
}

fn trust_repos(path: &Path, slugs: &[String]) -> std::io::Result<()> {
    let mut all = load_trusted(path);
    all.extend(slugs.iter().cloned());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut body =
        String::from("# Repositories approved for use of your GitHub token by `ta link`.\n");
    for slug in all {
        body.push_str(&slug);
        body.push('\n');
    }
    std::fs::write(path, body)
}

struct TokenGate<'a> {
    /// `--yes`: approve for this run only.
    yes: bool,
    /// Whether a person can answer a prompt.
    interactive: bool,
    /// The trust list file, or why it could not be located.
    trust_file: Result<PathBuf, String>,
    /// Asks the user about the not-yet-trusted repositories.
    confirm: &'a mut dyn FnMut(&[String]) -> bool,
    /// Looks up the user's GitHub token. Only called once use is approved.
    token_source: &'a dyn Fn() -> Option<String>,
}

struct TokenDecision {
    token: Option<String>,
    notices: Vec<String>,
}

fn decide_token(repos: &[String], gate: &mut TokenGate<'_>) -> TokenDecision {
    let slugs: BTreeSet<String> = repos
        .iter()
        .filter_map(|r| ta_workspace::link_cache::repo_slug(r))
        .collect();
    let mut notices = Vec::new();
    if slugs.is_empty() {
        return TokenDecision {
            token: None,
            notices,
        };
    }

    let trusted = match &gate.trust_file {
        Ok(p) => load_trusted(p),
        Err(_) => BTreeSet::new(),
    };
    let untrusted: Vec<String> = slugs.difference(&trusted).cloned().collect();
    let list = untrusted.join(", ");

    let approved = if untrusted.is_empty() || gate.yes {
        true
    } else if gate.interactive {
        if (gate.confirm)(&untrusted) {
            match &gate.trust_file {
                Ok(p) => {
                    if let Err(e) = trust_repos(p, &untrusted) {
                        notices.push(format!(
                            "Could not save your approval to {}: {}. You will be asked again next time.",
                            p.display(),
                            e
                        ));
                    }
                }
                Err(reason) => notices.push(format!(
                    "Your approval was not saved because the per-user state directory could not be \
                     located ({reason}). You will be asked again next time; set TA_USER_STATE_DIR \
                     to an absolute path to fix this."
                )),
            }
            true
        } else {
            notices.push(format!(
                "Not using your GitHub token for {list}; fetching without credentials \
                 (public repositories still work)."
            ));
            false
        }
    } else {
        notices.push(format!(
            "Not using your GitHub token for {list}: .ta/links.toml in this project names them and \
             you have not approved them, and there is no terminal to ask on. Fetching without \
             credentials (public repositories still work). To approve, run the command in a \
             terminal, or pass --yes."
        ));
        false
    };

    TokenDecision {
        token: if approved {
            (gate.token_source)()
        } else {
            None
        },
        notices,
    }
}

fn prompt_trust(repos: &[String]) -> bool {
    eprintln!("This project's .ta/links.toml makes TA contact these GitHub repositories:");
    for r in repos {
        eprintln!("  - {r}");
    }
    eprintln!(
        "Your GitHub token (GITHUB_TOKEN or `gh auth token`) would be sent with those requests."
    );
    eprint!("Allow this, and remember the choice for these repositories? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// The GitHub token to use for fetching `repos`, or `None` to fetch without
/// credentials (the reason is printed).
fn github_token_for(repos: &[String], yes: bool) -> Option<String> {
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let trust_file = ta_credentials::human::user_state_dir()
        .map(|d| d.join(TRUSTED_LINKS_FILE))
        .map_err(|e| e.to_string());
    let mut confirm = prompt_trust;
    let mut gate = TokenGate {
        yes,
        interactive,
        trust_file,
        confirm: &mut confirm,
        token_source: &ta_workspace::link_cache::resolve_github_token,
    };
    let decision = decide_token(repos, &mut gate);
    for notice in &decision.notices {
        eprintln!("{notice}");
    }
    decision.token
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_multi_byte_does_not_panic() {
        let s = "🎉".repeat(20);
        let result = truncate(&s, 18);
        assert!(result.ends_with('…'));
    }

    #[test]
    fn normalize_github_url_variants() {
        assert_eq!(normalize_github_url("github:org/repo"), "github:org/repo");
        assert_eq!(
            normalize_github_url("https://github.com/org/repo"),
            "github:org/repo"
        );
        assert_eq!(
            normalize_github_url("https://github.com/org/repo.git"),
            "github:org/repo"
        );
    }

    #[test]
    fn parse_relationship_valid() {
        assert_eq!(
            parse_relationship(Some("dependency")).unwrap(),
            Relationship::Dependency
        );
        assert_eq!(
            parse_relationship(Some("workspace-member")).unwrap(),
            Relationship::WorkspaceMember
        );
        assert_eq!(parse_relationship(None).unwrap(), Relationship::Reference);
    }

    #[test]
    fn parse_relationship_invalid() {
        assert!(parse_relationship(Some("bogus")).is_err());
    }

    #[test]
    fn link_list_empty_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ta")).unwrap();
        let config = GatewayConfig::for_project(dir.path());
        let result = execute(&LinkCommands::List, &config);
        assert!(result.is_ok());
    }

    #[test]
    fn link_status_reports_missing_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let ta_dir = dir.path().join(".ta");
        std::fs::create_dir_all(&ta_dir).unwrap();
        // Create links.toml pointing to a local path without a manifest.
        let linked = dir.path().join("other");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(
            ta_dir.join("links.toml"),
            format!(
                "[[link]]\nname = \"other\"\npath = {:?}\nrelationship = \"sibling\"\n",
                linked.to_str().unwrap()
            ),
        )
        .unwrap();
        let config = GatewayConfig::for_project(dir.path());
        let result = execute(&LinkCommands::Status, &config);
        assert!(result.is_ok());
    }

    fn gate<'a>(
        trust_file: Result<PathBuf, String>,
        yes: bool,
        interactive: bool,
        confirm: &'a mut dyn FnMut(&[String]) -> bool,
        token_source: &'a dyn Fn() -> Option<String>,
    ) -> TokenGate<'a> {
        TokenGate {
            yes,
            interactive,
            trust_file,
            confirm,
            token_source,
        }
    }

    fn repos(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn trust_list_round_trips_and_is_case_insensitive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state").join(TRUSTED_LINKS_FILE);
        assert!(load_trusted(&path).is_empty(), "missing file is empty");
        trust_repos(&path, &["org/one".into()]).unwrap();
        trust_repos(&path, &["org/two".into(), "org/one".into()]).unwrap();
        std::fs::write(
            &path,
            format!("{}  ORG/Three \n", std::fs::read_to_string(&path).unwrap()),
        )
        .unwrap();
        let trusted = load_trusted(&path);
        assert_eq!(
            trusted.into_iter().collect::<Vec<_>>(),
            vec!["org/one", "org/three", "org/two"]
        );
    }

    #[test]
    fn untrusted_repo_without_a_terminal_gets_no_token_and_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        let trust = dir.path().join(TRUSTED_LINKS_FILE);
        let asked = std::cell::Cell::new(0);
        let looked_up = std::cell::Cell::new(0);
        let mut confirm = |_: &[String]| {
            asked.set(asked.get() + 1);
            true
        };
        let source = || {
            looked_up.set(looked_up.get() + 1);
            Some("secret".to_string())
        };
        let mut g = gate(Ok(trust.clone()), false, false, &mut confirm, &source);
        let d = decide_token(&repos(&["github:Evil/Repo"]), &mut g);
        assert_eq!(d.token, None);
        assert_eq!(asked.get(), 0, "must not prompt without a terminal");
        assert_eq!(looked_up.get(), 0, "token must not even be looked up");
        assert!(d.notices[0].contains("evil/repo"), "{:?}", d.notices);
        assert!(d.notices[0].contains("--yes"), "{:?}", d.notices);
        assert!(!trust.exists(), "nothing is trusted implicitly");

        // The fetch that follows carries no token.
        let cache = dir.path().join("cache");
        let seen = std::cell::RefCell::new(Vec::new());
        let fetch = |_: &str, t: Option<&str>| {
            seen.borrow_mut().push(t.map(str::to_string));
            Some("m".to_string())
        };
        ta_workspace::link_cache::force_refresh_with(
            "evil",
            "github:Evil/Repo",
            &cache,
            d.token.as_deref(),
            &fetch,
        )
        .unwrap();
        assert_eq!(*seen.borrow(), vec![None]);
    }

    #[test]
    fn yes_flag_allows_the_token_for_this_run_without_remembering() {
        let dir = tempfile::tempdir().unwrap();
        let trust = dir.path().join(TRUSTED_LINKS_FILE);
        let mut confirm = |_: &[String]| panic!("--yes must not prompt");
        let source = || Some("secret".to_string());
        let mut g = gate(Ok(trust.clone()), true, false, &mut confirm, &source);
        let d = decide_token(&repos(&["github:org/repo"]), &mut g);
        assert_eq!(d.token.as_deref(), Some("secret"));
        assert!(!trust.exists(), "--yes is not remembered");
    }

    #[test]
    fn interactive_approval_is_remembered_and_lists_only_untrusted_repos() {
        let dir = tempfile::tempdir().unwrap();
        let trust = dir.path().join("s").join(TRUSTED_LINKS_FILE);
        trust_repos(&trust, &["org/known".into()]).unwrap();
        let shown = std::cell::RefCell::new(Vec::<String>::new());
        let mut confirm = |r: &[String]| {
            shown.borrow_mut().extend(r.iter().cloned());
            true
        };
        let source = || Some("secret".to_string());
        let mut g = gate(Ok(trust.clone()), false, true, &mut confirm, &source);
        let d = decide_token(&repos(&["github:org/known", "github:org/new"]), &mut g);
        assert_eq!(d.token.as_deref(), Some("secret"));
        assert_eq!(*shown.borrow(), vec!["org/new"]);
        assert!(d.notices.is_empty(), "{:?}", d.notices);

        // Second run: everything is trusted, so no prompt is needed.
        let mut no_prompt = |_: &[String]| panic!("already trusted");
        let mut g = gate(Ok(trust), false, false, &mut no_prompt, &source);
        let d = decide_token(&repos(&["github:org/known", "github:org/new"]), &mut g);
        assert_eq!(d.token.as_deref(), Some("secret"));
    }

    #[test]
    fn declined_prompt_means_no_token_and_nothing_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let trust = dir.path().join(TRUSTED_LINKS_FILE);
        let mut confirm = |_: &[String]| false;
        let source = || panic!("token must not be looked up after a refusal");
        let mut g = gate(Ok(trust.clone()), false, true, &mut confirm, &source);
        let d = decide_token(&repos(&["github:org/repo"]), &mut g);
        assert_eq!(d.token, None);
        assert!(d.notices[0].contains("org/repo"), "{:?}", d.notices);
        assert!(!trust.exists());
    }

    #[test]
    fn unresolvable_state_dir_never_trusts_but_still_allows_a_confirmed_run() {
        let mut confirm = |_: &[String]| true;
        let source = || Some("secret".to_string());
        let mut g = gate(
            Err("HOME is not set".to_string()),
            false,
            true,
            &mut confirm,
            &source,
        );
        let d = decide_token(&repos(&["github:org/repo"]), &mut g);
        assert_eq!(d.token.as_deref(), Some("secret"));
        assert!(d.notices[0].contains("HOME is not set"), "{:?}", d.notices);

        let mut no_prompt = |_: &[String]| panic!("not interactive");
        let mut g = gate(
            Err("HOME is not set".to_string()),
            false,
            false,
            &mut no_prompt,
            &source,
        );
        let d = decide_token(&repos(&["github:org/repo"]), &mut g);
        assert_eq!(d.token, None, "no trust list means no implicit trust");
    }

    #[test]
    fn invalid_repo_entries_need_no_token_decision() {
        let mut confirm = |_: &[String]| panic!("nothing to ask");
        let source = || panic!("no lookup");
        let mut g = gate(Err("x".into()), false, true, &mut confirm, &source);
        let d = decide_token(&repos(&["not-a-repo"]), &mut g);
        assert_eq!(d.token, None);
        assert!(d.notices.is_empty());
    }
}
