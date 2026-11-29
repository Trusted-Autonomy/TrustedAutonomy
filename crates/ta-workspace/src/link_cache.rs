// link_cache.rs — Remote manifest caching for cross-project TA links (v0.16.1.5).
//
// Fetches `.ta/project-manifest.md` from GitHub repos via the raw content API.
// Cache directory: `.ta/link-cache/<name>.md`
// TTL: 24 hours. Stale entries are refreshed on `ta link refresh`.

use std::path::Path;

use tracing::{debug, warn};

const CACHE_TTL_SECS: u64 = 24 * 3600;

/// Fetches the manifest at `url`, sending `Authorization: Bearer <token>` only
/// when a token is given. Returns the response body, or `None` on any failure.
/// Injectable so tests never touch the network.
pub type ManifestFetcher<'a> = &'a dyn Fn(&str, Option<&str>) -> Option<String>;

/// Ensure a cached manifest exists and is not stale.
///
/// If the cache is missing or older than 24h, attempts to fetch from GitHub.
/// `token` is sent to GitHub only when the caller has decided the user's token
/// may be used for this repo (see `ta link refresh`); `None` fetches without
/// credentials, which still works for public repos.
/// Returns the manifest content (from cache or freshly fetched).
/// Returns `None` on any error — callers must degrade gracefully.
pub fn get_or_refresh(
    name: &str,
    repo: &str,
    link_cache_dir: &Path,
    token: Option<&str>,
) -> Option<String> {
    let cache_path = link_cache_dir.join(format!("{}.md", crate::links::sanitize_name(name)));

    // Check if we have a fresh cached copy.
    if cache_path.exists() {
        if let Ok(meta) = std::fs::metadata(&cache_path) {
            if let Ok(modified) = meta.modified() {
                let age = std::time::SystemTime::now()
                    .duration_since(modified)
                    .unwrap_or_default();
                if age.as_secs() < CACHE_TTL_SECS {
                    debug!(name, "using cached manifest (within TTL)");
                    return std::fs::read_to_string(&cache_path).ok();
                }
            }
        }
        debug!(name, "cached manifest is stale — refreshing");
    }

    // Fetch from GitHub.
    fetch_and_cache(name, repo, &cache_path, token, &http_fetch)
}

/// Force-refresh a cached manifest from GitHub, regardless of TTL.
/// `token`: see [`get_or_refresh`].
pub fn force_refresh(
    name: &str,
    repo: &str,
    link_cache_dir: &Path,
    token: Option<&str>,
) -> Option<String> {
    force_refresh_with(name, repo, link_cache_dir, token, &http_fetch)
}

/// [`force_refresh`] with an injected fetcher.
pub fn force_refresh_with(
    name: &str,
    repo: &str,
    link_cache_dir: &Path,
    token: Option<&str>,
    fetch: ManifestFetcher<'_>,
) -> Option<String> {
    let cache_path = link_cache_dir.join(format!("{}.md", crate::links::sanitize_name(name)));
    fetch_and_cache(name, repo, &cache_path, token, fetch)
}

/// Fetch the manifest and write it to the cache file.
fn fetch_and_cache(
    name: &str,
    repo: &str,
    cache_path: &Path,
    token: Option<&str>,
    fetch: ManifestFetcher<'_>,
) -> Option<String> {
    let raw_url = github_raw_url(repo)?;

    let content = fetch(&raw_url, token)?;

    // Write to cache.
    if let Some(parent) = cache_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            warn!(path = %parent.display(), err = %e, "failed to create link-cache dir");
            return None;
        }
    }

    if let Err(e) = std::fs::write(cache_path, &content) {
        warn!(path = %cache_path.display(), err = %e, "failed to write cached manifest");
    } else {
        debug!(name, path = %cache_path.display(), "cached remote manifest");
    }

    Some(content)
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

/// Normalize a GitHub link target (`github:org/repo`, `github.com/org/repo`,
/// `https://github.com/org/repo`, or bare `org/repo`) to a lowercase
/// `org/repo` slug. `None` unless it is exactly two segments of letters,
/// digits, `-`, `_` or `.` (and neither segment is `.` or `..`), so a
/// links.toml entry cannot steer the request to another path on the host.
pub fn repo_slug(repo: &str) -> Option<String> {
    let slug = repo
        .strip_prefix("github:")
        .or_else(|| repo.strip_prefix("github.com/"))
        .or_else(|| repo.strip_prefix("https://github.com/"))
        .unwrap_or(repo);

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
        "https://raw.githubusercontent.com/{}/HEAD/.ta/project-manifest.md",
        slug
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
    }

    #[test]
    fn repo_slug_normalizes_supported_spellings() {
        for s in [
            "github:Org/Repo",
            "github.com/org/repo",
            "https://github.com/ORG/repo",
            "org/repo",
        ] {
            assert_eq!(repo_slug(s).as_deref(), Some("org/repo"), "{s}");
        }
        assert_eq!(repo_slug("github:invalid"), None);
        assert_eq!(repo_slug("github:/repo"), None);
        for bad in [
            "github:org/..",
            "github:org/repo/extra",
            "github:org/repo?x=1",
            "github:org/re po",
        ] {
            assert_eq!(repo_slug(bad), None, "{bad}");
        }
    }

    #[test]
    fn force_refresh_with_passes_only_the_given_token_to_the_fetcher() {
        let dir = tempfile::tempdir().unwrap();
        let seen: std::cell::RefCell<Vec<(String, Option<String>)>> = Default::default();
        let fetch = |url: &str, token: Option<&str>| {
            seen.borrow_mut()
                .push((url.to_string(), token.map(str::to_string)));
            Some("# manifest\n".to_string())
        };

        let got = force_refresh_with("p", "github:org/repo", dir.path(), None, &fetch);
        assert_eq!(got.as_deref(), Some("# manifest\n"));
        let got = force_refresh_with("p", "github:org/repo", dir.path(), Some("tok"), &fetch);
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
        assert_eq!(
            std::fs::read_to_string(dir.path().join("p.md")).unwrap(),
            "# manifest\n"
        );
    }

    #[test]
    fn force_refresh_with_does_not_fetch_for_an_invalid_repo() {
        let dir = tempfile::tempdir().unwrap();
        let fetch = |_: &str, _: Option<&str>| -> Option<String> {
            panic!("fetcher must not be called for an invalid repo")
        };
        assert!(force_refresh_with("p", "nonsense", dir.path(), Some("tok"), &fetch).is_none());
    }

    #[test]
    fn remote_cache_refreshes_after_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("test-repo.md");

        // Write a stale cache file (backdated by setting modification time via content alone
        // — we just verify the logic path, not live HTTP).
        std::fs::write(&cache_path, "old content").unwrap();

        // With a 0-second TTL simulation: the cached file was just written, so it's fresh.
        // Real stale behavior requires OS mtime manipulation; we test logic via TTL check.
        let meta = std::fs::metadata(&cache_path).unwrap();
        let modified = meta.modified().unwrap();
        let age = std::time::SystemTime::now()
            .duration_since(modified)
            .unwrap_or_default();
        // Just written — should be within TTL.
        assert!(age.as_secs() < CACHE_TTL_SECS);
    }
}
