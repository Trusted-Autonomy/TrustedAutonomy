// access_filter.rs — Unified allow/deny list pattern (v0.9.8.1.1).
//
// Reusable access filter with consistent semantics across all TA subsystems:
//   - Deny always takes precedence over allow.
//   - Empty `allowed` = allow all.
//   - Empty `denied` = deny nothing.
//
// Used by: daemon command routing, auto-approval paths, sandbox commands,
// network policy, and channel access control.

use glob::{MatchOptions, Pattern};
use serde::{Deserialize, Serialize};

/// Reusable allow/deny filter. Deny always takes precedence.
///
/// Supports glob patterns (via the `glob` crate) for flexible matching.
/// The evaluation logic:
///   1. If any `denied` pattern matches → **false** (deny always wins)
///   2. If `allowed` is empty → **true** (empty allow = allow all)
///   3. If any `allowed` pattern matches → **true**
///   4. Otherwise → **false**
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AccessFilter {
    /// Glob patterns for permitted inputs. Empty = allow all.
    #[serde(default)]
    pub allowed: Vec<String>,
    /// Glob patterns for denied inputs. Empty = deny nothing.
    /// Deny always takes precedence over allow.
    #[serde(default)]
    pub denied: Vec<String>,
}

impl AccessFilter {
    /// Create a filter that allows everything (default).
    pub fn allow_all() -> Self {
        Self {
            allowed: Vec::new(),
            denied: Vec::new(),
        }
    }

    /// Create a filter from only an allow list (backward compat).
    pub fn from_allowed(allowed: Vec<String>) -> Self {
        Self {
            allowed,
            denied: Vec::new(),
        }
    }

    /// Create a filter from separate allow and deny lists.
    pub fn new(allowed: Vec<String>, denied: Vec<String>) -> Self {
        Self { allowed, denied }
    }

    /// Returns true if the input is permitted.
    ///
    /// Logic:
    ///   1. If any `denied` pattern matches → false (deny always wins)
    ///   2. If `allowed` is empty → true (allow all)
    ///   3. If any `allowed` pattern matches → true
    ///   4. Otherwise → false
    pub fn permits(&self, input: &str) -> bool {
        // Deny takes precedence.
        for pattern in &self.denied {
            if matches_deny_pattern(pattern, input) {
                return false;
            }
        }

        // Empty allowed = allow all.
        if self.allowed.is_empty() {
            return true;
        }

        // Check allow list.
        self.allowed
            .iter()
            .any(|pattern| matches_pattern(pattern, input))
    }

    /// Returns true if both allowed and denied are empty (permits everything).
    pub fn is_unrestricted(&self) -> bool {
        self.allowed.is_empty() && self.denied.is_empty()
    }

    /// Merge two filters with tighten-only semantics:
    /// - denied lists are unioned (more restrictions)
    /// - allowed lists are intersected (if both non-empty), or the non-empty one wins
    ///
    /// Two non-empty allow lists keep the patterns that one side nests inside
    /// the other (see [`pattern_nested_in`]). An empty allow list means "allow
    /// all", so when the two lists share nothing the merged filter denies
    /// everything (`*` is added to `denied`) instead of becoming unrestricted.
    pub fn tighten(&self, other: &AccessFilter) -> AccessFilter {
        // Union of denied (more restrictions).
        let mut denied = self.denied.clone();
        for p in &other.denied {
            if !denied.contains(p) {
                denied.push(p.clone());
            }
        }

        // Intersection of allowed (more restrictive).
        let allowed = if self.allowed.is_empty() {
            other.allowed.clone()
        } else if other.allowed.is_empty() {
            self.allowed.clone()
        } else {
            let mut kept: Vec<String> = Vec::new();
            for (mine, theirs) in [
                (&self.allowed, &other.allowed),
                (&other.allowed, &self.allowed),
            ] {
                for p in mine {
                    if theirs.iter().any(|q| pattern_nested_in(p, q)) && !kept.contains(p) {
                        kept.push(p.clone());
                    }
                }
            }
            if kept.is_empty() {
                let deny_all = "*".to_string();
                if !denied.contains(&deny_all) {
                    denied.push(deny_all);
                }
            }
            kept
        };

        AccessFilter { allowed, denied }
    }
}

/// True when everything `inner` can match is also matched by `outer`.
///
/// Conservative: identical patterns, or an `outer` made of a literal prefix
/// followed only by `*`s (`src/**`, `docs/*`, `*`) while `inner` starts with
/// that same literal prefix. Anything else is treated as not nested, which for
/// an intersection errs toward permitting less.
fn pattern_nested_in(inner: &str, outer: &str) -> bool {
    if inner == outer {
        return true;
    }
    let prefix = outer.trim_end_matches('*');
    prefix.len() < outer.len()
        && !prefix.contains(['*', '?', '[', ']'])
        && inner.starts_with(prefix)
}

/// Match an allow pattern against input. Supports glob patterns via the `glob`
/// crate, with a fast path for simple cases (exact match, `*`). A pattern that
/// is not a valid glob matches nothing, which is the restrictive outcome for
/// an allow list. Case-sensitive.
fn matches_pattern(pattern: &str, input: &str) -> bool {
    // Fast paths for common simple patterns.
    if pattern == "*" {
        return true;
    }
    if pattern == input {
        return true;
    }

    // Use glob::Pattern for full glob support.
    Pattern::new(pattern)
        .map(|p| p.matches(input))
        .unwrap_or(false)
}

/// Match a deny pattern against input.
///
/// Matching ignores case, because on case-insensitive filesystems two names
/// that differ only in case are the same file. A pattern that is not a valid
/// glob matches everything: a deny entry that cannot be read must never leave
/// the thing it was meant to protect permitted.
fn matches_deny_pattern(pattern: &str, input: &str) -> bool {
    if pattern == "*" || pattern.eq_ignore_ascii_case(input) {
        return true;
    }
    match Pattern::new(pattern) {
        Ok(p) => p.matches_with(
            input,
            MatchOptions {
                case_sensitive: false,
                ..MatchOptions::new()
            },
        ),
        Err(e) => {
            tracing::warn!(
                pattern = %pattern,
                error = %e,
                "deny pattern is not a valid glob, so it denies everything; fix the pattern in the policy or config that defines it"
            );
            true
        }
    }
}

impl std::fmt::Display for AccessFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_unrestricted() {
            write!(f, "allow all")
        } else if self.allowed.is_empty() {
            write!(f, "deny: [{}]", self.denied.join(", "))
        } else if self.denied.is_empty() {
            write!(f, "allow: [{}]", self.allowed.join(", "))
        } else {
            write!(
                f,
                "allow: [{}], deny: [{}]",
                self.allowed.join(", "),
                self.denied.join(", ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_filter_allows_all() {
        let filter = AccessFilter::allow_all();
        assert!(filter.permits("anything"));
        assert!(filter.permits(""));
        assert!(filter.is_unrestricted());
    }

    #[test]
    fn deny_takes_precedence_over_allow() {
        let filter = AccessFilter::new(
            vec!["**".to_string()],    // allow everything
            vec!["*.exe".to_string()], // deny .exe
        );
        assert!(filter.permits("script.sh"));
        assert!(!filter.permits("malware.exe"));
    }

    #[test]
    fn empty_allowed_means_allow_all() {
        let filter = AccessFilter::new(
            vec![],                         // empty = allow all
            vec!["secret.key".to_string()], // deny specific file
        );
        assert!(filter.permits("normal.txt"));
        assert!(!filter.permits("secret.key"));
    }

    #[test]
    fn non_empty_allowed_restricts() {
        let filter =
            AccessFilter::from_allowed(vec!["tests/**".to_string(), "docs/**".to_string()]);
        assert!(filter.permits("tests/foo.rs"));
        assert!(filter.permits("docs/readme.md"));
        assert!(!filter.permits("src/main.rs"));
    }

    #[test]
    fn glob_patterns_work() {
        let filter = AccessFilter::new(
            vec!["src/**/*.rs".to_string()],
            vec!["**/secret*".to_string()],
        );
        assert!(filter.permits("src/lib.rs"));
        assert!(filter.permits("src/commands/run.rs"));
        assert!(!filter.permits("src/secret_key.rs"));
        assert!(!filter.permits("build/output.js"));
    }

    #[test]
    fn exact_match() {
        let filter = AccessFilter::from_allowed(vec!["ta status".to_string()]);
        assert!(filter.permits("ta status"));
        assert!(!filter.permits("ta goal list"));
    }

    #[test]
    fn wildcard_star_matches_all() {
        let filter = AccessFilter::from_allowed(vec!["*".to_string()]);
        assert!(filter.permits("anything"));
    }

    #[test]
    fn command_style_glob() {
        // Matches the pattern used by daemon command routing.
        let filter = AccessFilter::new(
            vec!["ta draft *".to_string(), "ta status".to_string()],
            vec!["ta draft apply *".to_string()],
        );
        assert!(filter.permits("ta draft list"));
        assert!(filter.permits("ta status"));
        assert!(!filter.permits("ta draft apply abc123")); // denied
        assert!(!filter.permits("ta goal start foo")); // not in allowed
    }

    #[test]
    fn backward_compat_from_allowed() {
        let filter = AccessFilter::from_allowed(vec!["*".to_string()]);
        assert!(filter.permits("anything"));
        assert!(filter.denied.is_empty());
    }

    #[test]
    fn tighten_unions_denied() {
        let a = AccessFilter::new(vec![], vec!["a".to_string()]);
        let b = AccessFilter::new(vec![], vec!["b".to_string()]);
        let merged = a.tighten(&b);
        assert_eq!(merged.denied, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn tighten_intersects_allowed() {
        let a = AccessFilter::from_allowed(vec!["x".to_string(), "y".to_string()]);
        let b = AccessFilter::from_allowed(vec!["y".to_string(), "z".to_string()]);
        let merged = a.tighten(&b);
        assert_eq!(merged.allowed, vec!["y".to_string()]);
    }

    #[test]
    fn tighten_empty_allowed_uses_other() {
        let a = AccessFilter::allow_all();
        let b = AccessFilter::from_allowed(vec!["only-this".to_string()]);
        let merged = a.tighten(&b);
        assert_eq!(merged.allowed, vec!["only-this".to_string()]);
    }

    #[test]
    fn tighten_disjoint_allowed_lists_permits_nothing() {
        let a = AccessFilter::from_allowed(vec!["src/**".to_string()]);
        let b = AccessFilter::from_allowed(vec!["docs/**".to_string()]);
        let merged = a.tighten(&b);
        assert!(!merged.permits("src/lib.rs"));
        assert!(!merged.permits("docs/readme.md"));
        assert!(!merged.permits("secrets/token.txt"));
    }

    #[test]
    fn tighten_keeps_the_narrower_of_nested_globs() {
        let a = AccessFilter::from_allowed(vec!["src/**".to_string()]);
        let b = AccessFilter::from_allowed(vec!["src/lib/**".to_string()]);
        for merged in [a.tighten(&b), b.tighten(&a)] {
            assert!(merged.permits("src/lib/mod.rs"));
            assert!(!merged.permits("src/main.rs"));
            assert!(!merged.permits("docs/readme.md"));
        }
    }

    #[test]
    fn tighten_does_not_treat_a_literal_class_match_as_nesting() {
        // `a?` matches the text `a*`, but `a*` also matches `abc`, which `a?` does not.
        let a = AccessFilter::from_allowed(vec!["a*".to_string()]);
        let b = AccessFilter::from_allowed(vec!["a?".to_string()]);
        let merged = a.tighten(&b);
        assert!(!merged.permits("abc"));
    }

    #[test]
    fn invalid_deny_pattern_denies_instead_of_permitting() {
        // `**.key` is not a valid glob (`**` must be a whole path component).
        assert!(glob::Pattern::new("**.key").is_err());
        let filter = AccessFilter::new(vec![], vec!["**.key".to_string()]);
        assert!(!filter.permits("secrets/server.key"));
        let filter = AccessFilter::new(vec!["**".to_string()], vec!["**.key".to_string()]);
        assert!(!filter.permits("secrets/server.key"));
    }

    #[test]
    fn invalid_allow_pattern_matches_nothing() {
        let filter = AccessFilter::from_allowed(vec!["**.rs".to_string()]);
        assert!(!filter.permits("src/lib.rs"));
    }

    #[test]
    fn deny_patterns_match_regardless_of_case() {
        let filter = AccessFilter::new(
            vec![],
            vec![
                ".env".to_string(),
                "*.pem".to_string(),
                "secrets/**".to_string(),
            ],
        );
        assert!(!filter.permits(".ENV"));
        assert!(!filter.permits("certs/KEY.PEM"));
        assert!(!filter.permits("Secrets/token.txt"));
        assert!(filter.permits("src/lib.rs"));
    }

    #[test]
    fn allow_patterns_stay_case_sensitive() {
        let filter = AccessFilter::from_allowed(vec!["src/**".to_string()]);
        assert!(filter.permits("src/lib.rs"));
        assert!(!filter.permits("SRC/lib.rs"));
    }
    #[test]
    fn tighten_deduplicates_denied() {
        let a = AccessFilter::new(vec![], vec!["x".to_string()]);
        let b = AccessFilter::new(vec![], vec!["x".to_string()]);
        let merged = a.tighten(&b);
        assert_eq!(merged.denied, vec!["x".to_string()]);
    }

    #[test]
    fn display_unrestricted() {
        assert_eq!(format!("{}", AccessFilter::allow_all()), "allow all");
    }

    #[test]
    fn display_with_lists() {
        let filter = AccessFilter::new(vec!["a".to_string()], vec!["b".to_string()]);
        assert_eq!(format!("{}", filter), "allow: [a], deny: [b]");
    }

    #[test]
    fn serde_round_trip() {
        let filter =
            AccessFilter::new(vec!["tests/**".to_string()], vec!["**/secret*".to_string()]);
        let json = serde_json::to_string(&filter).unwrap();
        let restored: AccessFilter = serde_json::from_str(&json).unwrap();
        assert_eq!(filter, restored);
    }

    #[test]
    fn serde_yaml_round_trip() {
        let filter = AccessFilter::new(vec!["src/**".to_string()], vec!["*.key".to_string()]);
        let yaml = serde_yaml::to_string(&filter).unwrap();
        let restored: AccessFilter = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(filter, restored);
    }

    #[test]
    fn empty_denied_denies_nothing() {
        let filter = AccessFilter::from_allowed(vec!["*".to_string()]);
        assert!(filter.permits("anything"));
        // No denied patterns means nothing is denied.
    }

    #[test]
    fn permits_with_path_globs() {
        let filter = AccessFilter::new(
            vec!["**".to_string()],
            vec![".ta/**".to_string(), "**/main.rs".to_string()],
        );
        assert!(filter.permits("tests/foo.rs"));
        assert!(!filter.permits(".ta/config.yaml"));
        assert!(!filter.permits("src/main.rs"));
    }
}
