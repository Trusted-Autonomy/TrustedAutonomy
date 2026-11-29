// link_cache.rs — Cache for the manifests of cross-project TA links.
//
// Cache directory: `.ta/link-cache/<name>.md`, written by `ta link add` /
// `ta link refresh`. The manifest is normally fetched through the project's own
// VCS adapter (see `ta-submit`'s `SourceAdapter::fetch_remote_file`), which this
// crate cannot depend on; the orchestration lives in the CLI. What stays here is
// the cache itself and the GitHub raw-content fallback for projects with no VCS
// configured.

use std::path::{Path, PathBuf};

use tracing::{debug, warn};

/// Path of a linked project's manifest inside its repository.
pub const MANIFEST_PATH: &str = ".ta/project-manifest.md";

/// Fetches the manifest at `url`, sending `Authorization: Bearer <token>` only
/// when a token is given. Returns the response body, or `None` on any failure.
/// Injectable so tests never touch the network.
pub type ManifestFetcher<'a> = &'a dyn Fn(&str, Option<&str>) -> Option<String>;

/// Write `content` as the cached manifest for link `name`, creating the cache
/// directory. Returns the cache file's path.
pub fn store(name: &str, link_cache_dir: &Path, content: &str) -> std::io::Result<PathBuf> {
    let path = link_cache_dir.join(format!("{}.md", crate::links::sanitize_name(name)));
    std::fs::create_dir_all(link_cache_dir)?;
    std::fs::write(&path, content)?;
    debug!(name, path = %path.display(), "cached remote manifest");
    Ok(path)
}

/// Fetch a GitHub repository's manifest from raw.githubusercontent.com.
///
/// This is the fallback for projects with no VCS adapter: it is GitHub-only.
/// `token` is sent only when the caller has decided the user's token may be
/// used for this repo (see `ta link refresh`); `None` fetches without
/// credentials, which still works for public repos. `None` for a `repo` that is
/// not a GitHub slug, or on any fetch failure.
pub fn fetch_github_raw(repo: &str, token: Option<&str>) -> Option<String> {
    fetch_github_raw_with(repo, token, &http_fetch)
}

/// [`fetch_github_raw`] with an injected fetcher.
pub fn fetch_github_raw_with(
    repo: &str,
    token: Option<&str>,
    fetch: ManifestFetcher<'_>,
) -> Option<String> {
    let raw_url = github_raw_url(repo)?;
    fetch(&raw_url, token)
}

/// The real fetcher: a blocking GET against raw.githubusercontent.com.
fn http_fetch(raw_url: &str, token: Option<&str>) -> Option<String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .user_agent("ta-cli/cross-project-links")
        .build()
        .ok()?;

    let mut request = client.get(raw_url);
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {}", token));
    }

    let response = match request.send() {
        Ok(r) => r,
        Err(e) => {
            warn!(url = %raw_url, err = %e, "failed to fetch remote manifest");
            return None;
        }
    };

    if !response.status().is_success() {
        warn!(
            url = %raw_url,
            status = %response.status(),
            "remote manifest fetch returned non-200"
        );
        return None;
    }

    match response.text() {
        Ok(t) => Some(t),
        Err(e) => {
            warn!(url = %raw_url, err = %e, "failed to read remote manifest response body");
            None
        }
    }
}

/// Normalize a GitHub link target (`github:org/repo`, `github.com/org/repo` or
/// `https://github.com/org/repo[.git]`) to a lowercase `org/repo` slug. A bare
/// `org/repo` is not GitHub: it names a repository on the project's own VCS
/// host. `None` unless it is exactly two segments of letters, digits, `-`, `_`
/// or `.` (and neither segment is `.`, `..` or empty), so a links.toml entry
/// cannot steer the request to another path on the host.
pub fn repo_slug(repo: &str) -> Option<String> {
    let slug = repo
        .strip_prefix("github:")
        .or_else(|| repo.strip_prefix("github.com/"))
        .or_else(|| repo.strip_prefix("https://github.com/"))?;
    let slug = slug.strip_suffix(".git").unwrap_or(slug);

    let mut parts = slug.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let ok = |seg: &str| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if parts.next().is_some() || !ok(owner) || !ok(name) {
        return None;
    }
    Some(slug.to_ascii_lowercase())
}

/// Build the GitHub raw content URL for `.ta/project-manifest.md`.
///
/// Accepts: `"github:org/repo"` or `"github.com/org/repo"` formats.
fn github_raw_url(repo: &str) -> Option<String> {
    let Some(slug) = repo_slug(repo) else {
        warn!(repo, "invalid GitHub repo slug — expected org/repo format");
        return None;
    };

    Some(format!(
        "https://raw.githubusercontent.com/{slug}/HEAD/{MANIFEST_PATH}"
    ))
}

/// Resolve the user's GitHub token.
///
/// Tries (in order):
/// 1. `GITHUB_TOKEN` env var
/// 2. `gh auth token` (gh CLI)
///
/// Callers must only use the result for repos the user has approved; see
/// `ta link refresh`.
pub fn resolve_github_token() -> Option<String> {
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        if !token.is_empty() {
            return Some(token);
        }
    }

    // Try gh CLI.
    std::process::Command::new("gh")
        .args(["auth", "token"])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                String::from_utf8(o.stdout)
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        })
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_raw_url_formats() {
        assert_eq!(
            github_raw_url("github:org/repo"),
            Some(
                "https://raw.githubusercontent.com/org/repo/HEAD/.ta/project-manifest.md"
                    .to_string()
            )
        );
        assert_eq!(
            github_raw_url("github.com/myorg/myrepo"),
            Some(
                "https://raw.githubusercontent.com/myorg/myrepo/HEAD/.ta/project-manifest.md"
                    .to_string()
            )
        );
        assert_eq!(github_raw_url("not-a-valid-repo"), None);
        assert_eq!(github_raw_url("github:invalid"), None);
        // A bare slug names the project's own host, never GitHub.
        assert_eq!(github_raw_url("org/repo"), None);
    }

    #[test]
    fn repo_slug_normalizes_github_spellings_only() {
        for s in [
            "github:Org/Repo",
            "github.com/org/repo",
            "https://github.com/ORG/repo",
            "https://github.com/org/repo.git",
            "github:org/repo.git",
        ] {
            assert_eq!(repo_slug(s).as_deref(), Some("org/repo"), "{s}");
        }
        // Previously a bare `org/repo` meant GitHub; it now means "on the
        // project's own VCS host", so it is not a GitHub slug.
        assert_eq!(repo_slug("org/repo"), None);
        assert_eq!(repo_slug("github:invalid"), None);
        assert_eq!(repo_slug("github:/repo"), None);
        for bad in [
            "github:org/..",
            "github:org/repo/extra",
            "github:org/repo?x=1",
            "github:org/re po",
            "github:org/.git",
        ] {
            assert_eq!(repo_slug(bad), None, "{bad}");
        }
    }

    #[test]
    fn raw_fetch_passes_only_the_given_token_to_the_fetcher() {
        let seen: std::cell::RefCell<Vec<(String, Option<String>)>> = Default::default();
        let fetch = |url: &str, token: Option<&str>| {
            seen.borrow_mut()
                .push((url.to_string(), token.map(str::to_string)));
            Some("# manifest\n".to_string())
        };

        let got = fetch_github_raw_with("github:org/repo", None, &fetch);
        assert_eq!(got.as_deref(), Some("# manifest\n"));
        let got = fetch_github_raw_with("github:org/repo", Some("tok"), &fetch);
        assert!(got.is_some());

        let seen = seen.borrow();
        assert_eq!(
            seen[0],
            (
                "https://raw.githubusercontent.com/org/repo/HEAD/.ta/project-manifest.md"
                    .to_string(),
                None
            )
        );
        assert_eq!(seen[1].1.as_deref(), Some("tok"));
    }

    #[test]
    fn raw_fetch_does_not_fetch_for_a_non_github_repo() {
        let fetch = |_: &str, _: Option<&str>| -> Option<String> {
            panic!("fetcher must not be called for a repo that is not a GitHub slug")
        };
        for repo in [
            "nonsense",
            "org/repo",
            "https://git.example.com/org/repo.git",
        ] {
            assert!(fetch_github_raw_with(repo, Some("tok"), &fetch).is_none());
        }
    }

    #[test]
    fn store_writes_the_sanitized_cache_file() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("ta/link-cache");
        let path = store("p", &nested, "# manifest\n").unwrap();
        assert_eq!(path, nested.join("p.md"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# manifest\n");
        let path = store("a/../b", &nested, "x").unwrap();
        assert_eq!(path.parent().unwrap(), nested);
        assert!(path.starts_with(&nested));
    }

    #[test]
    fn store_reports_an_unwritable_cache_dir() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, "x").unwrap();
        assert!(store("p", &blocker.join("cache"), "x").is_err());
    }
}
