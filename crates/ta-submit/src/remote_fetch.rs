//! Read one file from a *remote* repository through the project's own VCS.
//!
//! `ta link` needs a linked project's `.ta/project-manifest.md`. That file is
//! read with the developer's own VCS tooling and credentials (git credential
//! helper / ssh agent, a Perforce ticket, Subversion's cached credentials) via
//! [`SourceAdapter::fetch_remote_file`](crate::SourceAdapter::fetch_remote_file),
//! never with a token TA collects itself.
//!
//! The remote names come from `.ta/links.toml`, which is project content: a
//! cloned project chooses which remotes are contacted. Every spec is therefore
//! validated hard before it reaches a VCS tool (scheme allowlist, no `file://`,
//! no option-looking values, no embedded credentials, no `..` path segments),
//! and the tools run hardened (no shell, no hooks, no prompts, protocol
//! allowlist, no LFS smudge, no checkout) with an idle timeout driven by the
//! tool's own progress output plus a hard total deadline.

use std::path::Path;
use std::time::Duration;

use crate::adapter::{Result, SubmitError};
use crate::bounded_cmd::{check_rel_path, run_watched, WatchedOutput};

/// Outcome of [`SourceAdapter::fetch_remote_file`](crate::SourceAdapter::fetch_remote_file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteFileFetch {
    /// The file's bytes at the remote's default revision.
    Found(Vec<u8>),
    /// The remote was reached but has no such file.
    NotFound,
    /// This adapter cannot read files from a remote repository (the default).
    Unsupported,
}

/// Bounds for one remote fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteFetchLimits {
    /// Kill the VCS tool when it has produced no output (progress, data) for this long.
    pub idle_timeout: Duration,
    /// Kill the VCS tool when the whole fetch has taken this long.
    pub total_timeout: Duration,
    /// Largest file accepted, in bytes.
    pub max_bytes: usize,
}

impl Default for RemoteFetchLimits {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(60),
            total_timeout: Duration::from_secs(300),
            max_bytes: 1024 * 1024,
        }
    }
}

const MAX_SPEC_LEN: usize = 2048;

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

fn bad_spec(spec: &str, why: &str) -> SubmitError {
    SubmitError::InvalidState(format!(
        "invalid remote repository {spec:?} in .ta/links.toml: {why}"
    ))
}

/// Checks every adapter applies to a remote spec before a VCS tool sees it.
fn check_spec_common(spec: &str) -> Result<()> {
    if spec.is_empty() {
        return Err(bad_spec(spec, "it is empty"));
    }
    if spec.len() > MAX_SPEC_LEN {
        return Err(bad_spec(spec, "it is unreasonably long"));
    }
    if spec.starts_with('-') {
        return Err(bad_spec(
            spec,
            "it starts with `-`, so a VCS tool could read it as an option",
        ));
    }
    if spec.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad_spec(
            spec,
            "it contains whitespace or control characters",
        ));
    }
    Ok(())
}

/// Validation for specs handed to a VCS plugin, which owns their meaning: the
/// common checks, no `file://`, and no password embedded in a URL.
pub fn validate_plugin_remote(spec: &str) -> Result<()> {
    check_spec_common(spec)?;
    if let Some((scheme, rest)) = spec.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return Err(bad_spec(spec, "`file://` remotes are not allowed"));
        }
        let authority = rest.split('/').next().unwrap_or("");
        if let Some((userinfo, _)) = authority.rsplit_once('@') {
            if userinfo.contains(':') {
                return Err(bad_spec(
                    spec,
                    "it embeds a password; let your VCS credential store supply it",
                ));
            }
        }
    }
    Ok(())
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('-')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
}

fn valid_user(user: &str) -> bool {
    !user.is_empty()
        && !user.starts_with('-')
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '~' | '+'))
        && !path.split('/').any(|seg| seg.contains(".."))
}

/// A parsed `scheme://[user@]host[:port]/path` remote.
struct UrlParts {
    scheme: String,
    user: Option<String>,
    host: String,
    port: Option<String>,
}

fn parse_url(spec: &str, allowed: &[&str]) -> Result<UrlParts> {
    check_spec_common(spec)?;
    let Some((scheme, rest)) = spec.split_once("://") else {
        return Err(bad_spec(
            spec,
            &format!(
                "expected a URL starting with {}",
                allowed.join(":// or ") + "://"
            ),
        ));
    };
    let scheme = scheme.to_ascii_lowercase();
    if !allowed.contains(&scheme.as_str()) {
        let why = if scheme == "file" {
            "`file://` remotes are not allowed".to_string()
        } else {
            format!(
                "scheme `{scheme}` is not allowed (allowed: {})",
                allowed.join(", ")
            )
        };
        return Err(bad_spec(spec, &why));
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (user, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    if let Some(u) = user {
        if u.contains(':') {
            return Err(bad_spec(
                spec,
                "it embeds a password; let your VCS credential store supply it",
            ));
        }
        if scheme == "https" {
            return Err(bad_spec(
                spec,
                "it embeds credentials; let your VCS credential store supply them",
            ));
        }
        if !valid_user(u) {
            return Err(bad_spec(spec, "the user name has unsupported characters"));
        }
    }
    let (host, port) = match hostport.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (hostport, None),
    };
    if !valid_host(host) {
        return Err(bad_spec(
            spec,
            "the host name is missing or has unsupported characters",
        ));
    }
    if let Some(p) = port {
        if p.is_empty() || p.len() > 5 || !p.chars().all(|c| c.is_ascii_digit()) {
            return Err(bad_spec(spec, "the port is not a number"));
        }
    }
    if path.len() < 2 || !valid_path(&path[1..]) {
        return Err(bad_spec(
            spec,
            "the repository path is missing, has `..` segments or unsupported characters",
        ));
    }
    Ok(UrlParts {
        scheme,
        user: user.map(str::to_string),
        host: host.to_ascii_lowercase(),
        port: port.map(str::to_string),
    })
}

/// `[user@]host:path` (git's scp-like ssh syntax).
fn parse_scp(spec: &str) -> Option<(Option<String>, String, String)> {
    if spec.contains("://") {
        return None;
    }
    let (left, path) = spec.split_once(':')?;
    if left.contains('/') || path.is_empty() {
        return None;
    }
    let (user, host) = match left.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, left),
    };
    // A single letter is a Windows drive (`C:\x`), not a host.
    if host.len() < 2 || !valid_host(host) || user.is_some_and(|u| !valid_user(u)) {
        return None;
    }
    if path.starts_with('-') || !valid_path(path.trim_start_matches('/')) {
        return None;
    }
    Some((
        user.map(str::to_string),
        host.to_ascii_lowercase(),
        path.to_string(),
    ))
}

/// Whether `spec` is a bare repository slug such as `owner/repo`
/// (two or more `/`-separated names), which the project's VCS resolves
/// against its own remote host.
pub fn is_repo_slug(spec: &str) -> bool {
    let segs: Vec<&str> = spec.trim_end_matches('/').split('/').collect();
    segs.len() >= 2
        && segs.iter().all(|s| {
            !s.is_empty()
                && *s != "."
                && *s != ".."
                && !s.starts_with('-')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

/// The host a remote spec contacts, lowercase, or `None` for specs that name
/// no host (a Perforce depot path, a bare slug, anything unparseable).
pub fn remote_host(spec: &str) -> Option<String> {
    if let Some((_, rest)) = spec.split_once("://") {
        let authority = rest.split('/').next()?;
        let hostport = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = hostport.split(':').next()?;
        return valid_host(host).then(|| host.to_ascii_lowercase());
    }
    parse_scp(spec).map(|(_, host, _)| host)
}

/// A git remote that passed validation: the argument for `git clone` and the
/// transports git may use to reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitRemote {
    pub url: String,
    /// Value for `GIT_ALLOW_PROTOCOL`.
    pub allow_protocol: &'static str,
}

impl GitRemote {
    /// A repository on the local disk, for tests only: production specs can
    /// never name one.
    #[cfg(test)]
    pub(crate) fn local_for_test(path: &Path) -> Self {
        Self {
            url: format!("file://{}", path.display()),
            allow_protocol: "file",
        }
    }
}

const GIT_SCHEMES: &[&str] = &["https", "ssh"];

/// Validate a full git remote: `https://host/path`, `ssh://[user@]host[:port]/path`
/// or `[user@]host:path`.
pub(crate) fn parse_git_remote(spec: &str) -> Result<GitRemote> {
    check_spec_common(spec)?;
    if spec.contains("://") {
        parse_url(spec, GIT_SCHEMES)?;
    } else if parse_scp(spec).is_none() {
        return Err(bad_spec(
            spec,
            "expected https://host/owner/repo, ssh://git@host/owner/repo, git@host:owner/repo \
             or an `owner/repo` slug on the project's own git host",
        ));
    }
    Ok(GitRemote {
        url: spec.to_string(),
        allow_protocol: "https:ssh",
    })
}

/// Turn a bare `owner/repo` slug into a remote on the same host, and in the
/// same style (https, ssh URL or scp-like), as the project's own `origin`.
pub(crate) fn git_remote_from_origin(origin: &str, slug: &str) -> Result<GitRemote> {
    check_spec_common(slug)?;
    if !is_repo_slug(slug) {
        return Err(bad_spec(slug, "expected `owner/repo`"));
    }
    let slug = slug.trim_end_matches('/');
    let slug = slug.strip_suffix(".git").unwrap_or(slug);
    let origin = origin.trim();
    let no_origin = |why: &str| {
        SubmitError::InvalidState(format!(
            "cannot resolve repository `{slug}` against this project's git `origin` ({origin:?}): \
             {why}. Write the full URL in .ta/links.toml instead, for example \
             repo = \"https://git.example.com/{slug}.git\""
        ))
    };
    let url = if origin.contains("://") {
        let parts = parse_url(origin, GIT_SCHEMES).map_err(|_| {
            no_origin("it is not an https:// or ssh:// remote without embedded credentials")
        })?;
        let port = parts.port.map(|p| format!(":{p}")).unwrap_or_default();
        let user = match (&parts.scheme[..], parts.user) {
            ("ssh", Some(u)) => format!("{u}@"),
            _ => String::new(),
        };
        format!("{}://{user}{}{port}/{slug}.git", parts.scheme, parts.host)
    } else if let Some((user, host, _)) = parse_scp(origin) {
        let user = user.map(|u| format!("{u}@")).unwrap_or_default();
        format!("{user}{host}:{slug}.git")
    } else {
        return Err(no_origin("it is not a network remote"));
    };
    parse_git_remote(&url)
}

/// A Perforce depot path: `//depot/path`, no wildcards, revision specifiers or `..`.
pub(crate) fn parse_depot_path(spec: &str) -> Result<String> {
    check_spec_common(spec)?;
    let rest = spec.strip_prefix("//").ok_or_else(|| {
        bad_spec(
            spec,
            "expected a Perforce depot path such as //depot/project (read from the Perforce \
             server your P4PORT/P4CONFIG already select)",
        )
    })?;
    let rest = rest.trim_end_matches('/');
    if !valid_path(rest) || rest.contains("//") {
        return Err(bad_spec(
            spec,
            "the depot path has wildcards, revision specifiers, `..` segments or unsupported \
             characters",
        ));
    }
    Ok(format!("//{rest}"))
}

/// A Subversion repository URL: `https://` or `svn+ssh://`, no credentials.
pub(crate) fn parse_svn_url(spec: &str) -> Result<String> {
    parse_url(spec, &["https", "svn+ssh"])?;
    Ok(spec.trim_end_matches('/').to_string())
}

// ---------------------------------------------------------------------------
// git
// ---------------------------------------------------------------------------

const GIT_REPO_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG_PARAMETERS",
    "GIT_EXTERNAL_DIFF",
];

fn git_env(remote: &GitRemote, ssh_batch: bool) -> Vec<(&'static str, String)> {
    let mut env = vec![
        ("GIT_TERMINAL_PROMPT", "0".to_string()),
        ("GCM_INTERACTIVE", "never".to_string()),
        ("GIT_ALLOW_PROTOCOL", remote.allow_protocol.to_string()),
        ("GIT_LFS_SKIP_SMUDGE", "1".to_string()),
        ("GIT_OPTIONAL_LOCKS", "0".to_string()),
    ];
    if ssh_batch {
        // ssh would otherwise prompt on the terminal for a passphrase or an
        // unknown host key; with this it fails and the error says why.
        env.push(("GIT_SSH_COMMAND", "ssh -o BatchMode=yes".to_string()));
    }
    env
}

/// Whether to add `ssh -o BatchMode=yes`: only when the user has not chosen
/// their own ssh command (`GIT_SSH_COMMAND`, `GIT_SSH`, `core.sshCommand`).
fn want_ssh_batch(cwd: &Path, limits: &RemoteFetchLimits) -> bool {
    if std::env::var_os("GIT_SSH_COMMAND").is_some() || std::env::var_os("GIT_SSH").is_some() {
        return false;
    }
    let probe = RemoteFetchLimits {
        idle_timeout: Duration::from_secs(10),
        total_timeout: Duration::from_secs(10).min(limits.total_timeout),
        max_bytes: 4096,
    };
    match run_watched(
        "git",
        &["config", "--get", "core.sshCommand"],
        cwd,
        &[],
        GIT_REPO_ENV_VARS,
        &probe,
    ) {
        Ok(out) => !(out.success && !out.stdout.is_empty()),
        Err(_) => true,
    }
}

fn run_git(
    args: &[&str],
    cwd: &Path,
    env: &[(&str, String)],
    limits: &RemoteFetchLimits,
) -> Result<WatchedOutput> {
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    run_watched("git", args, cwd, &env, GIT_REPO_ENV_VARS, limits)
}

fn git_failure(what: &str, remote: &GitRemote, out: &WatchedOutput) -> SubmitError {
    SubmitError::VcsError(format!(
        "{what} for {} failed: {}. TA uses your own git credentials (credential helper, ssh agent) \
         with prompts disabled: check that `git ls-remote {}` works from a terminal without \
         asking for anything, and that your account can read the repository.",
        remote.url,
        out.stderr.trim(),
        remote.url,
    ))
}

/// Read `rel_path` at the remote's default branch with a shallow, blob-less,
/// checkout-less clone into a temporary directory (removed afterwards), so
/// only the one file's blob is downloaded.
pub(crate) fn git_fetch_file(
    remote: &GitRemote,
    rel_path: &str,
    limits: &RemoteFetchLimits,
) -> Result<RemoteFileFetch> {
    git_fetch_file_with_env(remote, rel_path, limits, &[])
}

/// [`git_fetch_file`] with extra environment for every git call (tests use it
/// to inject a user-level git config without touching the process environment).
fn git_fetch_file_with_env(
    remote: &GitRemote,
    rel_path: &str,
    limits: &RemoteFetchLimits,
    extra_env: &[(&'static str, String)],
) -> Result<RemoteFileFetch> {
    check_rel_path(rel_path)?;
    let tmp = tempfile::tempdir()?;
    let work = tmp.path().join("repo");
    let hooks = tmp.path().join("no-hooks");
    let template = tmp.path().join("no-template");
    std::fs::create_dir_all(&hooks)?;
    std::fs::create_dir_all(&template)?;

    let hooks_cfg = format!("core.hooksPath={}", hooks.display());
    let hardening: Vec<&str> = vec![
        "-c",
        &hooks_cfg,
        "-c",
        "protocol.version=2",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "submodule.recurse=false",
        "-c",
        "filter.lfs.smudge=",
        "-c",
        "filter.lfs.process=",
        "-c",
        "filter.lfs.required=false",
    ];

    let mut env = git_env(remote, want_ssh_batch(tmp.path(), limits));
    env.extend(extra_env.iter().cloned());

    let template_arg = format!("--template={}", template.display());
    let work_arg = work.display().to_string();
    let mut clone_args = hardening.clone();
    clone_args.extend([
        "clone",
        "--depth",
        "1",
        "--filter=blob:none",
        "--no-checkout",
        "--no-tags",
        "--single-branch",
        "--progress",
        &template_arg,
        "--",
        &remote.url,
        &work_arg,
    ]);
    let out = run_git(&clone_args, tmp.path(), &env, limits)?;
    if !out.success {
        return Err(git_failure(
            "`git clone --depth 1 --filter=blob:none`",
            remote,
            &out,
        ));
    }

    let mut ls_args = hardening.clone();
    ls_args.extend(["ls-tree", "HEAD", "--", rel_path]);
    let out = run_git(&ls_args, &work, &env, limits)?;
    if !out.success {
        return Err(git_failure("`git ls-tree HEAD`", remote, &out));
    }
    let listing = String::from_utf8_lossy(&out.stdout).into_owned();
    let Some(line) = listing.lines().next() else {
        return Ok(RemoteFileFetch::NotFound);
    };
    // "<mode> <type> <oid>\t<path>"
    let meta = line.split('\t').next().unwrap_or("");
    let fields: Vec<&str> = meta.split_whitespace().collect();
    let [mode, kind, oid] = fields[..] else {
        return Err(SubmitError::VcsError(format!(
            "unexpected `git ls-tree` output for {rel_path} in {}: {line:?}",
            remote.url
        )));
    };
    if kind != "blob" || !(mode == "100644" || mode == "100755") {
        return Err(SubmitError::VcsError(format!(
            "{rel_path} in {} is not a regular file (git mode {mode}, type {kind}); symlinks, \
             submodules and directories are not read",
            remote.url
        )));
    }
    if !oid.chars().all(|c| c.is_ascii_hexdigit()) || oid.len() < 40 {
        return Err(SubmitError::VcsError(format!(
            "unexpected object id {oid:?} for {rel_path} in {}",
            remote.url
        )));
    }

    // `cat-file blob` applies no smudge or textconv filter; the one blob is
    // fetched on demand from the partial clone's promisor remote.
    let mut cat_args = hardening;
    cat_args.extend(["cat-file", "blob", oid]);
    let out = run_git(&cat_args, &work, &env, limits)?;
    if !out.success {
        return Err(git_failure("`git cat-file blob`", remote, &out));
    }
    Ok(RemoteFileFetch::Found(out.stdout))
}

// ---------------------------------------------------------------------------
// Perforce
// ---------------------------------------------------------------------------

/// `p4 print -q //depot/path/<rel_path>` against the server `P4PORT`/`P4CONFIG`
/// already select, using the user's ticket.
pub(crate) fn p4_fetch_file(
    depot: &str,
    rel_path: &str,
    work_dir: &Path,
    limits: &RemoteFetchLimits,
) -> Result<RemoteFileFetch> {
    check_rel_path(rel_path)?;
    let file = format!("{depot}/{rel_path}");
    let out = run_watched("p4", &["print", "-q", &file], work_dir, &[], &[], limits)?;
    let stderr = out.stderr.to_ascii_lowercase();
    if stderr.contains("no such file") || stderr.contains("no file(s) at that revision") {
        return Ok(RemoteFileFetch::NotFound);
    }
    if !out.success {
        return Err(SubmitError::VcsError(format!(
            "`p4 print -q {file}` failed: {}. TA uses the Perforce server your environment \
             selects (P4PORT/P4CONFIG) and your own ticket: run `p4 info` and `p4 login` in a \
             terminal, then retry.",
            out.stderr.trim()
        )));
    }
    Ok(RemoteFileFetch::Found(out.stdout))
}

// ---------------------------------------------------------------------------
// Subversion
// ---------------------------------------------------------------------------

/// `svn cat <url>/<rel_path>` at HEAD, non-interactive, using Subversion's own
/// credential cache.
pub(crate) fn svn_fetch_file(
    url: &str,
    rel_path: &str,
    work_dir: &Path,
    limits: &RemoteFetchLimits,
) -> Result<RemoteFileFetch> {
    check_rel_path(rel_path)?;
    let target = format!("{url}/{rel_path}");
    let out = run_watched(
        "svn",
        &["cat", "--non-interactive", "-r", "HEAD", &target],
        work_dir,
        &[],
        &[],
        limits,
    )?;
    if !out.success {
        if [
            "E170000",
            "E160013",
            "path not found",
            "non-existent in revision",
        ]
        .iter()
        .any(|m| out.stderr.contains(m))
        {
            return Ok(RemoteFileFetch::NotFound);
        }
        return Err(SubmitError::VcsError(format!(
            "`svn cat {target}` failed: {}. TA uses Subversion's own cached credentials with \
             prompts disabled: run `svn ls {url}` in a terminal and authenticate once, then retry.",
            out.stderr.trim()
        )));
    }
    Ok(RemoteFileFetch::Found(out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(r: Result<impl std::fmt::Debug>) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn git_remote_accepts_the_supported_forms() {
        for ok in [
            "https://git.example.com/owner/repo.git",
            "https://github.com/owner/repo",
            "ssh://git@git.example.com:2222/owner/repo.git",
            "ssh://git.example.com/owner/repo",
            "git@github.com:owner/repo.git",
            "git.example.com:owner/repo.git",
        ] {
            let r = parse_git_remote(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
            assert_eq!(r.url, ok);
            assert_eq!(r.allow_protocol, "https:ssh");
        }
    }

    #[test]
    fn git_remote_rejects_unsafe_specs() {
        let cases = [
            ("file:///etc", "file://"),
            ("FILE:///etc", "file://"),
            ("/tmp/repo", "expected"),
            ("../repo", "expected"),
            ("C:\\repo", "expected"),
            ("C:/repo", "expected"),
            ("git://example.com/o/r", "scheme"),
            ("http://example.com/o/r", "scheme"),
            ("ext::sh -c id", "whitespace"),
            ("ext::id", "expected"),
            ("--upload-pack=touch x", "starts with `-`"),
            ("-oProxyCommand=x", "starts with `-`"),
            ("ssh://-oProxyCommand=x/o/r", "host"),
            ("ssh://git@-bad/o/r", "host"),
            ("ssh://user:secret@example.com/o/r", "password"),
            ("https://user:secret@example.com/o/r", "password"),
            ("https://token@example.com/o/r", "credentials"),
            ("https://example.com/o/../../r", "path"),
            ("https://example.com/o/r?x=1", "path"),
            ("https://example.com", "path"),
            ("ssh://git@host:port/o/r", "port"),
            ("https://exa mple.com/o/r", "whitespace"),
            ("https://example.com/o/r\n", "whitespace"),
            ("git@host:../escape", "expected"),
            ("", "empty"),
        ];
        for (spec, needle) in cases {
            let e = err(parse_git_remote(spec));
            assert!(e.contains(needle), "{spec:?} -> {e}");
        }
    }

    #[test]
    fn origin_resolution_keeps_the_projects_host_and_style() {
        let r = |origin: &str, slug: &str| git_remote_from_origin(origin, slug).map(|r| r.url);
        assert_eq!(
            r("git@gitlab.example.com:me/proj.git", "Team/other").unwrap(),
            "git@gitlab.example.com:Team/other.git"
        );
        assert_eq!(
            r("https://gitlab.example.com/me/proj.git", "team/other.git").unwrap(),
            "https://gitlab.example.com/team/other.git"
        );
        assert_eq!(
            r("ssh://git@host.example.com:2222/me/proj", "team/sub/other").unwrap(),
            "ssh://git@host.example.com:2222/team/sub/other.git"
        );
        // Credentials in https origins are never copied.
        assert!(r("https://tok:x@host.example.com/me/p", "a/b").is_err());
        let e = err(r("/srv/git/proj.git", "a/b"));
        assert!(e.contains("full URL") && e.contains("a/b"), "{e}");
        assert!(err(r("file:///srv/git/proj.git", "a/b")).contains("full URL"));
        assert!(r("git@host.example.com:x/y.git", "../b").is_err());
        assert!(r("git@host.example.com:x/y.git", "-x/y").is_err());
    }

    #[test]
    fn slug_and_host_helpers() {
        assert!(is_repo_slug("owner/repo"));
        assert!(is_repo_slug("group/sub/repo"));
        assert!(!is_repo_slug("repo"));
        assert!(!is_repo_slug("//depot/proj"));
        assert!(!is_repo_slug("../x"));
        assert!(!is_repo_slug("https://h/o/r"));
        assert_eq!(
            remote_host("ssh://git@Git.Example.com:22/o/r").as_deref(),
            Some("git.example.com")
        );
        assert_eq!(
            remote_host("git@github.com:o/r.git").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            remote_host("https://h.example.com/o/r").as_deref(),
            Some("h.example.com")
        );
        assert_eq!(remote_host("//depot/proj"), None);
        assert_eq!(remote_host("owner/repo"), None);
    }

    #[test]
    fn depot_and_svn_specs_are_validated() {
        assert_eq!(parse_depot_path("//depot/proj/").unwrap(), "//depot/proj");
        for bad in [
            "depot/proj",
            "//depot/pro...",
            "//depot/p*",
            "//depot/proj@123",
            "//depot/proj#2",
            "//depot/../x",
            "//depot//x",
            "-x",
        ] {
            assert!(parse_depot_path(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_svn_url("https://svn.example.com/repo/trunk/").unwrap(),
            "https://svn.example.com/repo/trunk"
        );
        assert!(parse_svn_url("svn+ssh://svn.example.com/repo").is_ok());
        for bad in [
            "file:///srv/svn/repo",
            "http://svn.example.com/r",
            "svn://svn.example.com/r",
            "https://u:p@svn.example.com/r",
            "svn.example.com:repo",
        ] {
            assert!(parse_svn_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn plugin_specs_get_the_generic_checks_only() {
        assert!(validate_plugin_remote("hg://hg.example.com/proj").is_ok());
        assert!(validate_plugin_remote("//depot/proj").is_ok());
        assert!(validate_plugin_remote("owner/repo").is_ok());
        assert!(validate_plugin_remote("file:///x").is_err());
        assert!(validate_plugin_remote("hg://u:p@h/x").is_err());
        assert!(validate_plugin_remote("-flag").is_err());
        assert!(validate_plugin_remote("a b").is_err());
    }

    #[test]
    fn default_limits_are_bounded() {
        let l = RemoteFetchLimits::default();
        assert!(l.idle_timeout < l.total_timeout);
        assert_eq!(l.max_bytes, 1024 * 1024);
    }

    // ---- git end to end against a local repository --------------------------------

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .expect("git is required for tests");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A bare repository whose default branch has `.ta/project-manifest.md`,
    /// a symlink named `link-manifest`, and a hook that must never run.
    fn remote_with_manifest(root: &Path, manifest: &str) -> std::path::PathBuf {
        let src = root.join("src");
        std::fs::create_dir_all(src.join(".ta")).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        std::fs::write(src.join(".ta/project-manifest.md"), manifest).unwrap();
        std::fs::write(src.join("README.md"), "hi").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("README.md", src.join("link-manifest")).unwrap();
        git(&src, &["add", "-A"]);
        git(&src, &["commit", "-q", "-m", "init"]);
        let bare = root.join("remote.git");
        git(
            root,
            &[
                "clone",
                "-q",
                "--bare",
                src.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        git(&bare, &["config", "uploadpack.allowFilter", "true"]);
        git(&bare, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        bare
    }

    #[test]
    fn git_fetch_reads_one_file_from_a_local_remote() {
        let dir = tempfile::tempdir().unwrap();
        let bare = remote_with_manifest(dir.path(), "name: linked\n");
        let remote = GitRemote::local_for_test(&bare);
        let got = git_fetch_file(
            &remote,
            ".ta/project-manifest.md",
            &RemoteFetchLimits::default(),
        )
        .unwrap();
        assert_eq!(got, RemoteFileFetch::Found(b"name: linked\n".to_vec()));
    }

    #[test]
    fn git_fetch_reports_a_missing_file_as_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let bare = remote_with_manifest(dir.path(), "x");
        let remote = GitRemote::local_for_test(&bare);
        let got = git_fetch_file(&remote, ".ta/nope.md", &RemoteFetchLimits::default()).unwrap();
        assert_eq!(got, RemoteFileFetch::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn git_fetch_refuses_symlinks_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let bare = remote_with_manifest(dir.path(), "x");
        let remote = GitRemote::local_for_test(&bare);
        let limits = RemoteFetchLimits::default();
        assert!(
            err(git_fetch_file(&remote, "link-manifest", &limits)).contains("not a regular file")
        );
        assert!(err(git_fetch_file(&remote, ".ta", &limits)).contains("not a regular file"));
    }

    #[test]
    fn git_fetch_enforces_the_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let bare = remote_with_manifest(dir.path(), &"x".repeat(5000));
        let remote = GitRemote::local_for_test(&bare);
        let limits = RemoteFetchLimits {
            max_bytes: 1000,
            ..Default::default()
        };
        let e = err(git_fetch_file(&remote, ".ta/project-manifest.md", &limits));
        assert!(e.contains("1000"), "{e}");
    }

    #[test]
    fn git_fetch_failure_says_what_to_check() {
        let dir = tempfile::tempdir().unwrap();
        let remote = GitRemote::local_for_test(&dir.path().join("does-not-exist.git"));
        let e = err(git_fetch_file(
            &remote,
            ".ta/project-manifest.md",
            &RemoteFetchLimits::default(),
        ));
        assert!(
            e.contains("git clone") && e.contains("git ls-remote"),
            "{e}"
        );
    }

    #[test]
    fn git_fetch_does_not_allow_protocols_outside_the_allowlist() {
        // A production remote only allows https and ssh: a `file` repository
        // must be refused by git itself even if a spec slipped past validation.
        let dir = tempfile::tempdir().unwrap();
        let bare = remote_with_manifest(dir.path(), "x");
        let mut remote = GitRemote::local_for_test(&bare);
        remote.allow_protocol = "https:ssh";
        assert!(git_fetch_file(
            &remote,
            ".ta/project-manifest.md",
            &RemoteFetchLimits::default()
        )
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn git_fetch_does_not_run_hooks_from_the_user_template() {
        let dir = tempfile::tempdir().unwrap();
        let bare = remote_with_manifest(dir.path(), "x");
        let marker = dir.path().join("hook-ran");
        let tpl = dir.path().join("tpl/hooks");
        std::fs::create_dir_all(&tpl).unwrap();
        let hook = tpl.join("post-checkout");
        std::fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
        std::fs::write(
            tpl.join("reference-transaction"),
            format!("#!/bin/sh\ntouch {}\n", marker.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        for h in [hook, tpl.join("reference-transaction")] {
            std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // A user-level template dir that would install the hooks.
        let gitconfig = dir.path().join("gitconfig");
        std::fs::write(
            &gitconfig,
            format!(
                "[init]\n\ttemplateDir = {}\n",
                dir.path().join("tpl").display()
            ),
        )
        .unwrap();
        let remote = GitRemote::local_for_test(&bare);
        let got = git_fetch_file_with_env(
            &remote,
            ".ta/project-manifest.md",
            &RemoteFetchLimits::default(),
            &[("GIT_CONFIG_GLOBAL", gitconfig.display().to_string())],
        );
        assert!(got.is_ok(), "{got:?}");
        assert!(!marker.exists(), "a hook ran during the fetch");
    }
}
