// link.rs — `ta link` CLI commands (v0.16.1.5).
//
// Provides:
//   - `ta link add <path-or-repo>` — add to .ta/links.toml
//   - `ta link list`              — table: name, relationship, path/repo, manifest present
//   - `ta link status`            — check reachability of all linked projects
//   - `ta link refresh [<name>]`  — re-read/re-fetch manifests
//   - `ta link remove <name>`     — remove from .ta/links.toml
//
// A remote link (a repository instead of a local path) has its
// `.ta/project-manifest.md` read through the project's own VCS adapter
// (`SourceAdapter::fetch_remote_file`: git, Perforce, Subversion, VCS plugins)
// with the developer's own VCS credentials. Only a `github:owner/repo` entry
// in a project whose VCS is git, or that has no VCS configured, may fall back
// to GitHub's raw content API (with a token only after approval, see below).

use std::collections::BTreeSet;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use clap::Subcommand;
use ta_mcp_gateway::GatewayConfig;
use ta_submit::{RemoteFetchLimits, RemoteFileFetch, SourceAdapter};
use ta_workspace::link_cache::MANIFEST_PATH;
use ta_workspace::links::{Link, LinkStatus, Relationship};

#[derive(Debug, Subcommand)]
pub enum LinkCommands {
    /// Add a linked project to `.ta/links.toml`.
    ///
    /// Accepts a local path (relative or absolute) or a remote repository:
    /// github:org/repo, a git URL (https://host/org/repo.git, git@host:org/repo.git),
    /// an svn URL (svn:https://host/repo/trunk), or a Perforce depot path
    /// (p4://depot/project). A remote project's manifest is read through this
    /// project's own VCS (see `ta setup vcs`) with your own VCS credentials.
    ///
    /// Examples:
    ///   ta link add ../cinepipe-train
    ///   ta link add github:myorg/pragma
    ///   ta link add git@git.example.com:team/pragma.git
    Add {
        /// Local path or remote repository of the project to link.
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
        /// Contact the remote's host (and use your GitHub token for GitHub raw-content
        /// fallbacks) without asking. Not remembered.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Show all linked projects.
    List,
    /// Check reachability and manifest presence for all linked projects.
    Status,
    /// Re-read local manifests and re-fetch remote manifests through the project's VCS.
    ///
    /// Without a name, refreshes all links with `inject = true`.
    Refresh {
        /// Name of a specific link to refresh.
        name: Option<String>,
        /// Contact the hosts named in links.toml (and use your GitHub token for GitHub
        /// raw-content fallbacks) without asking. Not remembered. Without this, TA asks
        /// once per host or repository.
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
    let target = target.trim();
    let is_remote = is_remote_target(target);
    if is_remote {
        // A malformed or unsafe repository is refused before anything is written.
        parse_remote(target).map_err(|e| anyhow::anyhow!("{e}"))?;
    }

    let resolved_name = if is_remote {
        name_override
            .map(str::to_string)
            .unwrap_or_else(|| remote_default_name(target))
    } else {
        let path = std::path::Path::new(target);
        let dir_name = path.file_name().and_then(|n| n.to_str()).unwrap_or(target);
        name_override.unwrap_or(dir_name).to_string()
    };
    if resolved_name.trim().is_empty() {
        return Err(anyhow::anyhow!(
            "Cannot derive a link name from '{target}'. Pass one with --name."
        ));
    }

    let ta_dir = project_root.join(".ta");
    std::fs::create_dir_all(&ta_dir)?;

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

    // Fetch the manifest for remote links.
    if is_remote {
        let cache_dir = project_root.join(".ta").join("link-cache");
        let result = fetch_remote_manifests(project_root, &cache_dir, &[&link], yes)
            .pop()
            .expect("one result per remote link");
        match result {
            Ok(fetched) => {
                println!(
                    "Fetched manifest for '{}' into .ta/link-cache/ (via {})",
                    resolved_name, fetched.via
                );
                for note in &fetched.notes {
                    eprintln!("{note}");
                }
            }
            Err(reason) => {
                println!(
                    "Note: could not fetch the manifest for '{}'. The link was added; run \
                     `ta link refresh {}` once this is fixed:",
                    resolved_name, resolved_name
                );
                for line in reason.lines() {
                    println!("  {line}");
                }
            }
        }
    } else {
        // Check if manifest exists locally.
        let resolved = if std::path::Path::new(target).is_absolute() {
            std::path::PathBuf::from(target)
        } else {
            project_root.join(target)
        };
        let manifest = resolved.join(MANIFEST_PATH);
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

    // Fetch every remote manifest through the project's VCS. Approvals (hosts to
    // contact, GitHub token use) are decided once for the whole run.
    let remote: Vec<&Link> = to_refresh
        .iter()
        .copied()
        .filter(|l| l.repo.is_some())
        .collect();
    let mut results = fetch_remote_manifests(project_root, &cache_dir, &remote, yes).into_iter();

    let mut refreshed = 0usize;
    let mut skipped = 0usize;

    for link in to_refresh {
        if let Some(repo) = &link.repo {
            match results.next().expect("one result per remote link") {
                Ok(fetched) => {
                    println!(
                        "  refreshed '{}' from {} (via {})",
                        link.name, repo, fetched.via
                    );
                    for note in &fetched.notes {
                        eprintln!("{note}");
                    }
                    refreshed += 1;
                }
                Err(reason) => {
                    println!(
                        "  [warn] could not fetch manifest for '{}' ({}):",
                        link.name, repo
                    );
                    for line in reason.lines() {
                        println!("    {line}");
                    }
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

/// Whether `ta link add <target>` means a remote repository rather than a local
/// path: a GitHub form, a URL, a depot path, a `git:`/`svn:`/`p4:` prefix, or
/// scp-like `user@host:path`. A bare `owner/repo` is a relative path here; write
/// `git:owner/repo` to name a repository on the project's own host.
fn is_remote_target(t: &str) -> bool {
    is_github_url(t)
        || t.contains("://")
        || t.starts_with("//")
        || split_vcs_prefix(t).0.is_some()
        || (t.contains('@') && ta_submit::remote_host(t).is_some())
}

/// Default link name for a remote: the last path segment, without `.git`.
fn remote_default_name(entry: &str) -> String {
    let spec = split_vcs_prefix(entry).1.trim_end_matches('/');
    let last = spec.rsplit(['/', ':']).next().unwrap_or(spec);
    last.strip_suffix(".git").unwrap_or(last).to_string()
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

// ── Approvals (GitHub token, remote hosts) ────────────────────────────────────
//
// `.ta/links.toml` is project content: a cloned project chooses which remotes
// `ta link add/refresh` contact. Two things need the user's approval first
// (interactive prompt, then remembered in the per-user state dir) or `--yes`
// for this run:
//   - contacting a remote host with the user's own VCS credentials
//     (`host:<name>` entries), and
//   - sending the user's GitHub token to a repository (`owner/repo` entries),
//     which only the GitHub raw-content fallback does.
// Without approval the host is not contacted; the raw-content fallback is made
// without a token, which still works for public repositories.

/// Per-user list of approvals, one lowercase entry per line, kept in the user
/// state directory: `owner/repo` (GitHub token) or `host:<name>` (VCS access).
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
    let mut body = String::from(
        "# Approvals recorded by `ta link`: `owner/repo` lets it use your GitHub token for that\n\
         # repository; `host:<name>` lets it contact that host with your VCS credentials.\n",
    );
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

// ── Host approval ─────────────────────────────────────────────────────────────

/// Key under which an approved host is kept in the trust file.
const HOST_KEY_PREFIX: &str = "host:";

struct HostGate<'a> {
    /// `--yes`: approve for this run only.
    yes: bool,
    /// Whether a person can answer a prompt.
    interactive: bool,
    /// The trust list file, or why it could not be located.
    trust_file: Result<PathBuf, String>,
    /// Asks the user about the not-yet-trusted hosts.
    confirm: &'a mut dyn FnMut(&[String]) -> bool,
}

struct HostDecision {
    /// Hosts TA may contact with the user's VCS credentials in this run.
    approved: BTreeSet<String>,
    notices: Vec<String>,
}

fn decide_hosts(hosts: &BTreeSet<String>, gate: &mut HostGate<'_>) -> HostDecision {
    let mut notices = Vec::new();
    if hosts.is_empty() {
        return HostDecision {
            approved: BTreeSet::new(),
            notices,
        };
    }

    let trusted: BTreeSet<String> = match &gate.trust_file {
        Ok(p) => load_trusted(p)
            .into_iter()
            .filter_map(|k| k.strip_prefix(HOST_KEY_PREFIX).map(str::to_string))
            .collect(),
        Err(_) => BTreeSet::new(),
    };
    let untrusted: Vec<String> = hosts.difference(&trusted).cloned().collect();
    let list = untrusted.join(", ");

    let all_approved = if untrusted.is_empty() || gate.yes {
        true
    } else if gate.interactive {
        if (gate.confirm)(&untrusted) {
            let keys: Vec<String> = untrusted
                .iter()
                .map(|h| format!("{HOST_KEY_PREFIX}{h}"))
                .collect();
            match &gate.trust_file {
                Ok(p) => {
                    if let Err(e) = trust_repos(p, &keys) {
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
                "Not contacting {list} with your VCS credentials: you declined."
            ));
            false
        }
    } else {
        notices.push(format!(
            "Not contacting {list}: .ta/links.toml in this project names it and you have not \
             approved it, and there is no terminal to ask on. To approve, run the command in a \
             terminal, or pass --yes."
        ));
        false
    };

    HostDecision {
        approved: if all_approved {
            hosts.clone()
        } else {
            hosts.intersection(&trusted).cloned().collect()
        },
        notices,
    }
}

fn prompt_hosts(hosts: &[String]) -> bool {
    eprintln!("This project's .ta/links.toml makes TA read a file from these hosts:");
    for h in hosts {
        eprintln!("  - {h}");
    }
    eprintln!(
        "TA uses your own VCS credentials for this (git credential helper / ssh agent, Perforce \
         ticket, Subversion's cached login)."
    );
    eprint!("Allow this, and remember the choice for these hosts? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// The hosts TA may contact for `hosts` (the reasons for any it may not are printed).
fn approve_hosts(hosts: &BTreeSet<String>, yes: bool) -> BTreeSet<String> {
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let trust_file = ta_credentials::human::user_state_dir()
        .map(|d| d.join(TRUSTED_LINKS_FILE))
        .map_err(|e| e.to_string());
    let mut confirm = prompt_hosts;
    let mut gate = HostGate {
        yes,
        interactive,
        trust_file,
        confirm: &mut confirm,
    };
    let decision = decide_hosts(hosts, &mut gate);
    for notice in &decision.notices {
        eprintln!("{notice}");
    }
    decision.approved
}

// ── Remote manifest fetch ─────────────────────────────────────────────────────

/// The VCS a link entry says it lives in (`git:`, `svn:`, `p4:`/`perforce:` prefix).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VcsHint {
    Git,
    Svn,
    Perforce,
}

impl VcsHint {
    /// The `[submit] adapter` name that handles this VCS.
    fn adapter_name(self) -> &'static str {
        match self {
            VcsHint::Git => "git",
            VcsHint::Svn => "svn",
            VcsHint::Perforce => "perforce",
        }
    }
}

/// A parsed `repo` entry of `.ta/links.toml`.
#[derive(Debug, PartialEq, Eq)]
enum RemoteTarget {
    /// `github:owner/repo` (or a github.com URL): fetched from github.com through
    /// the project's VCS; GitHub's raw content API is the fallback.
    GitHub { slug: String },
    /// Anything else, handed to the project's VCS adapter as written (minus an
    /// optional `git:`/`svn:`/`p4:` prefix): a URL, a Perforce depot path, a bare
    /// `owner/repo` on the project's own host, or a plugin's own syntax.
    Vcs { hint: Option<VcsHint>, spec: String },
}

/// Split an optional `git:`/`svn:`/`p4:`/`perforce:` prefix off a link entry.
fn split_vcs_prefix(entry: &str) -> (Option<VcsHint>, &str) {
    for (prefix, hint) in [
        ("git:", VcsHint::Git),
        ("svn:", VcsHint::Svn),
        ("p4:", VcsHint::Perforce),
        ("perforce:", VcsHint::Perforce),
    ] {
        if let Some(rest) = entry.strip_prefix(prefix) {
            // `svn://host/x` is a URL, not an `svn:` prefix in front of `//host/x`.
            let url_like = rest.starts_with("//") && hint != VcsHint::Perforce;
            if !rest.is_empty() && !url_like {
                return (Some(hint), rest);
            }
        }
    }
    (None, entry)
}

/// Validate a link entry and say what kind of remote it names. Errors say what
/// is wrong with the entry and how to write it.
fn parse_remote(entry: &str) -> Result<RemoteTarget, String> {
    let entry = entry.trim();
    if is_github_url(entry) {
        return ta_workspace::link_cache::repo_slug(entry)
            .map(|slug| RemoteTarget::GitHub { slug })
            .ok_or_else(|| {
                format!(
                    "'{entry}' is not a valid GitHub repository. Write it as github:owner/repo \
                     (letters, digits, `-`, `_` and `.` only, exactly two segments)."
                )
            });
    }
    let (hint, spec) = split_vcs_prefix(entry);
    ta_submit::remote_fetch::validate_plugin_remote(spec).map_err(|e| e.to_string())?;
    Ok(RemoteTarget::Vcs {
        hint,
        spec: spec.to_string(),
    })
}

/// The hosts contacted to read `entry` (none for depot paths and bare slugs).
fn entry_hosts(entry: &str) -> Vec<String> {
    match parse_remote(entry) {
        Ok(RemoteTarget::GitHub { .. }) => vec!["github.com".to_string()],
        Ok(RemoteTarget::Vcs { spec, .. }) => ta_submit::remote_host(&spec).into_iter().collect(),
        Err(_) => Vec::new(),
    }
}

/// What `ta link` says when no VCS is configured.
fn no_vcs_guidance(entry: &str) -> String {
    format!(
        "No VCS is configured for this project, so TA cannot read {MANIFEST_PATH} from {entry} \
         with your own VCS credentials.\n\
         Configure one:\n\
         \x20 ta setup vcs                  detect git / svn / perforce / a VCS plugin and write \
         `[submit] adapter` to .ta/workflow.toml\n\
         \x20 ta setup vcs --vcs <name>     choose it yourself: git, svn, perforce, or an installed \
         VCS plugin\n\
         or set `adapter = \"git\"` (or \"svn\", \"perforce\", a plugin name) under `[submit]` in \
         .ta/workflow.toml.\n\
         git reads the repository with a shallow clone (your credential helper or ssh agent), svn \
         with `svn cat`, perforce with `p4 print`; a VCS plugin needs the `fetch_remote_file` \
         capability.\n\
         For a `github:owner/repo` entry TA can still read public repositories (and private ones \
         with your GITHUB_TOKEN or `gh auth token`, after you approve) from GitHub's raw content API."
    )
}

/// What `ta link` says when the configured adapter cannot read remote files.
fn unsupported_guidance(entry: &str, vcs: &str) -> String {
    format!(
        "The project's VCS adapter '{vcs}' cannot read files from a remote repository, so TA cannot \
         fetch {MANIFEST_PATH} from {entry}.\n\
         The git, svn and perforce adapters can, and so can VCS plugins that declare the \
         `fetch_remote_file` capability. Change `[submit] adapter` in .ta/workflow.toml (or run \
         `ta setup vcs --vcs <name>`), ask the plugin's author to add the capability, or link a \
         local checkout instead: `ta link add <path>`."
    )
}

fn not_found_message(entry: &str, vcs: &str) -> String {
    format!(
        "Reached {entry} through {vcs}, but it has no {MANIFEST_PATH} on its default branch. Run \
         `ta manifest init` in that project and commit the result, then `ta link refresh`."
    )
}

fn not_approved_message(host: &str) -> String {
    format!(
        "Not contacting {host}: you have not approved it for this project's links. Run the command \
         in a terminal to be asked, or pass --yes."
    )
}

/// Only a git project, or one with no VCS at all, may read a `github:` entry from
/// GitHub's raw content API; a Perforce, Subversion or plugin project is told
/// to use its own VCS instead.
fn raw_fallback_allowed(vcs: &str) -> bool {
    matches!(vcs, "git" | "none")
}

/// A manifest that was fetched.
struct Fetched {
    content: String,
    /// What read it, for the confirmation line (`git`, `GitHub raw content`, ...).
    via: String,
    /// Things the user should know (printed to stderr).
    notes: Vec<String>,
}

/// How one attempt to read a manifest through the project's VCS ended.
enum Attempt {
    Found(String),
    NotFound,
    Unsupported,
    Failed(String),
    NotApproved(String),
}

/// Reads link manifests through the project's VCS adapter.
struct RemoteManifests<'a> {
    adapter: &'a dyn SourceAdapter,
    limits: RemoteFetchLimits,
    /// Hosts the user approved contacting; others are never contacted.
    approved_hosts: BTreeSet<String>,
    /// GitHub raw-content fallback for an `owner/repo` slug. Decides on its own
    /// whether the user's GitHub token may be sent.
    github_raw: &'a mut dyn FnMut(&str) -> Option<String>,
}

impl RemoteManifests<'_> {
    fn attempt(&self, spec: &str) -> Attempt {
        if let Some(host) = ta_submit::remote_host(spec) {
            if !self.approved_hosts.contains(&host) {
                return Attempt::NotApproved(host);
            }
        }
        match self
            .adapter
            .fetch_remote_file(spec, MANIFEST_PATH, &self.limits)
        {
            Ok(RemoteFileFetch::Found(bytes)) => match String::from_utf8(bytes) {
                Ok(text) => Attempt::Found(text),
                Err(_) => {
                    Attempt::Failed(format!("{MANIFEST_PATH} in {spec} is not valid UTF-8 text"))
                }
            },
            Ok(RemoteFileFetch::NotFound) => Attempt::NotFound,
            Ok(RemoteFileFetch::Unsupported) => Attempt::Unsupported,
            Err(e) => Attempt::Failed(e.to_string()),
        }
    }

    /// Fetch the manifest `entry` (a `repo` value of links.toml) names. The error
    /// says what happened, what was tried and what to do.
    fn fetch(&mut self, entry: &str) -> Result<Fetched, String> {
        let target = parse_remote(entry)?;
        let vcs = self.adapter.name().to_string();
        match target {
            RemoteTarget::Vcs { hint, spec } => {
                if vcs == "none" {
                    return Err(no_vcs_guidance(&spec));
                }
                if let Some(h) = hint {
                    if h.adapter_name() != vcs {
                        return Err(format!(
                            "'{entry}' says it is a {} repository, but this project's VCS adapter \
                             is '{vcs}'. Remove the `{}:` prefix, or set `[submit] adapter = \"{}\"` \
                             in .ta/workflow.toml.",
                            h.adapter_name(),
                            entry.split(':').next().unwrap_or(""),
                            h.adapter_name()
                        ));
                    }
                }
                match self.attempt(&spec) {
                    Attempt::Found(content) => Ok(Fetched {
                        content,
                        via: vcs,
                        notes: Vec::new(),
                    }),
                    Attempt::NotFound => Err(not_found_message(&spec, &vcs)),
                    Attempt::Unsupported => Err(unsupported_guidance(&spec, &vcs)),
                    Attempt::Failed(e) => Err(format!(
                        "{vcs} could not read {MANIFEST_PATH} from {spec}: {e}"
                    )),
                    Attempt::NotApproved(host) => Err(not_approved_message(&host)),
                }
            }
            RemoteTarget::GitHub { slug } => {
                let url = format!("https://github.com/{slug}.git");
                let reason = if vcs == "none" {
                    no_vcs_guidance(entry)
                } else {
                    match self.attempt(&url) {
                        Attempt::Found(content) => {
                            return Ok(Fetched {
                                content,
                                via: format!("{vcs}, github.com"),
                                notes: Vec::new(),
                            })
                        }
                        Attempt::NotFound => return Err(not_found_message(entry, &vcs)),
                        Attempt::Unsupported => unsupported_guidance(entry, &vcs),
                        Attempt::Failed(e) => {
                            format!("{vcs} could not read {MANIFEST_PATH} from {url}: {e}")
                        }
                        Attempt::NotApproved(host) => not_approved_message(&host),
                    }
                };
                if !raw_fallback_allowed(&vcs) {
                    return Err(reason);
                }
                match (self.github_raw)(&slug) {
                    Some(content) => Ok(Fetched {
                        content,
                        via: "GitHub raw content".to_string(),
                        notes: vec![format!(
                            "Read {entry} from GitHub's raw content API instead of through the \
                             project's VCS:\n{reason}"
                        )],
                    }),
                    None => Err(format!(
                        "{reason}\nReading {entry} from GitHub's raw content API failed too (the \
                         repository or manifest does not exist, it is private and no approved \
                         token could read it, or there is no network)."
                    )),
                }
            }
        }
    }
}

/// Fetch and cache the manifest of each remote link; one result per link, in order.
fn fetch_and_cache(
    fetcher: &mut RemoteManifests<'_>,
    links: &[&Link],
    cache_dir: &Path,
) -> Vec<Result<Fetched, String>> {
    links
        .iter()
        .map(|link| {
            let repo = link
                .repo
                .as_deref()
                .ok_or_else(|| format!("link '{}' has no repo", link.name))?;
            let fetched = fetcher.fetch(repo)?;
            ta_workspace::link_cache::store(&link.name, cache_dir, &fetched.content).map_err(
                |e| {
                    format!(
                        "fetched the manifest but could not write it under {}: {e}. Check the \
                         permissions of .ta/link-cache/.",
                        cache_dir.display()
                    )
                },
            )?;
            Ok(fetched)
        })
        .collect()
}

/// Fetch the manifests of the remote `links` through the project's configured
/// VCS adapter, asking for approvals once for the whole run.
fn fetch_remote_manifests(
    project_root: &Path,
    cache_dir: &Path,
    links: &[&Link],
    yes: bool,
) -> Vec<Result<Fetched, String>> {
    if links.is_empty() {
        return Vec::new();
    }
    let workflow =
        ta_submit::WorkflowConfig::load_or_default(&project_root.join(".ta/workflow.toml"));
    let adapter =
        ta_submit::select_adapter_with_sync(project_root, &workflow.submit, &workflow.source.sync);
    let repos: Vec<String> = links.iter().filter_map(|l| l.repo.clone()).collect();

    let approved_hosts = if adapter.name() == "none" {
        BTreeSet::new()
    } else {
        let hosts: BTreeSet<String> = repos.iter().flat_map(|r| entry_hosts(r)).collect();
        approve_hosts(&hosts, yes)
    };

    // The GitHub token is only looked up (and approval only asked for) when the
    // raw-content fallback is actually used.
    let mut token: Option<Option<String>> = None;
    let mut github_raw = |slug: &str| {
        let token = token
            .get_or_insert_with(|| github_token_for(&repos, yes))
            .clone();
        ta_workspace::link_cache::fetch_github_raw(&format!("github:{slug}"), token.as_deref())
    };
    let mut fetcher = RemoteManifests {
        adapter: adapter.as_ref(),
        limits: RemoteFetchLimits::default(),
        approved_hosts,
        github_raw: &mut github_raw,
    };
    fetch_and_cache(&mut fetcher, links, cache_dir)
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
        let seen = std::cell::RefCell::new(Vec::new());
        let fetch = |_: &str, t: Option<&str>| {
            seen.borrow_mut().push(t.map(str::to_string));
            Some("m".to_string())
        };
        ta_workspace::link_cache::fetch_github_raw_with(
            "github:Evil/Repo",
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

    // ── remote fetch through the project's VCS ──

    #[derive(Clone)]
    enum Reply {
        Found(Vec<u8>),
        NotFound,
        Unsupported,
        Fail(&'static str),
    }

    /// A VCS adapter that answers `fetch_remote_file` from a script and records
    /// what it was asked.
    struct FakeAdapter {
        name: &'static str,
        reply: Reply,
        calls: std::sync::Mutex<Vec<(String, String)>>,
    }

    impl FakeAdapter {
        fn new(name: &'static str, reply: Reply) -> Self {
            Self {
                name,
                reply,
                calls: Default::default(),
            }
        }
        fn calls(&self) -> Vec<(String, String)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl SourceAdapter for FakeAdapter {
        fn prepare(
            &self,
            _: &ta_goal::CommitContext,
            _: &ta_submit::SubmitConfig,
        ) -> ta_submit::adapter::Result<()> {
            unreachable!()
        }
        fn commit(
            &self,
            _: &ta_goal::CommitContext,
            _: &ta_changeset::DraftPackage,
            _: &str,
        ) -> ta_submit::adapter::Result<ta_submit::CommitResult> {
            unreachable!()
        }
        fn push(
            &self,
            _: &ta_goal::CommitContext,
        ) -> ta_submit::adapter::Result<ta_submit::PushResult> {
            unreachable!()
        }
        fn open_review(
            &self,
            _: &ta_goal::CommitContext,
            _: &ta_changeset::DraftPackage,
        ) -> ta_submit::adapter::Result<ta_submit::ReviewResult> {
            unreachable!()
        }
        fn name(&self) -> &str {
            self.name
        }
        fn fetch_remote_file(
            &self,
            remote: &str,
            rel_path: &str,
            _: &RemoteFetchLimits,
        ) -> ta_submit::adapter::Result<RemoteFileFetch> {
            self.calls
                .lock()
                .unwrap()
                .push((remote.to_string(), rel_path.to_string()));
            match self.reply.clone() {
                Reply::Found(b) => Ok(RemoteFileFetch::Found(b)),
                Reply::NotFound => Ok(RemoteFileFetch::NotFound),
                Reply::Unsupported => Ok(RemoteFileFetch::Unsupported),
                Reply::Fail(m) => Err(ta_submit::SubmitError::VcsError(m.to_string())),
            }
        }
    }

    fn found(text: &str) -> Reply {
        Reply::Found(text.as_bytes().to_vec())
    }

    fn hosts(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// Run one `fetch` with the given adapter; returns the result and the slugs
    /// the GitHub raw fallback was asked for (it answers `raw_reply`).
    fn fetch_with(
        adapter: &FakeAdapter,
        approved: &[&str],
        raw_reply: Option<&str>,
        entry: &str,
    ) -> (Result<Fetched, String>, Vec<String>) {
        let raw_calls = std::cell::RefCell::new(Vec::new());
        let mut raw = |slug: &str| {
            raw_calls.borrow_mut().push(slug.to_string());
            raw_reply.map(str::to_string)
        };
        let mut f = RemoteManifests {
            adapter,
            limits: RemoteFetchLimits::default(),
            approved_hosts: hosts(approved),
            github_raw: &mut raw,
        };
        let r = f.fetch(entry);
        drop(f);
        (r, raw_calls.into_inner())
    }

    #[test]
    fn remote_entries_are_parsed_into_their_kind() {
        let gh = |s: &str| RemoteTarget::GitHub { slug: s.into() };
        let vcs = |hint, spec: &str| RemoteTarget::Vcs {
            hint,
            spec: spec.into(),
        };
        assert_eq!(parse_remote("github:Org/Repo").unwrap(), gh("org/repo"));
        assert_eq!(
            parse_remote("https://github.com/org/repo.git").unwrap(),
            gh("org/repo")
        );
        assert_eq!(
            parse_remote("https://git.example.com/o/r.git").unwrap(),
            vcs(None, "https://git.example.com/o/r.git")
        );
        assert_eq!(
            parse_remote("git@git.example.com:o/r.git").unwrap(),
            vcs(None, "git@git.example.com:o/r.git")
        );
        assert_eq!(parse_remote("owner/repo").unwrap(), vcs(None, "owner/repo"));
        assert_eq!(
            parse_remote("git:owner/repo").unwrap(),
            vcs(Some(VcsHint::Git), "owner/repo")
        );
        assert_eq!(
            parse_remote("svn:https://svn.example.com/r/trunk").unwrap(),
            vcs(Some(VcsHint::Svn), "https://svn.example.com/r/trunk")
        );
        assert_eq!(
            parse_remote("p4://depot/proj").unwrap(),
            vcs(Some(VcsHint::Perforce), "//depot/proj")
        );
        assert_eq!(
            parse_remote("//depot/proj").unwrap(),
            vcs(None, "//depot/proj")
        );
        // `svn://` is a URL scheme, not an `svn:` prefix.
        assert_eq!(
            parse_remote("svn://svn.example.com/r").unwrap(),
            vcs(None, "svn://svn.example.com/r")
        );
    }

    #[test]
    fn malformed_or_unsafe_entries_are_rejected_with_a_reason() {
        for (entry, needle) in [
            ("github:invalid", "github:owner/repo"),
            ("github:org/repo/extra", "github:owner/repo"),
            ("github:org/..", "github:owner/repo"),
            ("", "empty"),
            ("-oProxyCommand=x", "starts with `-`"),
            ("https://git.example.com/o r", "whitespace"),
            ("file:///etc/passwd", "file://"),
            ("https://u:secret@git.example.com/o/r", "password"),
            ("git:file:///x", "file://"),
        ] {
            let e = parse_remote(entry).unwrap_err();
            assert!(e.contains(needle), "{entry:?} -> {e}");
        }
    }

    #[test]
    fn add_targets_are_remote_only_when_unambiguous() {
        for remote in [
            "github:o/r",
            "https://github.com/o/r",
            "https://git.example.com/o/r.git",
            "git@git.example.com:o/r.git",
            "ssh://git@git.example.com/o/r",
            "git:owner/repo",
            "svn:https://svn.example.com/r",
            "p4://depot/proj",
            "//depot/proj",
        ] {
            assert!(is_remote_target(remote), "{remote}");
        }
        for local in [
            "../other",
            "other",
            "owner/repo",
            "/abs/path",
            "./x",
            "a b/c",
        ] {
            assert!(!is_remote_target(local), "{local}");
        }
        assert_eq!(remote_default_name("github:org/pragma"), "pragma");
        assert_eq!(
            remote_default_name("git@git.example.com:team/pragma.git"),
            "pragma"
        );
        assert_eq!(remote_default_name("p4://depot/proj/"), "proj");
        assert_eq!(remote_default_name("https://h.example.com/o/r.git"), "r");
    }

    #[test]
    fn a_manifest_is_read_through_the_projects_vcs() {
        let a = FakeAdapter::new("git", found("name: other\n"));
        let (r, raw) = fetch_with(
            &a,
            &["git.example.com"],
            None,
            "git@git.example.com:o/r.git",
        );
        let f = r.unwrap();
        assert_eq!(f.content, "name: other\n");
        assert_eq!(f.via, "git");
        assert_eq!(
            a.calls(),
            vec![(
                "git@git.example.com:o/r.git".to_string(),
                ".ta/project-manifest.md".to_string()
            )]
        );
        assert!(raw.is_empty());

        // The prefix is the project's VCS statement and is not passed on.
        let a = FakeAdapter::new("perforce", found("x"));
        fetch_with(&a, &[], None, "p4://depot/proj").0.unwrap();
        assert_eq!(a.calls()[0].0, "//depot/proj");
    }

    #[test]
    fn a_github_entry_goes_to_github_through_the_projects_vcs_first() {
        let a = FakeAdapter::new("git", found("m"));
        let (r, raw) = fetch_with(&a, &["github.com"], Some("raw"), "github:Org/Repo");
        assert_eq!(r.unwrap().content, "m");
        assert_eq!(a.calls()[0].0, "https://github.com/org/repo.git");
        assert!(raw.is_empty(), "no raw fallback when the VCS worked");
    }

    #[test]
    fn an_unapproved_host_is_not_contacted() {
        let a = FakeAdapter::new("git", found("m"));
        let (r, _) = fetch_with(
            &a,
            &["other.example.com"],
            None,
            "https://evil.example.com/o/r",
        );
        let e = r.err().unwrap();
        assert!(e.contains("evil.example.com") && e.contains("--yes"), "{e}");
        assert!(a.calls().is_empty());
    }

    #[test]
    fn a_repository_without_a_manifest_is_reported_not_papered_over() {
        let a = FakeAdapter::new("git", Reply::NotFound);
        let (r, raw) = fetch_with(&a, &["github.com"], Some("raw"), "github:o/r");
        let e = r.err().unwrap();
        assert!(e.contains("ta manifest init") && e.contains("git"), "{e}");
        assert!(raw.is_empty(), "a reachable repo is not retried elsewhere");
    }

    #[test]
    fn an_adapter_without_remote_reads_says_how_to_fix_it() {
        let a = FakeAdapter::new("hg", Reply::Unsupported);
        let (r, raw) = fetch_with(
            &a,
            &["hg.example.com"],
            Some("raw"),
            "https://hg.example.com/o/r",
        );
        let e = r.err().unwrap();
        assert!(e.contains("'hg'") && e.contains("fetch_remote_file"), "{e}");
        assert!(
            e.contains("ta setup vcs") && e.contains("workflow.toml"),
            "{e}"
        );
        assert!(raw.is_empty());
    }

    #[test]
    fn no_vcs_explains_how_to_configure_one() {
        let a = FakeAdapter::new("none", Reply::Unsupported);
        let (r, raw) = fetch_with(&a, &[], Some("raw"), "https://git.example.com/o/r.git");
        let e = r.err().unwrap();
        for needle in [
            "No VCS is configured",
            "ta setup vcs",
            "--vcs",
            "[submit]",
            "adapter",
            "workflow.toml",
            "fetch_remote_file",
        ] {
            assert!(e.contains(needle), "missing {needle:?} in {e}");
        }
        assert!(a.calls().is_empty() && raw.is_empty());
    }

    #[test]
    fn github_raw_is_only_a_fallback_for_git_or_no_vcs_projects() {
        // No VCS: GitHub raw content is used, and the user is told how to
        // configure a VCS.
        let a = FakeAdapter::new("none", Reply::Unsupported);
        let (r, raw) = fetch_with(&a, &[], Some("# raw\n"), "github:o/r");
        let f = r.unwrap();
        assert_eq!(
            (f.content.as_str(), f.via.as_str()),
            ("# raw\n", "GitHub raw content")
        );
        assert!(f.notes[0].contains("ta setup vcs"), "{:?}", f.notes);
        assert_eq!(raw, vec!["o/r"]);
        assert!(a.calls().is_empty());

        // No VCS and GitHub fails too: the error carries the guidance.
        let (r, _) = fetch_with(&a, &[], None, "github:o/r");
        let e = r.err().unwrap();
        assert!(
            e.contains("ta setup vcs") && e.contains("raw content API failed too"),
            "{e}"
        );

        // git that cannot reach github.com falls back to raw content.
        let a = FakeAdapter::new("git", Reply::Fail("Authentication failed"));
        let (r, raw) = fetch_with(&a, &["github.com"], Some("# raw\n"), "github:o/r");
        let f = r.unwrap();
        assert!(
            f.notes[0].contains("Authentication failed"),
            "{:?}",
            f.notes
        );
        assert_eq!(raw, vec!["o/r"]);

        // git with github.com not approved: the fallback is anonymous raw content.
        let a = FakeAdapter::new("git", found("m"));
        let (r, raw) = fetch_with(&a, &[], Some("# raw\n"), "github:o/r");
        assert!(r.is_ok());
        assert!(a.calls().is_empty());
        assert_eq!(raw, vec!["o/r"]);

        // Subversion, Perforce and plugin projects never use GitHub raw content.
        for vcs in ["svn", "perforce", "hg"] {
            let a = FakeAdapter::new(vcs, Reply::Unsupported);
            let (r, raw) = fetch_with(&a, &["github.com"], Some("# raw\n"), "github:o/r");
            let e = r.err().unwrap();
            assert!(e.contains(vcs) && e.contains("ta setup vcs"), "{vcs}: {e}");
            assert!(raw.is_empty(), "{vcs} must not fall back to GitHub");
        }
    }

    #[test]
    fn a_vcs_failure_names_the_vcs_the_remote_and_the_cause() {
        let a = FakeAdapter::new("svn", Reply::Fail("E170013: unable to connect"));
        let (r, _) = fetch_with(
            &a,
            &["svn.example.com"],
            None,
            "svn:https://svn.example.com/r/trunk",
        );
        let e = r.err().unwrap();
        assert!(
            e.contains("svn could not read")
                && e.contains("svn.example.com/r/trunk")
                && e.contains("E170013"),
            "{e}"
        );
    }

    #[test]
    fn a_prefix_that_disagrees_with_the_projects_vcs_is_an_error() {
        let a = FakeAdapter::new("git", found("m"));
        let (r, _) = fetch_with(&a, &[], None, "p4://depot/proj");
        let e = r.err().unwrap();
        assert!(
            e.contains("perforce") && e.contains("'git'") && e.contains("p4:"),
            "{e}"
        );
        assert!(a.calls().is_empty());
    }

    #[test]
    fn a_manifest_that_is_not_text_is_refused() {
        let a = FakeAdapter::new("git", Reply::Found(vec![0xff, 0xfe, 0x00]));
        let (r, _) = fetch_with(
            &a,
            &["git.example.com"],
            None,
            "https://git.example.com/o/r",
        );
        assert!(r.err().unwrap().contains("UTF-8"));
    }

    #[test]
    fn fetched_manifests_are_cached_and_failures_leave_no_cache_file() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("link-cache");
        let link = |name: &str, repo: &str| Link {
            name: name.into(),
            path: None,
            repo: Some(repo.into()),
            relationship: Relationship::Reference,
            description: String::new(),
            inject: true,
        };
        let (ok, bad, nogit) = (
            link("ok", "https://git.example.com/o/ok.git"),
            link("bad", "file:///etc"),
            link("nogit", "github:invalid"),
        );
        let a = FakeAdapter::new("git", found("# ok\n"));
        let mut raw = |_: &str| None;
        let mut f = RemoteManifests {
            adapter: &a,
            limits: RemoteFetchLimits::default(),
            approved_hosts: hosts(&["git.example.com"]),
            github_raw: &mut raw,
        };
        let results = fetch_and_cache(&mut f, &[&ok, &bad, &nogit], &cache);
        assert!(results[0].is_ok());
        assert!(results[1].as_ref().err().unwrap().contains("file://"));
        assert!(results[2].is_err());
        assert_eq!(
            std::fs::read_to_string(cache.join("ok.md")).unwrap(),
            "# ok\n"
        );
        assert!(!cache.join("bad.md").exists() && !cache.join("nogit.md").exists());
        assert_eq!(a.calls().len(), 1, "invalid entries never reach the VCS");
    }

    #[test]
    fn link_add_without_a_vcs_keeps_the_link_and_explains() {
        let dir = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(dir.path());
        let cmd = LinkCommands::Add {
            target: "https://git.example.com/team/pragma.git".into(),
            relationship: None,
            description: None,
            name: None,
            no_inject: false,
            yes: true,
        };
        execute(&cmd, &config).unwrap();
        let links = ta_workspace::links::load(dir.path());
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].name, "pragma");
        assert_eq!(
            links[0].repo.as_deref(),
            Some("https://git.example.com/team/pragma.git")
        );
        assert!(!dir.path().join(".ta/link-cache/pragma.md").exists());
    }

    #[test]
    fn link_add_refuses_an_unsafe_repository_before_writing_anything() {
        let dir = tempfile::tempdir().unwrap();
        let config = GatewayConfig::for_project(dir.path());
        for target in [
            "https://user:secret@git.example.com/o/r.git",
            "file:///srv/git/r.git",
            "github:not-valid",
        ] {
            let cmd = LinkCommands::Add {
                target: target.into(),
                relationship: None,
                description: None,
                name: None,
                no_inject: false,
                yes: true,
            };
            assert!(execute(&cmd, &config).is_err(), "{target}");
        }
        assert!(ta_workspace::links::load(dir.path()).is_empty());
    }

    // ── host approval ──

    fn host_gate<'a>(
        trust_file: Result<PathBuf, String>,
        yes: bool,
        interactive: bool,
        confirm: &'a mut dyn FnMut(&[String]) -> bool,
    ) -> HostGate<'a> {
        HostGate {
            yes,
            interactive,
            trust_file,
            confirm,
        }
    }

    #[test]
    fn unapproved_hosts_without_a_terminal_are_not_approved() {
        let dir = tempfile::tempdir().unwrap();
        let trust = dir.path().join(TRUSTED_LINKS_FILE);
        let mut confirm = |_: &[String]| panic!("no terminal, no prompt");
        let mut g = host_gate(Ok(trust.clone()), false, false, &mut confirm);
        let d = decide_hosts(&hosts(&["git.example.com"]), &mut g);
        assert!(d.approved.is_empty());
        assert!(d.notices[0].contains("git.example.com") && d.notices[0].contains("--yes"));
        assert!(!trust.exists());
    }

    #[test]
    fn yes_approves_hosts_for_one_run_without_remembering() {
        let dir = tempfile::tempdir().unwrap();
        let trust = dir.path().join(TRUSTED_LINKS_FILE);
        let mut confirm = |_: &[String]| panic!("--yes must not prompt");
        let mut g = host_gate(Ok(trust.clone()), true, false, &mut confirm);
        let d = decide_hosts(&hosts(&["a.example.com", "b.example.com"]), &mut g);
        assert_eq!(d.approved, hosts(&["a.example.com", "b.example.com"]));
        assert!(!trust.exists());
    }

    #[test]
    fn a_confirmed_host_is_remembered_next_to_github_token_approvals() {
        let dir = tempfile::tempdir().unwrap();
        let trust = dir.path().join("s").join(TRUSTED_LINKS_FILE);
        trust_repos(
            &trust,
            &["org/repo".into(), "host:known.example.com".into()],
        )
        .unwrap();
        let shown = std::cell::RefCell::new(Vec::<String>::new());
        let mut confirm = |h: &[String]| {
            shown.borrow_mut().extend(h.iter().cloned());
            true
        };
        let mut g = host_gate(Ok(trust.clone()), false, true, &mut confirm);
        let d = decide_hosts(&hosts(&["known.example.com", "new.example.com"]), &mut g);
        assert_eq!(d.approved, hosts(&["known.example.com", "new.example.com"]));
        assert_eq!(*shown.borrow(), vec!["new.example.com"]);
        let saved = load_trusted(&trust);
        assert!(saved.contains("host:new.example.com"));
        assert!(saved.contains("org/repo"), "token approvals are kept");

        // A repository slug can never approve a host.
        let mut no_prompt = |_: &[String]| false;
        let mut g = host_gate(Ok(trust), false, true, &mut no_prompt);
        let d = decide_hosts(&hosts(&["org"]), &mut g);
        assert!(d.approved.is_empty());
    }

    #[test]
    fn declining_keeps_only_previously_approved_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let trust = dir.path().join(TRUSTED_LINKS_FILE);
        trust_repos(&trust, &["host:known.example.com".into()]).unwrap();
        let mut confirm = |_: &[String]| false;
        let mut g = host_gate(Ok(trust.clone()), false, true, &mut confirm);
        let d = decide_hosts(&hosts(&["known.example.com", "new.example.com"]), &mut g);
        assert_eq!(d.approved, hosts(&["known.example.com"]));
        assert!(d.notices[0].contains("new.example.com"), "{:?}", d.notices);
        assert!(!load_trusted(&trust).contains("host:new.example.com"));
    }
}
